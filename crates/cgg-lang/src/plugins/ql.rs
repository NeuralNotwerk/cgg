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
use cgg_core::{
    ClassDecl, DefRecord, DefVariant, FileFacts, ImportRecord, LocalType, RefRecord,
    ids::FileId,
};
use std::path::Path;
use tree_sitter::{Node, Tree};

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
        tree_sitter_ql::LANGUAGE.into()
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
            scope: vec![stem],
            class: None,
            def_start: 0,
        };
        w.walk(tree.root_node());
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
                self.scope.push(name);
                self.walk_children(node);
                self.scope.pop();
            }
            "dataclass" => self.record_class(node),
            "classlessPredicate" | "datatypeBranch" => {
                match node.child_by_field_name("name").map(|n| self.text(n)) {
                    Some(name) => {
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
        for field in ["extends", "instanceof"] {
            let mut c = node.walk();
            for base in node.children_by_field_name(field, &mut c) {
                if base.kind() == "typeExpr" {
                    let text = self.text(base).trim();
                    if !text.is_empty() {
                        bases.push(text.to_string());
                    }
                }
            }
        }
        self.facts.classes.push(ClassDecl {
            class_qn: self.qualify(name),
            base_types: bases,
            line: node.start_position().row as u32 + 1,
        });
        let outer = self.class.replace(name.to_string());
        self.walk_children(node);
        self.class = outer;
    }

    /// Record a callable, then walk its body with it as its locals' scope.
    fn record_def(&mut self, node: Node, name: &str, qn: String, variant: DefVariant) {
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
            start_line: node.start_position().row as u32 + 1,
            end_line: node.end_position().row as u32 + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            ..Default::default()
        });
        let outer = std::mem::replace(&mut self.def_start, node.start_byte() as u32);
        self.walk_children(node);
        self.def_start = outer;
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
        });
    }

    /// `module Impl = Make<Input>;` — the enclosing module's name is an
    /// alias of `Make`. Its members are written `Impl::C`, so the file
    /// stem cannot qualify them; the resolver rewrites the alias.
    fn record_module_alias(&mut self, node: Node) {
        let raw = self.text(node).trim_start_matches('=').trim();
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
                "typeExpr" => ty = Some(self.text(child).trim()),
                "varName" => var = Some(self.text(child)),
                _ => {}
            }
        }
        if let (Some(ty), Some(var)) = (ty, var)
            && !ty.is_empty()
        {
            self.facts.local_types.push(LocalType {
                var_name: var.to_string(),
                type_name: ty.to_string(),
                scope_byte: self.def_start,
                type_module: String::new(),
            });
        }
    }

    /// `p(x)` or `M::p(x)`: the name, and the module written before it.
    fn record_call(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        let (Some(head), true) = (
            children
                .iter()
                .find(|n| n.kind() == "aritylessPredicateExpr"),
            children.iter().any(|n| n.kind() == "call_body"),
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
                q.split('<').next().unwrap_or(q).trim().to_string()
            })
            .unwrap_or_default();
        self.push_ref(node, name, receiver, false);
    }

    /// `x.p(…)`, `this.p()`, `super.p()`, `X.super.p()`: the member
    /// predicate's name and the receiver. A `super_ref` keeps its whole
    /// written text (`X.super`), so a qualified base is not lost.
    fn record_member_call(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        let Some(rhs) = children.iter().find(|n| n.kind() == "qualifiedRhs") else {
            return;
        };
        let Some(name) = rhs.child_by_field_name("name").map(|n| self.text(n)) else {
            return;
        };
        let receiver = match children.first() {
            Some(recv) if recv.kind() == "variable" => self.text(*recv).to_string(),
            Some(recv) if recv.kind() == "super_ref" => self.text(*recv).to_string(),
            _ => String::new(),
        };
        let unknown = receiver.is_empty();
        self.push_ref(node, name, receiver, unknown);
    }

    fn push_ref(&mut self, node: Node, name: &str, receiver: String, dot_call: bool) {
        self.facts.references.push(RefRecord {
            name: name.to_string(),
            receiver_hint: receiver,
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            dot_call,
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(name: &str, src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_ql::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        QlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from(name),
            &tree,
            src.as_bytes(),
        )
    }

    /// clean / recovered / failing corpus: the first two keep every
    /// construct the oracle names; the last yields no definition.
    #[test]
    fn corpus_classes_recover_or_fail_as_labelled() {
        fn status(src: &str) -> (bool, usize, usize) {
            let mut p = Parser::new();
            p.set_language(&tree_sitter_ql::LANGUAGE.into()).unwrap();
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

        let recovered = "overlay[local?]\nmodule;\n\npragma[nomagic]\n\
            predicate q(int y) { y = 1 }\n\
            class H { override string t() { result = q(1) } }\n";
        let (err, defs, refs) = status(recovered);
        assert!(err, "recovered corpus is a modern-syntax error tree");
        assert_eq!(
            (defs, refs),
            (2, 1),
            "q, H::t and the q(1) call across the recovered header"
        );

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
}
