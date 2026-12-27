//! QL plugin — CodeQL's query language (`.ql` queries, `.qll` libraries).
//!
//! A QL file is a module named after the file, so every name in it is
//! qualified by the file's stem first, then by any `module M { … }`
//! around it: `DataFlow::Node::getType` for `class Node`'s member
//! `getType` in `DataFlow.qll`. The callables are classless predicates,
//! member predicates, characteristic predicates (the class's
//! constructor), `newtype` branches and a query's `select` clause, where
//! evaluation starts.
//!
//! Calls are predicate calls: `p(x)`, `M::p(x)` (receiver `M`), `x.p()`
//! (receiver the variable, typed by its declaration `Expr x`), `this.p()`
//! and `super.p()`. A qualified `X.super.p()` keeps `X` as the receiver,
//! so the resolver can choose the named base when short names collide.
//! `import a.b.C` names `a/b/C.qll` somewhere in the tree; `::Inner` and
//! `as D` are carried as `..::Inner` / the alias. A QL import is
//! re-exported, so it is recorded as an include and followed
//! transitively; that makes a `private import` visible one file further
//! than QL does.

use crate::LanguagePlugin;
use cgg_core::ql::{QlClass, QlFacts, QlImport, QlModule, QlPredicate};
use cgg_core::{
    ClassDecl, DefRecord, DefVariant, FileFacts, ImportRecord, LocalBinding, LocalType,
    MacroAlias, RefRecord, ids::FileId,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use tree_sitter::{Node, Tree};
use tree_sitter_language::LanguageFn;

// The vendored `tree-sitter/tree-sitter-ql` grammar (`vendor/ql`, see its
// PROVENANCE.md), compiled by `build.rs`.
unsafe extern "C" {
    fn tree_sitter_ql() -> *const ();
}

const QL_LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_ql) };

/// The import-record kind of `import M` where `M` is a module or module
/// parameter the file itself declares: not a file, so never followed.
pub const LOCAL_MODULE_IMPORT: &str = "ql-local-module";

#[derive(Debug)]
pub struct QlPlugin;

impl LanguagePlugin for QlPlugin {
    fn id(&self) -> &'static str {
        "ql"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".ql", ".qll"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        QL_LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "ql");
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let mut w = QlWalker {
            source,
            facts: &mut facts,
            scope: vec![stem.clone()],
            class: None,
            def_start: 0,
            local_modules: Vec::new(),
            declared_modules: Vec::new(),
            in_signature: false,
            module_params: Vec::new(),
            predicate_params: Vec::new(),
            module: 0,
            class_index: None,
            private_newtype: false,
            ql: QlFacts {
                modules: vec![QlModule {
                    name: stem,
                    end_byte: source.len() as u32,
                    ..QlModule::default()
                }],
                ..QlFacts::default()
            },
        };
        w.walk(tree.root_node());
        // `import Cached` / `import Input` where the file declares a module
        // or a module parameter of that name names that module, not a
        // file: it must not reach a same-named `.qll` elsewhere.
        let local = std::mem::take(&mut w.local_modules);
        let mut declared = std::mem::take(&mut w.declared_modules);
        let ql = std::mem::take(&mut w.ql);
        facts.ql = Some(Box::new(ql));
        // An import's `as` name is local too: `import codeql.ssa.Ssa as
        // SsaImplCommon` then `import SsaImplCommon::Make<…>`. It is no
        // other name for itself (`import A as A` names the file).
        let aliases: HashMap<String, u32> = facts
            .imports
            .iter()
            .filter(|i| !i.alias.is_empty())
            .map(|i| (i.alias.clone(), i.site_byte))
            .collect();
        // The modules the file declares are names other files import
        // (`import Aliases` of a module an imported file declares).
        declared.sort();
        declared.dedup();
        facts.packages = declared;
        facts.type_names.sort();
        facts.type_names.dedup();
        for imp in facts.imports.iter_mut().filter(|i| i.kind == "include") {
            let head = imp.path.split("::").next().unwrap_or(&imp.path);
            let head = head.trim_end_matches(".qll");
            if !head.contains('/')
                && (local.iter().any(|m| m == head)
                    || aliases.get(head).is_some_and(|at| *at != imp.site_byte))
            {
                imp.kind = LOCAL_MODULE_IMPORT.into();
            }
        }
        // `module Flow = …;` in two modules of the file: by name alone,
        // `Flow` is neither (`cgg_resolve::ql_modules` tells them apart).
        let mut targets: HashMap<&str, &str> = HashMap::new();
        let mut twice: HashSet<String> = HashSet::new();
        for i in facts.imports.iter().filter(|i| i.kind == "module-alias") {
            if *targets.entry(&i.alias).or_insert(&i.path) != i.path {
                twice.insert(i.alias.clone());
            }
        }
        facts
            .imports
            .retain(|i| i.kind != "module-alias" || !twice.contains(&i.alias));
        facts
    }
}

struct QlWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    /// Module path: the file's stem, then each enclosing `module`.
    scope: Vec<String>,
    /// The class whose body is being walked.
    class: Option<String>,
    /// Start byte of the callable being walked: the scope of its locals.
    def_start: u32,
    /// Modules and module parameters the file declares.
    local_modules: Vec<String>,
    /// Modules (not parameters) the file declares, at any depth.
    declared_modules: Vec<String>,
    /// Inside a `signature module` or `signature class`: its bodiless
    /// predicates declare what an implementation provides.
    in_signature: bool,
    /// The module parameters in scope (`module Make<Sig Cfg>`), each
    /// with the signature it is declared by: `Cfg::p()` in `Make` is
    /// `Sig`'s `p`, never a same-named module `Cfg` elsewhere.
    module_params: Vec<(String, String)>,
    /// The predicate parameters in scope (`module M<pick/1 q>`), each with
    /// its arity: `q(x)` calls the parameter, `q(x, y)` another predicate.
    predicate_params: Vec<(String, u32)>,
    /// The module and the class being walked, by index in `ql`.
    module: u32,
    class_index: Option<u32>,
    /// Inside a `private newtype`, whose branches are private too.
    private_newtype: bool,
    ql: QlFacts,
}

impl<'a> QlWalker<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn qualify(&self, name: &str) -> String {
        let mut parts: Vec<&str> = self
            .scope
            .iter()
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .collect();
        parts.push(name);
        parts.join("::")
    }

    fn walk(&mut self, node: Node) {
        // The grammar names the `module` and `select` keywords with the
        // kind of the construct they open; only the construct has children.
        if matches!(node.kind(), "module" | "select") && node.named_child_count() == 0 {
            return;
        }
        match node.kind() {
            "module" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.local_modules.push(name.clone());
                    self.declared_modules.push(name.clone());
                    self.facts.type_names.push(name.clone());
                }
                let params_in_scope = self.module_params.len();
                let predicates_in_scope = self.predicate_params.len();
                let mut params = Vec::new();
                let mut c = node.walk();
                for param in node.children_by_field_name("parameter", &mut c) {
                    let Some(p) = param.child_by_field_name("parameter") else {
                        continue;
                    };
                    let p = self.text(p).to_string();
                    let sig = param.child_by_field_name("signature");
                    // `pred/1 p`: a predicate parameter, which the module
                    // body calls bare. Each call of its arity is recorded
                    // as one of a local (`record_call`).
                    if let Some(sig) =
                        sig.and_then(|s| s.child_by_field_name("predicate"))
                    {
                        if let Some(arity) = self
                            .text(sig)
                            .rsplit_once('/')
                            .and_then(|(_, n)| n.trim().parse().ok())
                        {
                            params.push(format!("{p}/{arity}"));
                            self.predicate_params.push((p, arity));
                        }
                        continue;
                    }
                    params.push(p.clone());
                    self.local_modules.push(p.clone());
                    self.facts.type_names.push(p.clone());
                    if let Some(sig) = sig {
                        let sig = self.type_name(sig);
                        if !sig.is_empty() {
                            self.module_params.push((p, sig));
                        }
                    }
                }
                let outer = self.in_signature;
                self.in_signature = outer || annotated(node, "signature", self.source);
                let outer_module =
                    std::mem::replace(&mut self.module, self.ql.modules.len() as u32);
                self.ql.modules.push(QlModule {
                    name: name.clone(),
                    parent: outer_module,
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                    alias_of: None,
                    params,
                    private: annotated(node, "private", self.source),
                });
                self.scope.push(name);
                self.walk_children(node);
                self.scope.pop();
                self.module = outer_module;
                self.predicate_params.truncate(predicates_in_scope);
                self.in_signature = outer;
                self.module_params.truncate(params_in_scope);
            }
            "dataclass" => self.record_class(node),
            "datatype" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let name = self.text(name).to_string();
                    self.facts.type_names.push(name.clone());
                    self.ql.classes.push(QlClass {
                        module: self.module,
                        name,
                        bases: Vec::new(),
                        instance_of: Vec::new(),
                        alias: false,
                        private: annotated(node, "private", self.source),
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                    });
                }
                let outer = std::mem::replace(
                    &mut self.private_newtype,
                    annotated(node, "private", self.source),
                );
                self.walk_children(node);
                self.private_newtype = outer;
            }
            // `signature predicate p(int x);` is a predicate type a module
            // parameter is declared with, never a predicate a call runs.
            "classlessPredicate" if annotated(node, "signature", self.source) => {
                if let Some(name) = node.child_by_field_name("name") {
                    self.facts.type_names.push(self.text(name).to_string());
                }
            }
            "classlessPredicate" | "datatypeBranch" => {
                match node.child_by_field_name("name").map(|n| self.text(n)) {
                    Some(name) => {
                        if node.kind() == "datatypeBranch" {
                            self.facts.type_names.push(name.to_string());
                        }
                        let qn = self.qualify(name);
                        self.record_def(node, name, qn, DefVariant::FreeFunction);
                    }
                    None => self.walk_children(node),
                }
            }
            "memberPredicate" => {
                let name = node.child_by_field_name("name").map(|n| self.text(n));
                match (name, self.class.clone()) {
                    (Some(name), Some(class)) => {
                        let qn = format!("{}::{name}", self.qualify(&class));
                        self.record_def(node, name, qn, DefVariant::InherentMethod);
                    }
                    _ => self.walk_children(node),
                }
            }
            "charpred" => match self.class.clone() {
                Some(class) => {
                    let qn = format!("{}::{class}", self.qualify(&class));
                    self.record_def(node, &class, qn, DefVariant::Constructor);
                }
                None => self.walk_children(node),
            },
            "select" => {
                let qn = self.qualify("select");
                self.record_def(node, "select", qn, DefVariant::FreeFunction);
            }
            "importDirective" => self.record_import(node),
            "moduleAliasBody" => self.record_module_alias(node),
            "varDecl" => {
                self.record_var(node);
                self.walk_children(node);
            }
            "call_or_unqual_agg_expr" => {
                self.record_call(node);
                self.walk_children(node);
            }
            "qualified_expr" => {
                self.record_member_call(node);
                self.walk_children(node);
            }
            _ => self.walk_children(node),
        }
    }

    fn walk_children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    /// `class C extends B instanceof D { … }`: its bases, then its body
    /// with `C` as the owner of the member predicates in it. Bases keep
    /// their written qualifier (`Impl::Container`) and the owner index
    /// reduces them where it keys, so two same-named bases stay
    /// distinguishable at the call site.
    fn record_class(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)) else {
            self.walk_children(node);
            return;
        };
        let mut bases = Vec::new();
        let mut base_names = Vec::new();
        let mut instance_of = Vec::new();
        for field in ["extends", "instanceof"] {
            let mut c = node.walk();
            for base in node.children_by_field_name(field, &mut c) {
                if base.kind() == "typeExpr" {
                    let text = self.text(base).trim();
                    if !text.is_empty() {
                        let to = if field == "extends" {
                            &mut base_names
                        } else {
                            &mut instance_of
                        };
                        to.push(self.type_name(base));
                        bases.push(text.to_string());
                    }
                }
            }
        }
        // `class A = B;` at the top of its file: a receiver typed `A`
        // owns `B`'s members where the caller's imports reach the alias
        // (`QlScope`). One inside a module (`module Make<…> { class Expr
        // = Lang::Expr; }`) is that module's own name, never what an
        // importer's `Expr` means. Not a base: the bare-name base chains
        // every class of the name shares would reach `B` from each of
        // them.
        let alias = first_child_of_kind(node, "typeAliasBody")
            .and_then(|b| first_child_of_kind(b, "typeExpr"))
            .map(|t| self.type_name(t));
        let index = self.ql.classes.len() as u32;
        self.ql.classes.push(QlClass {
            module: self.module,
            name: name.to_string(),
            alias: alias.is_some(),
            bases: match &alias {
                Some(target) => vec![target.clone()],
                None => base_names,
            },
            instance_of,
            private: annotated(node, "private", self.source),
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
        });
        if self.qualify(name).matches("::").count() == 1
            && let Some(target) = alias
        {
            if !target.is_empty() {
                self.facts.type_aliases.push(MacroAlias {
                    name: name.to_string(),
                    replacement: target,
                    scope: String::new(),
                });
            }
        }
        self.facts.type_names.push(name.to_string());
        self.facts.classes.push(ClassDecl {
            class_qn: self.qualify(name),
            base_types: bases,
            line: node.start_position().row as u32 + 1,
        });
        let outer = self.class.replace(name.to_string());
        let outer_index = self.class_index.replace(index);
        let outer_sig = self.in_signature;
        self.in_signature = outer_sig || annotated(node, "signature", self.source);
        self.walk_children(node);
        self.class_index = outer_index;
        self.in_signature = outer_sig;
        self.class = outer;
    }

    /// Record a callable, then walk its body with it as its locals' scope.
    fn record_def(&mut self, node: Node, name: &str, qn: String, variant: DefVariant) {
        // A characteristic predicate and a `select` are not called by name.
        if matches!(
            node.kind(),
            "classlessPredicate" | "datatypeBranch" | "memberPredicate"
        ) {
            let mut c = node.walk();
            let arity = node
                .named_children(&mut c)
                .filter(|n| n.kind() == "varDecl")
                .count();
            self.ql.predicates.push(QlPredicate {
                module: self.module,
                class: self
                    .class_index
                    .filter(|_| node.kind() == "memberPredicate"),
                name: name.to_string(),
                arity: arity as u32,
                start_byte: node.start_byte() as u32,
                private: annotated(node, "private", self.source)
                    || node.kind() == "datatypeBranch" && self.private_newtype
                    // A `newtype` branch holds its annotations.
                    || first_child_of_kind(node, "annotation")
                        .is_some_and(|a| self.text(a) == "private"),
            });
        }
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
            start_line: node.start_position().row as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            attributes: if self.declares_only(node) {
                vec![crate::plugins::attrs::ABSTRACT_MARKER.to_string()]
            } else {
                Vec::new()
            },
            ..Default::default()
        });
        // `result` is typed by the declared result type (`Expr getE()`).
        if let Some(rt) = node
            .child_by_field_name("returnType")
            .filter(|t| t.kind() == "typeExpr")
        {
            let ty = self.type_name(rt);
            if !ty.is_empty() {
                self.facts.local_types.push(LocalType {
                    var_name: "result".to_string(),
                    type_name: ty,
                    scope_byte: node.start_byte() as u32,
                    type_module: String::new(),
                });
            }
        }
        let outer = std::mem::replace(&mut self.def_start, node.start_byte() as u32);
        self.walk_children(node);
        self.def_start = outer;
    }

    /// A bodiless predicate that only declares: a member of a `signature
    /// module` or `signature class`, which an implementation provides.
    /// (An `abstract` member predicate stays as it was: a call typed to
    /// its class binds the declaration, and marking it would have the
    /// fan-out narrowing trade it for unrelated overrides. A bodiless
    /// `external` or `extensible` predicate is a real one whose rows come
    /// from elsewhere.)
    fn declares_only(&self, node: Node) -> bool {
        self.in_signature
            && matches!(node.kind(), "classlessPredicate" | "memberPredicate")
            && first_child_of_kind(node, "empty").is_some()
    }

    /// `import a.b.C`, `import a.b.C as D`, `import a.b.C::Inner`: the
    /// file `a/b/C.qll`. An extracted `::Inner` is kept on the path (the
    /// resolver splits it off) and binds the local name `Inner`; an
    /// `as D` is kept in `alias`.
    fn record_import(&mut self, node: Node) {
        let mut c = node.walk();
        let mut module = None;
        let mut alias = String::new();
        for child in node.named_children(&mut c) {
            match child.kind() {
                "importModuleExpr" => module = Some(self.text(child)),
                "moduleName" => alias = self.text(child).to_string(),
                _ => {}
            }
        }
        let Some(module) = module else { return };
        let written = without_arguments(module);
        if !written.is_empty() {
            self.ql.imports.push(QlImport {
                module: self.module,
                path: written,
                alias: (!alias.is_empty()).then(|| alias.clone()),
                private: annotated(node, "private", self.source),
            });
        }
        // `a.b.C::Inner` imports `Inner` of `C`; `C<X>` instantiates `C`.
        let (file, inner) = match module.split_once("::") {
            Some((f, i)) => (f, Some(i)),
            None => (module, None),
        };
        let file = file.split('<').next().unwrap_or(file).trim();
        if file.is_empty() {
            return;
        }
        let mut path = format!("{}.qll", file.replace('.', "/"));
        if let Some(inner) = inner {
            let inner = inner.trim();
            if !inner.is_empty() {
                path.push_str("::");
                path.push_str(inner);
            }
        }
        if alias.is_empty()
            && let Some(inner) = path.split_once("::").map(|(_, i)| i)
        {
            alias = inner.rsplit("::").next().unwrap_or(inner).to_string();
        }
        self.facts.imports.push(ImportRecord {
            kind: "include".into(),
            path,
            alias,
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            // An `import` inside `module M { … }` is that module's (and
            // its nested modules'), wherever in it it is written.
            scope: super::import_scope(node, &["module"]),
        });
    }

    /// `module Impl = Make<Input>;` — the enclosing module's name is an
    /// alias of `Make`. Its members are written `Impl::C`, so the file
    /// stem cannot qualify them; the resolver rewrites the alias.
    fn record_module_alias(&mut self, node: Node) {
        let raw = self.text(node).trim_start_matches('=').trim();
        let target = without_arguments(raw.trim_end_matches(';'));
        if let Some(m) = self.ql.modules.get_mut(self.module as usize)
            && !target.is_empty()
        {
            m.alias_of = Some(target);
        }
        let path = raw
            .split('<')
            .next()
            .unwrap_or(raw)
            .trim()
            .trim_end_matches(';');
        let Some(alias) = self.scope.last().filter(|a| !a.is_empty()) else {
            return;
        };
        if path.is_empty() {
            return;
        }
        self.facts.imports.push(ImportRecord {
            kind: "module-alias".into(),
            path: path.to_string(),
            alias: alias.clone(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            scope: None,
        });
    }

    /// `Expr e` — a parameter, a field, a quantified or `from` variable —
    /// types `e` within the callable declaring it.
    fn record_var(&mut self, node: Node) {
        let mut c = node.walk();
        let mut ty = None;
        let mut var = None;
        for child in node.named_children(&mut c) {
            match child.kind() {
                "typeExpr" => ty = Some(self.type_name(child)),
                "varName" => var = Some(self.text(child)),
                _ => {}
            }
        }
        if let (Some(ty), Some(var)) = (ty, var)
            && !ty.is_empty()
        {
            self.facts.local_types.push(LocalType {
                var_name: var.to_string(),
                type_name: ty,
                scope_byte: self.def_start,
                type_module: String::new(),
            });
        }
    }

    /// `p(x)` or `M::p(x)`: the name, the module written before it, and
    /// the argument count (QL overloads predicates by arity).
    fn record_call(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        let (Some(head), Some(body)) = (
            children
                .iter()
                .find(|n| n.kind() == "aritylessPredicateExpr"),
            children.iter().find(|n| n.kind() == "call_body"),
        ) else {
            return;
        };
        let Some(name) = head.child_by_field_name("name").map(|n| self.text(n)) else {
            return;
        };
        let receiver = head
            .child_by_field_name("qualifier")
            .map(|q| {
                let q = self.text(q);
                self.through_params(&without_arguments(q))
            })
            .unwrap_or_default();
        let arity = body.named_child_count() as u32;
        if receiver.is_empty()
            && self
                .predicate_params
                .iter()
                .any(|(p, n)| p == name && *n == arity)
        {
            self.facts.locals.push(LocalBinding {
                name: name.to_string(),
                start_byte: node.start_byte() as u32,
                end_byte: head.end_byte() as u32,
                decl_byte: node.start_byte() as u32,
                param: true,
            });
        }
        let qualified = !receiver.is_empty();
        self.push_ref(
            node,
            name,
            Receiver {
                hint: receiver,
                dot_call: false,
                typed: false,
            },
            Some(arity),
        );
        // `M::p()` is written through a module path, never a value: it may
        // name a classless predicate, where `x.p()` names a member one.
        if let Some(r) = self.facts.references.last_mut() {
            r.path_receiver = qualified;
        }
    }

    /// `x.p(…)`, `this.p()`, `super.p()`, `X.super.p()`, `x.(T).p()`,
    /// `((T)x).p()`, `f(x).p()`: the member predicate's name, the receiver
    /// and the argument count. A `super_ref` keeps its whole written text
    /// (`X.super`), so a qualified base is not lost; a cast is the type
    /// it names; any other expression (a call result, a chain) keeps its
    /// text, an untyped receiver.
    fn record_member_call(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        let Some(rhs) = children.iter().find(|n| n.kind() == "qualifiedRhs") else {
            return;
        };
        let Some(name_node) = rhs.child_by_field_name("name") else {
            return;
        };
        let name = self.text(name_node);
        let arity = {
            let mut rc = rhs.walk();
            rhs.named_children(&mut rc)
                .filter(|n| n.id() != name_node.id() && n.kind() != "closure")
                .count() as u32
        };
        let receiver = match children.first() {
            Some(recv) => self.receiver_of(*recv),
            None => Receiver::untyped(String::new()),
        };
        // The site is the member's name: in a chain (`a.b().c()`) every
        // call's expression starts at `a`, so only the name tells them apart.
        self.push_ref(name_node, name, receiver, Some(arity));
    }

    /// The receiver a member call is made through.
    fn receiver_of(&self, recv: Node) -> Receiver {
        match recv.kind() {
            "variable" | "super_ref" => Receiver {
                hint: self.text(recv).trim().to_string(),
                dot_call: false,
                typed: false,
            },
            "par_expr" => match recv.named_child(0) {
                Some(inner) => self.receiver_of(inner),
                None => Receiver::untyped(String::new()),
            },
            // `(T)x`: the prefix cast's type.
            "prefix_cast" => match first_child_of_kind(recv, "typeExpr") {
                Some(t) => Receiver::typed(self.type_name(t)),
                None => Receiver::untyped(compact(self.text(recv))),
            },
            // `x.(T)`: a postfix cast, a `qualified_expr` whose right-hand
            // side is a type in parentheses.
            "qualified_expr" => {
                let cast = first_child_of_kind(recv, "qualifiedRhs")
                    .filter(|r| r.child_by_field_name("name").is_none())
                    .and_then(|r| first_child_of_kind(r, "typeExpr"));
                match cast {
                    Some(t) => Receiver::typed(self.type_name(t)),
                    None => Receiver::untyped(compact(self.text(recv))),
                }
            }
            _ => Receiver::untyped(compact(self.text(recv))),
        }
    }

    /// A module path or type headed by a module parameter in scope, read
    /// as the parameter's signature (`Cfg::Node` in `Make<Sig Cfg>` is
    /// `Sig::Node`).
    fn through_params(&self, path: &str) -> String {
        let head_end = path.find("::").unwrap_or(path.len());
        let head = &path[..head_end];
        match self.module_params.iter().rev().find(|(p, _)| p == head) {
            Some((_, sig)) => format!("{sig}{}", &path[head_end..]),
            None => path.to_string(),
        }
    }

    /// A written type, without type arguments (`M<X>::C` keeps `M::C`),
    /// read through the module parameters in scope.
    fn type_name(&self, t: Node) -> String {
        self.through_params(&without_arguments(self.text(t)))
    }

    fn push_ref(
        &mut self,
        node: Node,
        name: &str,
        receiver: Receiver,
        arity: Option<u32>,
    ) {
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: receiver.hint,
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            dot_call: receiver.dot_call,
            typed_receiver: receiver.typed,
            arity,
            ..Default::default()
        });
    }
}

/// How a call site's receiver was written.
struct Receiver {
    hint: String,
    /// A member call whose receiver is an expression cgg does not type.
    dot_call: bool,
    /// A cast: the hint is the type it names.
    typed: bool,
}

impl Receiver {
    fn untyped(hint: String) -> Self {
        Receiver {
            hint,
            dot_call: true,
            typed: false,
        }
    }
    fn typed(hint: String) -> Self {
        Receiver {
            hint,
            dot_call: false,
            typed: true,
        }
    }
}

/// Whether the declaration `node` carries the annotation `name`
/// (`signature module`, `abstract predicate`). Annotations precede the
/// declaration as its siblings: in a `moduleMember` for a module member,
/// in a `classMember` for a class member.
fn annotated(node: Node, name: &str, source: &[u8]) -> bool {
    let mut prev = node.prev_named_sibling();
    while let Some(p) = prev {
        if p.kind() != "annotation" {
            break;
        }
        if p.child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            == Some(name)
        {
            return true;
        }
        prev = p.prev_named_sibling();
    }
    false
}

fn first_child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}

/// A module or type path without its `<…>` arguments and whitespace:
/// `M<X>::C` is `M::C`.
fn without_arguments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0u32;
    for ch in text.chars() {
        match ch {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            c if depth == 0 && !c.is_whitespace() => out.push(c),
            _ => {}
        }
    }
    out
}

/// An expression's text on one line, whitespace runs collapsed.
fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(name: &str, src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&QL_LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        QlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from(name),
            &tree,
            src.as_bytes(),
        )
    }

    /// clean / modern / failing corpus: the first two keep every
    /// construct the oracle names; the last yields no definition.
    #[test]
    fn corpus_classes_parse_or_fail_as_labelled() {
        fn status(src: &str) -> (bool, usize, usize) {
            let mut p = Parser::new();
            p.set_language(&QL_LANGUAGE.into()).unwrap();
            let tree = p.parse(src, None).unwrap();
            let f = QlPlugin.extract(
                &crate::ExtractCtx::plain(),
                FileId::new(0),
                &PathBuf::from("lib/Corpus.qll"),
                &tree,
                src.as_bytes(),
            );
            (
                tree.root_node().has_error(),
                f.definitions.len(),
                f.references.len(),
            )
        }
        let clean =
            "predicate p(int x) { x = 1 }\nclass C { string m() { result = p(1) } }\n";
        let (err, defs, refs) = status(clean);
        assert!(!err, "clean corpus must parse without error");
        assert_eq!(
            (defs, refs),
            (2, 1),
            "p, C::m and the p(1) call; no charpred, so no C::C"
        );

        // Modern syntax (`overlay[...]`, a bare `module;`): the vendored
        // grammar parses it without an error.
        let modern = "overlay[local?]\nmodule;\n\npragma[nomagic]\n\
            predicate q(int y) { y = 1 }\n\
            class H { override string t() { result = q(1) } }\n";
        let (err, defs, refs) = status(modern);
        assert!(!err, "modern syntax must parse without error");
        assert_eq!((defs, refs), (2, 1), "q, H::t and the q(1) call");

        let (err, defs, _) = status("predicate broken( {");
        assert!(err, "failing corpus must be an error tree");
        assert_eq!(defs, 0, "nothing survives a truncated signature");
    }

    #[test]
    fn predicates_classes_and_select_are_callables() {
        let f = extract(
            "lib/Flow.qll",
            "import semmle.code.java.dataflow.DataFlow\n\
             predicate step(Node a, Node b) { a.getSucc() = b }\n\
             class Sink extends DataFlow::Node {\n  Sink() { step(this, _) }\n  \
             string describe() { result = this.toString() }\n}\n\
             module Inner {\n  predicate deep() { DataFlow::localFlowStep(_, _) }\n}\n\
             newtype TKind = TPlain() or TFancy(int n) { n = 1 }\n",
        );
        let qns: Vec<(&str, DefVariant)> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.variant))
            .collect();
        for (qn, variant) in [
            ("Flow::step", DefVariant::FreeFunction),
            ("Flow::Sink::Sink", DefVariant::Constructor),
            ("Flow::Sink::describe", DefVariant::InherentMethod),
            ("Flow::Inner::deep", DefVariant::FreeFunction),
            ("Flow::TFancy", DefVariant::FreeFunction),
        ] {
            assert!(qns.contains(&(qn, variant)), "{qn}: {qns:?}");
        }
        assert_eq!(f.classes[0].class_qn, "Flow::Sink");
        assert_eq!(f.classes[0].base_types, vec!["DataFlow::Node".to_string()]);
        assert_eq!(f.imports[0].path, "semmle/code/java/dataflow/DataFlow.qll");
        assert_eq!(f.imports[0].kind, "include");
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        for call in [
            ("getSucc", "a"),
            ("step", ""),
            ("toString", "this"),
            ("localFlowStep", "DataFlow"),
        ] {
            assert!(calls.contains(&call), "{call:?}: {calls:?}");
        }
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "a" && t.type_name == "Node"),
            "{:?}",
            f.local_types
        );
    }

    #[test]
    fn a_query_select_is_a_callable() {
        let f = extract(
            "q/Find.ql",
            "import Flow\nfrom Sink s\nwhere s.describe() = \"x\"\nselect s, step(s, _)\n",
        );
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name == "Find::select"),
            "{:?}",
            f.definitions
        );
        assert_eq!(f.imports[0].path, "Flow.qll");
    }

    #[test]
    fn qualified_super_keeps_its_base_and_imports_keep_inner_and_alias() {
        let f = extract(
            "lib/Derived.qll",
            "import Impl::Container as C\nimport B\n\
             class D extends Impl::Container {\n  \
             override string tag() { result = Impl::Container.super.tag() }\n}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(
            calls.contains(&("tag", "Impl::Container.super")),
            "{calls:?}"
        );
        let imports: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert!(
            imports.contains(&("Impl.qll::Container", "C")),
            "{imports:?}"
        );
        assert!(imports.contains(&("B.qll", "")), "{imports:?}");
        assert_eq!(f.classes[0].base_types, vec!["Impl::Container".to_string()]);
    }

    #[test]
    fn predicate_alias_is_one_callable_and_cast_and_aggregate_are_not_calls() {
        let f = extract(
            "lib/Alias.qll",
            "predicate p = q/1\n\
             predicate r(int x) { x = count(int y | y = 1) and x.(string) = \"s\" }\n",
        );
        let p: Vec<&DefRecord> = f
            .definitions
            .iter()
            .filter(|d| d.qualified_name == "Alias::p")
            .collect();
        assert_eq!(p.len(), 1, "{:?}", f.definitions);
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(!names.contains(&"count"), "{names:?}");
        assert!(!names.contains(&"string"), "{names:?}");
    }

    #[test]
    fn arity_casts_result_and_chained_receivers_are_recorded() {
        let f = extract(
            "lib/Shapes.qll",
            "class C extends string {\n  C() { this = \"c\" }\n  \
             Expr getE(int i) { result.getKind() = i }\n  \
             string m(string s) { result = s.(A).who() and result = ((B)s).who() \
             and result = this.getE(1, 2).getName() and p(s, _) }\n}\n",
        );
        let find = |name: &str| {
            f.references
                .iter()
                .find(|r| r.name == name)
                .unwrap_or_else(|| panic!("{name}: {:?}", f.references))
        };
        let who: Vec<&RefRecord> =
            f.references.iter().filter(|r| r.name == "who").collect();
        assert_eq!(who.len(), 2);
        assert!(who.iter().all(|r| r.typed_receiver), "{who:?}");
        let mut types: Vec<&str> = who.iter().map(|r| r.receiver_hint.as_str()).collect();
        types.sort();
        assert_eq!(types, ["A", "B"]);
        assert_eq!(find("p").arity, Some(2));
        assert_eq!(find("getE").arity, Some(2));
        assert_eq!(find("who").arity, Some(0));
        let chained = find("getName");
        assert!(chained.dot_call && !chained.typed_receiver, "{chained:?}");
        assert_eq!(chained.receiver_hint, "this.getE(1, 2)");
        // `result` is the declared result type, in its predicate.
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "result" && t.type_name == "Expr"),
            "{:?}",
            f.local_types
        );
        // Each call of a chain has its own site.
        assert_ne!(find("getE").site_byte, chained.site_byte);
    }

    #[test]
    fn declared_types_signatures_and_module_parameters() {
        let f = extract(
            "lib/Flow.qll",
            "signature module Sig { predicate cfgp(); class Node; }\n\
             signature predicate pick(int x);\n\
             abstract class A extends string { abstract string m(); string n() { result = \"n\" } }\n\
             class Al = A;\nnewtype TKind = TPlain() or TFancy(int n) { n = 1 }\n\
             module Make<Sig Cfg, pick/1 p> {\n  predicate inst(Cfg::Node x) { Cfg::cfgp() and p(1) }\n}\n\
             predicate after() { Cfg::cfgp() }\n\
             module Inner { class Al2 = A; }\n",
        );
        for name in [
            "Sig", "Node", "pick", "A", "Al", "TKind", "TPlain", "TFancy", "Make", "Cfg",
        ] {
            assert!(
                f.type_names.iter().any(|t| t == name),
                "{name}: {:?}",
                f.type_names
            );
        }
        assert!(!f.type_names.iter().any(|t| t == "p"), "{:?}", f.type_names);
        let def = |qn: &str| f.definitions.iter().find(|d| d.qualified_name == qn);
        // A signature predicate is a type, not a callable.
        assert!(def("Flow::pick").is_none(), "{:?}", f.definitions);
        let is_abstract = |qn: &str| {
            def(qn).is_some_and(|d| d.attributes.iter().any(|a| a == "abstract"))
        };
        assert!(is_abstract("Flow::Sig::cfgp"));
        assert!(!is_abstract("Flow::A::m"));
        assert!(!is_abstract("Flow::A::n"));
        assert!(!is_abstract("Flow::Make::inst"));
        // An alias is recorded as one, never as a base.
        let al = f.classes.iter().find(|c| c.class_qn == "Flow::Al").unwrap();
        assert!(al.base_types.is_empty());
        assert!(
            f.type_aliases
                .iter()
                .any(|a| a.name == "Al" && a.replacement == "A"),
            "{:?}",
            f.type_aliases
        );
        // A module's own alias is not what an importer's name means.
        assert!(!f.type_aliases.iter().any(|a| a.name == "Al2"));
        // `Cfg::` inside `Make` is the signature; outside it, as written.
        let quals: Vec<(&str, bool)> = f
            .references
            .iter()
            .filter(|r| r.name == "cfgp")
            .map(|r| (r.receiver_hint.as_str(), r.path_receiver))
            .collect();
        assert_eq!(quals, [("Sig", true), ("Cfg", true)]);
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "x" && t.type_name == "Sig::Node"),
            "{:?}",
            f.local_types
        );
        // The predicate parameter is a local over the module body.
        assert!(
            f.locals.iter().any(|b| b.name == "p" && b.param),
            "{:?}",
            f.locals
        );
    }

    #[test]
    fn an_import_of_a_local_alias_is_not_a_file() {
        let f = extract(
            "lib/SsaImpl.qll",
            "private import codeql.ssa.Ssa as SsaImplCommon\n\
             module Input { predicate p() { any() } }\n\
             import SsaImplCommon::Make<Input> as Impl\nimport Input\nimport Other\n",
        );
        let kinds: Vec<(&str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.path.as_str(), i.kind.as_str()))
            .collect();
        let local = |p: &str| {
            kinds
                .iter()
                .any(|(q, k)| q.starts_with(p) && *k == LOCAL_MODULE_IMPORT)
        };
        assert!(local("SsaImplCommon"), "{kinds:?}");
        assert!(local("Input"), "{kinds:?}");
        assert!(!local("Other") && !local("codeql"), "{kinds:?}");
        assert_eq!(f.packages, ["Input"]);
    }
}
