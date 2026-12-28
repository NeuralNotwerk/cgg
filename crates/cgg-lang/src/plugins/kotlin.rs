//! Kotlin plugin — full callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct KotlinPlugin;

impl LanguagePlugin for KotlinPlugin {
    fn id(&self) -> &'static str {
        "kotlin"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".kt", ".kts"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            attributes: true,
            visibility: true,
            value_refs: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_kotlin_sg::LANGUAGE.into()
    }

    /// Kotlin needs no separator between declarations (`class A { fun f()
    /// {} fun g() {} }`), but the grammar does: a declaration that follows
    /// a `}` on the same line is read as an error, and the members after
    /// it are lost. The blank before such a declaration is written `;`.
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        separate_same_line_declarations(source)
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "kotlin");
        facts.kotlin = Some(Default::default());
        let mut w = KtWalker {
            ctx,
            reference_sites: ctx.reference_sites,
            bases: Vec::new(),
            source,
            facts: &mut facts,
            scope: Vec::new(),
            implicit: Vec::new(),
            in_lambda: false,
            initializer_calls: false,
            exprs: super::kotlin_values::Reader::new(source),
        };
        w.walk(tree.root_node());
        w.record_file_class(tree.root_node());
        // A data class's `copy`/`componentN`/… : call targets the source
        // never writes.
        super::generated::kotlin(tree.root_node(), source, &mut facts);
        facts
    }
}

struct KtWalker<'a, 'c> {
    /// Per-run extraction switches: registrar verbs, test-file gating.
    ctx: &'a crate::ExtractCtx<'c>,
    /// Record callable references (`::f`, `T::m`, `x::m`) as value
    /// references; see `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Supertypes of the enclosing class, innermost last.
    ///
    /// Kotlin recorded none until 0.6.8, which made every `base_types`
    /// rule for the language inert — `class Handler : RequestHandler<…>`
    /// is the *identical* contract Java's rule matches on, and it
    /// produced nothing.
    bases: Vec<Vec<String>>,
    /// Whether the node being walked sits in a lambda, whose receiver (a
    /// `T.() -> R` parameter's) the source does not show.
    in_lambda: bool,
    /// Whether the innermost function, class or object being walked has
    /// recorded a call outside the declarations nested in it.
    initializer_calls: bool,
    /// Implicit receivers of the `x.run { … }` / `x.apply { … }` /
    /// `with(x) { … }` lambdas being walked, innermost last; `""` where a
    /// declaration nested in one (a local `fun`, a class, an object
    /// expression) starts a scope of its own.
    implicit: Vec<String>,
    /// What the calls and values are read with (`kotlin_values`).
    exprs: super::kotlin_values::Reader<'a>,
}

impl<'a> KtWalker<'a, '_> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    fn walk(&mut self, node: Node) {
        // A declaration's body starts over with its own receivers.
        let outer = self.in_lambda;
        let declares = matches!(
            node.kind(),
            "function_declaration" | "class_declaration" | "object_declaration"
        );
        let outer_calls =
            declares.then(|| std::mem::replace(&mut self.initializer_calls, false));
        match node.kind() {
            "lambda_literal" => self.in_lambda = true,
            "function_declaration"
            | "class_declaration"
            | "object_declaration"
            | "object_literal" => self.in_lambda = false,
            _ => {}
        }
        self.walk_node(node);
        self.in_lambda = outer;
        if let Some(outer_calls) = outer_calls {
            self.initializer_calls = outer_calls;
        }
    }

    /// The code an `object` runs when it is first used, its superclass's
    /// arguments, `init` blocks and property initializers: one `<clinit>`,
    /// as the JVM and the Java plugin name it, spanning the object the way
    /// a class's constructor spans the class. Only where that code makes a
    /// call: any other object is no callable.
    fn record_object_initializer(&mut self, node: Node, bases: &[String]) {
        if !self.initializer_calls {
            return;
        }
        self.facts.definitions.push(DefRecord {
            simple_name: cgg_core::STATIC_INITIALIZER_NAME.to_string(),
            qualified_name: self.qn(cgg_core::STATIC_INITIALIZER_NAME),
            variant: DefVariant::Constructor,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            base_types: bases.to_vec(),
            ..Default::default()
        });
    }

    fn walk_node(&mut self, node: Node) {
        self.record_values(node);
        self.record_operator_use(node);
        if self.reference_sites {
            self.record_callable_reference(node);
        }
        if matches!(node.kind(), "class_declaration" | "object_declaration") {
            self.implicit.push(String::new());
            self.walk_decl(node);
            self.implicit.pop();
            return;
        }
        // A top-level `object X { … }` whose body closes on a line of
        // its members is misparsed as `object` `X` `{ … }` — an infix
        // expression of an empty object literal, a name and a lambda.
        // Its members are still the object's.
        if let Some((name, body)) = misparsed_object(node, self.source) {
            self.record_class(node, &name, &[]);
            self.implicit.push(String::new());
            self.bases.push(Vec::new());
            self.scope.push(name);
            let outer_calls = std::mem::replace(&mut self.initializer_calls, false);
            self.walk_children(body);
            self.record_object_initializer(node, &[]);
            self.initializer_calls = outer_calls;
            self.scope.pop();
            self.bases.pop();
            self.implicit.pop();
            return;
        }
        self.walk_decl(node);
    }

    /// What `node` declares or passes, for `cgg_resolve::kotlin_types`.
    fn record_values(&mut self, node: Node) {
        let Some(k) = self.facts.kotlin.as_deref_mut() else {
            return;
        };
        match node.kind() {
            "parameter"
            | "when_subject"
            | "variable_declaration"
            | "catch_block"
            | "class_parameter"
            | "enum_entry"
            | "property_declaration" => {
                let owner = self.scope.join(".");
                super::kotlin_values::values(node, &self.exprs, &owner, &mut k.values);
            }
            "check_expression" | "as_expression" | "type_test" => {
                if let Some(e) = super::kotlin_values::narrowed(node, &self.exprs) {
                    k.narrowed.push((node.start_byte() as u32, e));
                }
            }
            "call_expression" => {
                super::kotlin_values::lambdas(node, &self.exprs, &mut k.lambdas);
            }
            "function_declaration" => {
                let mut c = node.walk();
                let body = node
                    .children(&mut c)
                    .take_while(|c| c.kind() != ":")
                    .find(|c| c.kind() == "function_body");
                if let Some(body) = body {
                    let e = super::kotlin_values::body(body, &self.exprs);
                    if e != cgg_core::kotlin::KtExpr::Unknown {
                        let at = body.start_byte() as u32;
                        k.bodies.push((node.start_byte() as u32, at, e));
                    }
                }
            }
            _ => {}
        }
    }

    /// The implicit receiver a scope-function call gives its trailing
    /// lambda: `x` of `x.run { … }` / `x.apply { … }` / `with(x) { … }`,
    /// when `x` is a plain name.
    fn scope_receiver(&self, call: Node) -> Option<String> {
        let callee = call.child(0)?;
        let plain =
            |n: Node| (n.kind() == "simple_identifier").then(|| self.text(n).to_string());
        match callee.kind() {
            "navigation_expression" => {
                let name = nav_suffix_name(callee, self.source)?;
                if !cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_EXTENSIONS.contains(&name) {
                    return None;
                }
                plain(callee.named_child(0)?)
            }
            "simple_identifier"
                if cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_FUNCTIONS
                    .contains(&self.text(callee)) =>
            {
                let suffix = call.child_by_field_name("suffix").or_else(|| {
                    let mut c = call.walk();
                    call.children(&mut c).find(|n| n.kind() == "call_suffix")
                })?;
                let mut c = suffix.walk();
                let args = suffix
                    .children(&mut c)
                    .find(|n| n.kind() == "value_arguments")?;
                let mut ac = args.walk();
                let first = args
                    .named_children(&mut ac)
                    .find(|n| n.kind() == "value_argument")?;
                plain(first.named_child(0)?)
            }
            _ => None,
        }
    }

    fn walk_decl(&mut self, node: Node) {
        match node.kind() {
            "package_header" => {
                // package com.example
                let name = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "identifier")
                    .map(|n| self.text(n).replace(" ", "").replace("\n", ""))
                    .unwrap_or_default();
                if !name.is_empty() {
                    if !self.facts.packages.contains(&name) {
                        self.facts.packages.push(name.clone());
                    }
                    // The identifier node already joins its
                    // simple_identifier children with dots, which is the
                    // separator we want, so the text is used as-is.
                    self.scope.push(name);
                }
                return;
            }
            "import_header" => {
                self.record_import(node);
                return;
            }
            "class_declaration" => {
                let name = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "type_identifier")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let class_bases = kotlin_bases(node, self.source);
                if !name.is_empty() {
                    self.record_class(node, &name, &class_bases);
                    super::record_class_annotations(self.facts, node, self.source, &name);
                    // Emit the class as a Constructor callable so that
                    // `Foo()` calls resolve to it.
                    let qn = self.qn(&name);
                    let (sl, el) = (
                        (node.start_position().row as u32) + 1,
                        (node.end_position().row as u32) + 1,
                    );
                    self.facts.definitions.push(cgg_core::DefRecord {
                        simple_name: name.clone(),
                        qualified_name: qn,
                        variant: cgg_core::DefVariant::Constructor,
                        start_line: sl,
                        end_line: el,
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        signature_hint: super::extract_signature(self.text(node)),
                        visibility: String::new(),
                        attributes: constructor_attributes(node, self.source),
                        ..Default::default()
                    });
                    self.scope.push(name);
                    self.bases.push(class_bases);
                    self.walk_children(node);
                    self.bases.pop();
                    self.scope.pop();
                } else {
                    self.bases.push(class_bases);
                    self.walk_children(node);
                    self.bases.pop();
                }
                return;
            }
            "object_declaration" => {
                let name = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "type_identifier")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // An object's methods see the object's own supertypes,
                // not those of a class it happens to be nested in.
                let object_bases = kotlin_bases(node, self.source);
                if !name.is_empty() {
                    self.record_class(node, &name, &object_bases);
                }
                self.bases.push(object_bases.clone());
                if !name.is_empty() {
                    self.scope.push(name);
                    let before = self.facts.references.len();
                    self.walk_children(node);
                    self.record_object_initializer(node, &object_bases);
                    // An object with no initializer of its own, inside a
                    // class: the call would be read as the class's.
                    if self.initializer_calls || !inside_a_class(node) {
                        let mut c = node.walk();
                        let call = node
                            .children(&mut c)
                            .find_map(|s| self.super_construction(s));
                        if let Some(call) = call {
                            self.facts.references.insert(before, call);
                        }
                    }
                    self.scope.pop();
                } else {
                    self.walk_children(node);
                }
                self.bases.pop();
                return;
            }
            "companion_object" => {
                // companion object { ... } — methods are static-like
                let recorded = self.facts.definitions.len();
                self.walk_children(node);
                let class = self.scope.join(".");
                let name = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "type_identifier")
                    .map(|n| self.text(n).to_string());
                if let Some(k) = self.facts.kotlin.as_deref_mut() {
                    let members = &self.facts.definitions[recorded..];
                    k.companion_members
                        .extend(members.iter().map(|d| d.start_byte));
                    if let Some(name) = name.filter(|n| n != "Companion") {
                        k.companions.push((format!("{class}.{name}"), class));
                    }
                }
                return;
            }
            "function_declaration" => {
                let recorded = self.facts.definitions.len();
                self.record_function(node);
                super::record_local_function(self.facts, recorded, node, true);
                // A member of an interface or abstract class with no
                // body: a declaration. An `external` (out-of-tree body)
                // or `expect` (body in the `actual`) one is not.
                {
                    let bodiless = !self.scope.is_empty()
                        && !node
                            .children(&mut node.walk())
                            .any(|c| c.kind() == "function_body")
                        && !has_modifier_token(
                            node,
                            self.source,
                            &["external", "expect"],
                        );
                    super::attrs::mark_abstract_from(
                        &mut self.facts.definitions,
                        recorded,
                        bodiless,
                    );
                }
                self.implicit.push(String::new());
                self.walk_children(node);
                self.implicit.pop();
                return;
            }
            "object_literal" => {
                // `object : PagingSource<…>() { override fun load… }`: the
                // members implement the expression's supertypes, not the
                // bases of the class it is written in.
                let bases = kotlin_bases(node, self.source);
                if let Some(body) = child_of_kind(node, "class_body") {
                    super::record_anonymous_body(self.facts, body, bases.clone());
                }
                self.bases.push(bases);
                self.implicit.push(String::new());
                self.walk_children(node);
                self.implicit.pop();
                self.bases.pop();
                return;
            }
            // `RED { override fun parse() … }`: a subclass of the enum.
            "enum_entry" => {
                if let (Some(body), Some(e)) =
                    (child_of_kind(node, "class_body"), self.scope.last())
                {
                    super::record_anonymous_body(self.facts, body, vec![e.clone()]);
                }
            }
            "type_alias" => {
                self.record_type_alias(node);
                return;
            }
            // An object's is recorded with the object.
            "delegation_specifier"
                if node
                    .parent()
                    .is_none_or(|p| p.kind() != "object_declaration") =>
            {
                self.facts.references.extend(self.super_construction(node));
            }
            "call_expression" => {
                self.record_call(node);
                // `x.run { m() }`: inside the lambda `m` is first `x`'s.
                match self.scope_receiver(node) {
                    Some(recv) => {
                        let mut c = node.walk();
                        for child in node.children(&mut c) {
                            if child.kind() == "call_suffix" {
                                let mut cc = child.walk();
                                for part in child.children(&mut cc) {
                                    if part.kind() == "annotated_lambda" {
                                        self.implicit.push(recv.clone());
                                        self.walk(part);
                                        self.implicit.pop();
                                    } else {
                                        self.walk(part);
                                    }
                                }
                            } else {
                                self.walk(child);
                            }
                        }
                    }
                    None => self.walk_children(node),
                }
                return;
            }
            "property_declaration" => {
                // val svc: Service = ... / var helper: Helper = ...
                let recorded = self.facts.local_types.len();
                self.record_local_type(node);
                self.record_top_level_type(node, recorded);
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// The class `@file:JvmName("Server")` (alone or in a list,
    /// `@file:[JvmName("Server") JvmMultifileClass]`) gives the file's
    /// top-level functions.
    fn record_file_class(&mut self, root: Node) {
        let mut c = root.walk();
        for a in root
            .children(&mut c)
            .take_while(|n| !n.kind().ends_with("_declaration"))
            .filter(|n| n.kind() == "file_annotation")
        {
            let name = self.text(a).split_once("JvmName").and_then(|(_, rest)| {
                let args = rest.trim_start().strip_prefix('(')?;
                let args = args.trim_start();
                let value = match args.strip_prefix("name") {
                    Some(v) => v.trim_start().strip_prefix('=')?.trim_start(),
                    None => args,
                };
                value.strip_prefix('"')?.split_once('"').map(|(n, _)| n)
            });
            let Some(name) = name.filter(|n| !n.is_empty() && !n.contains('$')) else {
                continue;
            };
            let name = name.to_string();
            self.facts.view_refs.push(cgg_core::facts::ViewRef {
                kind: super::KOTLIN_FILE_CLASS_KIND.into(),
                name,
                site_line: a.start_position().row as u32 + 1,
                site_byte: a.start_byte() as u32,
                detail: String::new(),
            });
            return;
        }
    }

    /// Every class and object with its supertypes, including one with no
    /// methods: an inheritance chain seeded from method records alone ends
    /// at a bodiless `class Mid : Base()`, so `Leaf`'s `super.start()` and
    /// an inherited `leaf.start()` never reached `Base.start`.
    fn record_class(&mut self, node: Node, name: &str, bases: &[String]) {
        self.facts.classes.push(cgg_core::ClassDecl {
            class_qn: self.qn(name),
            base_types: bases.to_vec(),
            line: (node.start_position().row as u32) + 1,
        });
    }

    /// `typealias Base = PagingSource<Int, String>`, as (alias, aliased
    /// type as written): a class declaring `: Base()` derives from the
    /// aliased type, and a value declared `Base` is one.
    fn record_type_alias(&mut self, node: Node) {
        let mut c = node.walk();
        let mut name = String::new();
        let mut target = String::new();
        let mut after_eq = false;
        for child in node.children(&mut c) {
            match child.kind() {
                "type_identifier" if name.is_empty() && !after_eq => {
                    name = self.text(child).to_string();
                }
                "=" => after_eq = true,
                _ if after_eq && child.is_named() && target.is_empty() => {
                    target = collapse_ws(self.text(child));
                }
                _ => {}
            }
        }
        if name.is_empty() || target.is_empty() || name == target {
            return;
        }
        self.facts.type_aliases.push(cgg_core::MacroAlias {
            name,
            replacement: target,
            scope: String::new(),
        });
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

    fn record_function(&mut self, node: Node) {
        // function_declaration has simple_identifier as name
        let name = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "simple_identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }

        // Check if it's an extension function (has receiver_type field)
        let is_extension = node
            .children(&mut node.walk())
            .any(|c| c.kind() == "receiver_type");
        let variant = if is_extension {
            DefVariant::InherentMethod
        } else if self.scope.is_empty() {
            DefVariant::FreeFunction
        } else {
            DefVariant::InherentMethod
        };

        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        let bases = self.bases.last().cloned().unwrap_or_default();
        self.facts.definitions.push(DefRecord {
            base_types: bases,
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: self.function_signature(node),
            visibility: String::new(),
            vis: kotlin_vis(node, self.source),
            attributes: super::attrs::with_override_marker(
                node,
                super::attrs::collect(node, self.source),
            ),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        let ident = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "identifier")
            .map(|n| self.text(n).replace(" ", "").replace("\n", ""))
            .unwrap_or_default();
        if ident.is_empty() {
            return;
        }

        if node
            .children(&mut node.walk())
            .any(|c| c.kind() == "wildcard_import")
        {
            self.facts.star_imports.push(ident.clone());
        }

        // Check for alias: `import ... as Alias`
        let explicit_alias = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "import_alias")
            .and_then(|a| {
                a.children(&mut a.walk()).find(|c| {
                    c.kind() == "type_identifier" || c.kind() == "simple_identifier"
                })
            })
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();

        // For non-aliased imports, the binding name is the last segment.
        // `import com.example.Helper` -> alias "Helper"
        let alias = if !explicit_alias.is_empty() {
            explicit_alias
        } else {
            ident.rsplit('.').next().unwrap_or("").to_string()
        };

        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "import".into(),
            path: ident,
            alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// A function's signature up to its body: the declared return type
    /// after the parameter list included (`fun make(): Tool`), which the
    /// shared reader cuts at the `:` (WS35).
    fn function_signature(&self, node: Node) -> String {
        match node
            .named_children(&mut node.walk())
            .find(|c| c.kind() == "function_body")
        {
            Some(body) => {
                let head = std::str::from_utf8(
                    &self.source[node.start_byte()..body.start_byte()],
                )
                .unwrap_or("");
                head.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .trim_end_matches(['{', '='])
                    .trim()
                    .to_string()
            }
            None => super::extract_signature(self.text(node)),
        }
    }

    /// The type just recorded for a property other files name bare: a
    /// top-level one that is neither `private` nor an extension.
    fn record_top_level_type(&mut self, node: Node, recorded: usize) {
        let extension = node
            .children(&mut node.walk())
            .take_while(|c| c.kind() != "variable_declaration")
            .any(|c| c.kind() == ".");
        if node.parent().is_none_or(|p| p.kind() != "source_file")
            || extension
            || kotlin_vis(node, self.source) == cgg_core::Vis::Private
        {
            return;
        }
        for t in &self.facts.local_types[recorded..] {
            self.facts.module_types.push(cgg_core::ModuleType {
                var_name: t.var_name.clone(),
                type_name: t.type_name.clone(),
                decl_byte: t.scope_byte,
                start_byte: 0,
                end_byte: u32::MAX,
                mutable: false,
            });
        }
    }

    fn record_local_type(&mut self, node: Node) {
        // property_declaration -> variable_declaration -> simple_identifier + user_type -> type_identifier
        let var_decl = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "variable_declaration");
        let Some(var_decl) = var_decl else { return };
        let var_name = var_decl
            .children(&mut var_decl.walk())
            .find(|c| c.kind() == "simple_identifier")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        if var_name.is_empty() {
            return;
        }

        // Try explicit type annotation first. A nullable `Foo?` is a `Foo`
        // for every call made on it (`h?.run()`, `h!!.run()`).
        let type_name = var_decl
            .children(&mut var_decl.walk())
            .find_map(|c| match c.kind() {
                "user_type" => Some(c),
                "nullable_type" => {
                    c.children(&mut c.walk()).find(|n| n.kind() == "user_type")
                }
                _ => None,
            })
            // The path as written: `Outer.Inner`, `okio.Buffer`.
            .map(|ut| {
                ut.children(&mut ut.walk())
                    .filter(|c| c.kind() == "type_identifier")
                    .map(|n| self.text(n))
                    .collect::<Vec<_>>()
                    .join(".")
            })
            .unwrap_or_default();
        if type_name
            .rsplit('.')
            .next()
            .is_some_and(|last| last.starts_with(char::is_uppercase))
        {
            self.facts.local_types.push(cgg_core::LocalType {
                var_name,
                type_name,
                scope_byte: node.start_byte() as u32,
                type_module: String::new(),
            });
            return;
        }

        // Infer from RHS constructor: val x = Foo(...) or val x = Foo.create(...)
        // The RHS is a sibling of variable_declaration in property_declaration
        // `val x get() = Foo(…)`: the getter's expression is the value.
        let call = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "call_expression")
            .or_else(|| {
                let getter = crate::property_reads::accessors(node)
                    .find(|a| a.kind() == "getter")?;
                let body = getter
                    .named_children(&mut getter.walk())
                    .find(|c| c.kind() == "function_body")?;
                body.child(0).filter(|c| c.kind() == "=")?;
                body.named_child(0)
                    .filter(|c| c.kind() == "call_expression")
            });
        if let Some(call) = call {
            let callee = call.child(0);
            if let Some(callee) = callee {
                let callee_text = self.text(callee);
                // Direct constructor: Foo(...), Outer.Inner(...)
                if callee_text.split('.').all(|seg| {
                    seg.starts_with(char::is_uppercase)
                        && seg.chars().all(|c| c.is_alphanumeric() || c == '_')
                }) {
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name: callee_text.to_string(),
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                } else if callee.kind() == "simple_identifier"
                    && callee_text.starts_with(char::is_lowercase)
                    // A written type (`val f: () -> T = make()`) is the
                    // local's, never the call's.
                    && var_decl.named_child_count() == 1
                {
                    // `val t = make()`: the bare call's result, typed by
                    // what `make` is declared to return (WS35,
                    // `type_hints::CALL_RESULT_LANGS`).
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name: format!("{callee_text}()"),
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                }
            }
        }
    }

    /// `class Mid : Base(1)`, `object : Base() { … }`: the call of the
    /// superclass's constructor `spec` is, when written with arguments.
    fn super_construction(&self, spec: Node) -> Option<RefRecord> {
        let call = spec
            .named_child(0)
            .filter(|_| spec.kind() == "delegation_specifier")
            .filter(|c| c.kind() == "constructor_invocation")?;
        let ty = call.named_child(0).filter(|t| t.kind() == "user_type")?;
        let written = collapse_ws(self.text(ty));
        let path = written.split('<').next().unwrap_or(&written).trim();
        let (recv, name) = path.rsplit_once('.').unwrap_or(("", path));
        (!name.is_empty()).then(|| RefRecord {
            name: name.to_string(),
            receiver_hint: recv.to_string(),
            site_line: (call.start_position().row as u32) + 1,
            site_byte: call.start_byte() as u32,
            arity: arguments_arity(call),
            ..Default::default()
        })
    }

    fn record_call(&mut self, node: Node) {
        // call_expression -> first child is the callee
        let callee = node.child(0);
        let Some(callee) = callee else { return };
        let (name, recv) = match callee.kind() {
            "simple_identifier" => {
                (self.text(callee).to_string(), (String::new(), false))
            }
            "navigation_expression" => {
                // `obj.method()`: the method is the last navigation
                // suffix, the receiver everything in front of it — a
                // chain (`a.b`, `this.x`), a call (`x.a()`, `Foo()`), a
                // `x!!`, a parenthesised expression. Only the plain
                // identifier used to be kept: every other receiver came
                // out empty and the call was resolved as a bare one, so
                // `other.stream.close()` bound to the enclosing class's
                // own `close` at high (FINDINGS A3).
                let Some(name) = nav_suffix_name(callee, self.source) else {
                    return;
                };
                let Some(base) = callee.named_child(0) else {
                    return;
                };
                // `Foo(x).m()`, `(x as Foo).m()`, `(x).m()`: the type a
                // construction or cast names, or the parenthesised value
                // (`crate::receiver`).
                let p = crate::receiver::peel("kotlin", base, self.source);
                let recv = match p.type_name() {
                    Some(t) => (t, true),
                    None => (self.receiver_text(p.node), false),
                };
                (name.to_string(), recv)
            }
            _ => return,
        };
        self.initializer_calls = true;
        let (mut recv, typed_receiver) = recv;
        // `Foo.Companion.m()` is `Foo.m()`: a companion's members are
        // recorded as its class's.
        if let Some(class) = recv.strip_suffix(".Companion") {
            recv.truncate(class.len());
        }
        if name.is_empty() {
            return;
        }
        // A receiver the text could not be recovered for is still a
        // receiver: the call must not be read as a bare one.
        let dot_call = recv.is_empty() && callee.kind() == "navigation_expression";
        // A bare call in a scope-function lambda: its implicit receiver.
        let (recv, implicit_receiver) = match self.implicit.last() {
            Some(x) if recv.is_empty() && !dot_call && !x.is_empty() => (x.clone(), true),
            _ => (recv, false),
        };
        let bare_call = recv.is_empty() || implicit_receiver;
        let arity = call_arity(node);
        let context = if bare_call {
            name.clone()
        } else {
            format!("{recv}.{name}")
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            dot_call,
            implicit_receiver,
            typed_receiver,
            loose_self: bare_call && self.in_lambda,
            arity,
            arg_labels: match arity {
                Some(_) => call_labels(node, self.source),
                None => Vec::new(),
            },
            kotlin: super::kotlin_values::site(node, &self.exprs),
            ..Default::default()
        });
        // A registration call (Ktor's `get("/x") { … }`, `onCallReceive
        // { … }`): each closure it is handed is minted as a
        // `handler_at_<line>` callable a rule can enter. Only the
        // closures: argument capture would re-record a call written as
        // an argument (`put("k", f.rel())` in `buildJsonObject`) at the
        // call's own byte. A verb called through an explicit receiver
        // counts only where a rule writes that receiver
        // (`ExpectDeprecationExtension.intercept { … }` is not Ktor's).
        if (bare_call && self.ctx.bare_registrars_allowed(&self.facts.imports))
            || self.ctx.is_registrar_path(&context)
        {
            self.record_inline_handlers(node, &context);
        }
    }

    /// As Swift's: only for a call some rule names (with its receiver,
    /// when the rule writes one), so `list.forEach { … }` mints nothing.
    fn record_inline_handlers(&mut self, node: Node, context: &str) {
        if !self.ctx.is_registrar_context(context) {
            return;
        }
        let route = super::registrar::route_of(node, self.source);
        for closure in super::registrar::inline_closures(node) {
            let line = (closure.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            let qualified_name = self.qn(&simple);
            self.facts.definitions.push(cgg_core::DefRecord {
                simple_name: simple.clone(),
                qualified_name,
                variant: cgg_core::DefVariant::NamedClosure,
                start_line: line,
                end_line: (closure.end_position().row as u32) + 1,
                start_byte: closure.start_byte() as u32,
                end_byte: closure.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(closure)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.to_string(),
                route: route.clone(),
                name_arg: super::registrar::name_arg_of(node, self.source),
                slot: super::registrar::handler_slot(closure, node, self.source),
                ..Default::default()
            });
        }
    }

    /// The calls `node` writes as syntax ([`FileFacts::operator_uses`]),
    /// on a receiver with a name or a construction.
    fn record_operator_use(&mut self, node: Node) {
        // Every node comes through here: most are told by their kind alone.
        if !matches!(
            node.kind(),
            "additive_expression"
                | "multiplicative_expression"
                | "comparison_expression"
                | "equality_expression"
                | "range_expression"
                | "check_expression"
                | "prefix_expression"
                | "postfix_expression"
                | "infix_expression"
                | "indexing_expression"
                | "directly_assignable_expression"
                | "assignment"
                | "for_statement"
                | "property_delegate"
                | "property_declaration"
                | "call_expression"
        ) {
            return;
        }
        let op = |s: &Self| {
            node.children(&mut node.walk())
                .find(|c| !c.is_named())
                .map(|c| (c, s.text(c).to_string()))
        };
        let (first, last) = (
            node.named_child(0),
            node.named_child((node.named_child_count() as u32).saturating_sub(1)),
        );
        // (function, receiver, where, argument count)
        let mut uses: Vec<(&str, Option<Node>, Node, u32)> = Vec::new();
        match node.kind() {
            "additive_expression"
            | "multiplicative_expression"
            | "comparison_expression"
            | "range_expression" => {
                let Some((at, op)) = op(self) else { return };
                let name = match op.as_str() {
                    "+" => "plus",
                    "-" => "minus",
                    "*" => "times",
                    "/" => "div",
                    "%" => "rem",
                    ".." => "rangeTo",
                    "..<" => "rangeUntil",
                    "<" | ">" | "<=" | ">=" => "compareTo",
                    _ => return,
                };
                uses.push((name, first, at, 1));
            }
            // `a == b` is `a.equals(b)`; against `null` it calls nothing.
            "equality_expression" => {
                let Some((at, op)) = op(self) else { return };
                let null = |n: Option<Node>| n.is_none_or(|n| n.kind() == "null_literal");
                if !matches!(op.as_str(), "==" | "!=") || null(first) || null(last) {
                    return;
                }
                uses.push(("equals", first, at, 1));
            }
            "check_expression"
                if node.children(&mut node.walk()).any(|c| c.kind() == "in") =>
            {
                let Some((at, _)) = op(self) else { return };
                uses.push(("contains", last, at, 1));
            }
            "prefix_expression" | "postfix_expression" => {
                let Some((at, op)) = op(self) else { return };
                let name = match op.as_str() {
                    "-" => "unaryMinus",
                    "+" => "unaryPlus",
                    "!" => "not",
                    "++" => "inc",
                    "--" => "dec",
                    _ => return,
                };
                uses.push((name, last, at, 0));
            }
            "infix_expression" => {
                let Some(f) = node
                    .named_child(1)
                    .filter(|f| f.kind() == "simple_identifier")
                else {
                    return;
                };
                let name = self.text(f).to_string();
                self.push_operator_use(&name, first, f, 1);
                return;
            }
            "indexing_expression" | "directly_assignable_expression" => {
                let Some(suffix) = last.filter(|s| s.kind() == "indexing_suffix") else {
                    return;
                };
                let n = suffix.named_child_count() as u32;
                let write = node.kind() == "directly_assignable_expression";
                let compound = write
                    && node
                        .next_sibling()
                        .is_some_and(|o| !o.is_named() && self.text(o) != "=");
                if !write || compound {
                    uses.push(("get", first, suffix, n));
                }
                if write {
                    uses.push(("set", first, suffix, n + 1));
                }
            }
            "assignment" => {
                let Some((at, op)) = op(self) else { return };
                let name = match op.as_str() {
                    "+=" => "plusAssign",
                    "-=" => "minusAssign",
                    "*=" => "timesAssign",
                    "/=" => "divAssign",
                    "%=" => "remAssign",
                    _ => return,
                };
                let target = first.filter(|t| t.named_child_count() == 1);
                uses.push((name, target.and_then(|t| t.named_child(0)), at, 1));
            }
            "for_statement" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node.children(&mut c).collect();
                let Some(i) = kids.iter().position(|k| k.kind() == "in") else {
                    return;
                };
                uses.push(("iterator", kids.get(i + 1).copied(), kids[i], 0));
            }
            "property_delegate" => {
                uses.push(("getValue", first, node, 2));
                uses.push(("provideDelegate", first, node, 2));
                if node.parent().is_some_and(|p| {
                    p.children(&mut p.walk()).any(|c| {
                        c.kind() == "binding_pattern_kind" && self.text(c) == "var"
                    })
                }) {
                    uses.push(("setValue", first, node, 3));
                }
            }
            "property_declaration" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node.children(&mut c).collect();
                let (Some(names), Some(eq)) = (
                    kids.iter()
                        .find(|k| k.kind() == "multi_variable_declaration"),
                    kids.iter().position(|k| k.kind() == "="),
                ) else {
                    return;
                };
                let value = kids.get(eq + 1).copied();
                for (i, v) in names.named_children(&mut names.walk()).enumerate() {
                    if self.text(v) != "_" {
                        self.push_operator_use(
                            &format!("component{}", i + 1),
                            value,
                            v,
                            0,
                        );
                    }
                }
                return;
            }
            "call_expression" => {
                let Some(callee) = first.filter(|c| {
                    c.kind() == "simple_identifier"
                        || c.kind() == "navigation_expression"
                            && c.named_child(0)
                                .is_some_and(|b| b.kind() == "this_expression")
                }) else {
                    return;
                };
                // `Foo(…)` constructs.
                if self.text(callee).starts_with(char::is_uppercase) {
                    return;
                }
                let Some(n) = call_arity(node) else { return };
                uses.push(("invoke", Some(callee), node, n));
            }
            _ => return,
        }
        for (name, recv, at, arity) in uses {
            self.push_operator_use(name, recv, at, arity);
        }
    }

    fn push_operator_use(
        &mut self,
        name: &str,
        recv: Option<Node>,
        at: Node,
        arity: u32,
    ) {
        let Some(recv) = recv else { return };
        let p = crate::receiver::peel("kotlin", recv, self.source);
        let (hint, typed_receiver) = match p.type_name() {
            Some(t) => (t, true),
            None if matches!(
                p.node.kind(),
                "simple_identifier"
                    | "navigation_expression"
                    | "this_expression"
                    | "string_literal"
            ) =>
            {
                (self.receiver_text(p.node), false)
            }
            // One with no name is typed by its expression
            // (`cgg_resolve::kotlin_types`).
            None if matches!(
                p.node.kind(),
                "call_expression"
                    | "parenthesized_expression"
                    | "as_expression"
                    | "elvis_expression"
                    | "additive_expression"
                    | "multiplicative_expression"
                    | "range_expression"
                    | "infix_expression"
                    | "indexing_expression"
                    | "postfix_expression"
                    | "prefix_expression"
                    | "if_expression"
            ) =>
            {
                ("()".to_string(), false)
            }
            None => return,
        };
        // The argument follows the operator or stands in the brackets.
        let arg = match at.kind() {
            _ if arity != 1 || name == "contains" => None,
            "indexing_suffix" => at.named_child(0),
            "call_expression" => None,
            _ => at.next_named_sibling(),
        };
        let value = match name {
            "invoke" => hint.rsplit('.').next().unwrap_or(&hint),
            _ => "",
        };
        let context = format!("{}{value}", cgg_core::OPERATOR_USE_CONTEXT);
        let site = cgg_core::kotlin::KtSite {
            receiver: super::kotlin_values::expr(recv, &self.exprs),
            args: arg
                .iter()
                .map(|a| cgg_core::kotlin::KtArg {
                    label: String::new(),
                    value: super::kotlin_values::expr(*a, &self.exprs),
                })
                .collect(),
            ..Default::default()
        };
        self.facts.operator_uses.push(RefRecord {
            name: name.to_string(),
            receiver_hint: hint,
            typed_receiver,
            site_line: (at.start_position().row as u32) + 1,
            site_byte: at.start_byte() as u32,
            arity: Some(arity),
            arg_type: arg
                .and_then(|a| literal_type(a, self.source))
                .map(str::to_string),
            context,
            kotlin: Some(Box::new(site)),
            ..Default::default()
        });
    }

    /// A callable reference names a function without calling it, wherever
    /// it is written: `::f`, `Type::m`, `obj::m` (`callable_reference`)
    /// and `this::m`, `a.b::m` (a navigation through `::`). Recorded the
    /// way the call it stands for is — `f` bare, `m` through `Type`,
    /// `obj` or `this` — marked `value_ref`, so what it resolves to is a
    /// reference edge. A class literal (`Foo::class`, `this::class`) names
    /// no member and is not recorded; a property reference (`Item::name`)
    /// is dropped before resolution when no callable carries the name
    /// (`value_refs::prune`).
    fn record_callable_reference(&mut self, node: Node) {
        let mut typed_receiver = false;
        let (name_node, recv) = match node.kind() {
            "callable_reference" => {
                let mut c = node.walk();
                let mut ty = None;
                let mut name = None;
                for ch in node.named_children(&mut c) {
                    match ch.kind() {
                        "type_identifier" => ty = Some(ch),
                        "simple_identifier" => name = Some(ch),
                        _ => {}
                    }
                }
                let Some(name) = name else { return };
                (
                    name,
                    ty.map(|t| self.text(t).to_string()).unwrap_or_default(),
                )
            }
            "navigation_expression" => {
                let Some(suffix) = node
                    .named_child((node.named_child_count() as u32).saturating_sub(1))
                    .filter(|s| s.kind() == "navigation_suffix")
                else {
                    return;
                };
                let mut c = suffix.walk();
                if !suffix.children(&mut c).any(|t| t.kind() == "::") {
                    return;
                }
                let Some(name) = suffix
                    .named_child(0)
                    .filter(|n| n.kind() == "simple_identifier")
                else {
                    return;
                };
                let Some(base) = node.named_child(0) else {
                    return;
                };
                // `Foo()::m` is a `Foo`'s, as `Foo().m()` is.
                let p = crate::receiver::peel("kotlin", base, self.source);
                match p.type_name() {
                    Some(t) => {
                        typed_receiver = true;
                        (name, t)
                    }
                    None => (name, self.receiver_text(p.node)),
                }
            }
            _ => return,
        };
        let name = self.text(name_node).to_string();
        if name.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            typed_receiver,
            site_line: (name_node.start_position().row as u32) + 1,
            site_byte: name_node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    /// The receiver expression as source text, rebuilt from the tree the
    /// way the other plugins record theirs (`a.b`, `this.x`, `x.a()`),
    /// with whitespace, comments and line breaks inside a chain left out
    /// and argument lists — often whole trailing-lambda bodies — elided
    /// to `()`. A non-null assertion (`x!!`) is its operand: it changes
    /// nullability, not the value. String literals are `""`.
    fn receiver_text(&self, n: Node) -> String {
        match n.kind() {
            "simple_identifier" => self.text(n).to_string(),
            "super_expression" => "super".to_string(),
            // `this@Outer` where `Outer` is an enclosing class or object
            // is that class's instance: recorded as the type, as a
            // constructed receiver is. Any other label (`this@apply`,
            // a lambda's or extension function's) keeps its text.
            "this_expression" => {
                let mut c = n.walk();
                let label = n
                    .children(&mut c)
                    .find(|c| c.kind() == "type_identifier")
                    .map(|l| self.text(l));
                match label {
                    Some(l) if self.scope.iter().any(|s| s == l) => l.to_string(),
                    _ => collapse_ws(self.text(n)),
                }
            }
            "navigation_expression" => {
                match (n.named_child(0), nav_suffix_name(n, self.source)) {
                    (Some(base), Some(name)) => {
                        format!("{}.{name}", self.receiver_text(base))
                    }
                    _ => collapse_ws(self.text(n)),
                }
            }
            "postfix_expression"
                if n.child((n.child_count() as u32).saturating_sub(1))
                    .is_some_and(|c| c.kind() == "!!") =>
            {
                n.named_child(0)
                    .map(|op| self.receiver_text(op))
                    .unwrap_or_default()
            }
            "call_expression" => match n.child(0) {
                Some(callee) => format!("{}()", self.receiver_text(callee)),
                None => collapse_ws(self.text(n)),
            },
            "string_literal" | "line_string_literal" | "multi_line_string_literal" => {
                "\"\"".to_string()
            }
            _ => collapse_ws(self.text(n)),
        }
    }
}

/// The type of a literal.
pub(super) fn literal_type(n: Node, source: &[u8]) -> Option<&'static str> {
    let int = |radix, prefix| {
        let text = n.utf8_text(source).ok()?.replace('_', "");
        let fits = i32::from_str_radix(text.get(prefix..)?, radix).is_ok();
        Some(if fits { "Int" } else { "Long" })
    };
    Some(match n.kind() {
        "string_literal" => "String",
        "integer_literal" => int(10, 0)?,
        "hex_literal" => int(16, 2)?,
        "bin_literal" => int(2, 2)?,
        "long_literal" => "Long",
        "character_literal" => "Char",
        "boolean_literal" => "Boolean",
        _ => return None,
    })
}

/// The class's own annotations plus those written on its constructors:
/// the class is the one constructor callable, so `class P @Inject
/// constructor(…)` and a secondary `@Autowired constructor(…)` mark it.
fn constructor_attributes(class: Node, source: &[u8]) -> Vec<String> {
    let mut out = super::attrs::collect(class, source);
    let mut add = |n: Node| {
        for a in super::attrs::collect(n, source) {
            if !out.contains(&a) {
                out.push(a);
            }
        }
    };
    let mut cursor = class.walk();
    for child in class.named_children(&mut cursor) {
        match child.kind() {
            "primary_constructor" => add(child),
            "class_body" => {
                let mut inner = child.walk();
                for m in child.named_children(&mut inner) {
                    if m.kind() == "secondary_constructor" {
                        add(m);
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn child_of_kind<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}

/// Supertypes of a class or object declaration, in declaration order.
///
/// Read from the grammar: each `delegation_specifier`'s type, whether it
/// is written bare (`I`), as a superclass constructor call (`Base()`,
/// `Exception("x")`) or as a delegation (`I by impl`). The shared
/// text-based `attrs::base_types` rejects the last two forms, so a Kotlin
/// class's superclass was never recorded — its inherited methods could not
/// be found and `super.m()` could not be resolved through it.
fn kotlin_bases(node: Node, source: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut specs: Vec<Node> = Vec::new();
    let mut c = node.walk();
    for child in node.children(&mut c) {
        match child.kind() {
            "delegation_specifier" => specs.push(child),
            "delegation_specifiers" => {
                let mut cc = child.walk();
                specs.extend(
                    child
                        .children(&mut cc)
                        .filter(|n| n.kind() == "delegation_specifier"),
                );
            }
            _ => {}
        }
    }
    for spec in specs {
        let mut sc = spec.walk();
        let ty = spec.children(&mut sc).find_map(|n| match n.kind() {
            "user_type" => Some(n),
            "constructor_invocation" | "explicit_delegation" => {
                let mut nc = n.walk();
                n.children(&mut nc).find(|t| t.kind() == "user_type")
            }
            _ => None,
        });
        let Some(ty) = ty.and_then(|t| t.utf8_text(source).ok()) else {
            continue;
        };
        let ty = collapse_ws(ty);
        if !ty.is_empty() && !out.contains(&ty) {
            out.push(ty);
        }
    }
    out
}

/// The member a navigation expression selects: `close` in `a.b.close`,
/// `m` in `x?.m`.
fn nav_suffix_name<'s>(nav: Node, source: &'s [u8]) -> Option<&'s str> {
    let mut c = nav.walk();
    let suffix = nav
        .children(&mut c)
        .filter(|c| c.kind() == "navigation_suffix")
        .last()?;
    let mut c = suffix.walk();
    let id = suffix
        .children(&mut c)
        .find(|c| c.kind() == "simple_identifier")?;
    id.utf8_text(source).ok().filter(|s| !s.is_empty())
}

/// Runs of whitespace (line breaks and indentation of a wrapped
/// expression) as one space.
fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether one of `node`'s `modifiers` is a token of one of `kinds`.
fn has_modifier_token(node: Node, source: &[u8], kinds: &[&str]) -> bool {
    fn any_token(n: Node, kinds: &[&str]) -> bool {
        if kinds.contains(&n.kind()) {
            return true;
        }
        let mut c = n.walk();
        n.children(&mut c).any(|ch| any_token(ch, kinds))
    }
    let mut c = node.walk();
    node.children(&mut c)
        .filter(|c| c.kind() == "modifiers")
        .any(|m| any_token(m, kinds))
        || super::kotlin_headers::left_out(node, source)
            .iter()
            .any(|w| kinds.contains(w))
}

/// Project the declaration's visibility modifier onto the shared
/// vocabulary. The *absent* case is the interesting one and differs per
/// language, which is exactly why this normalization belongs in the
/// plugin: here it is `Vis::Public`.
///
/// Read from the grammar's `visibility_modifier` token, as WS2 did for
/// Java and C#. It used to be read from the signature text cut at the
/// first `(`, which an annotation argument ends early: `@Suppress("x")
/// private fun f()` read as public.
pub(super) fn kotlin_vis(node: Node, source: &[u8]) -> cgg_core::Vis {
    let mut c = node.walk();
    for m in node.children(&mut c).filter(|c| c.kind() == "modifiers") {
        let mut mc = m.walk();
        for v in m
            .children(&mut mc)
            .filter(|c| c.kind() == "visibility_modifier")
        {
            let Some(tok) = v.child(0) else { continue };
            match tok.kind() {
                "public" => return cgg_core::Vis::Public,
                "protected" => return cgg_core::Vis::Protected,
                "private" => return cgg_core::Vis::Private,
                "internal" => return cgg_core::Vis::Internal,
                _ => {}
            }
        }
    }
    super::kotlin_headers::left_out(node, source)
        .iter()
        .find_map(|w| match *w {
            "private" => Some(cgg_core::Vis::Private),
            "internal" => Some(cgg_core::Vis::Internal),
            _ => None,
        })
        .unwrap_or(cgg_core::Vis::Public)
}

/// The name and body of a top-level `object X { … }` the grammar read as
/// an infix expression: an `object_literal` that is the bare keyword, a
/// `simple_identifier`, and a `lambda_literal` holding the members.
pub(crate) fn misparsed_object<'t>(
    node: Node<'t>,
    source: &[u8],
) -> Option<(String, Node<'t>)> {
    if node.kind() != "infix_expression" || node.parent()?.kind() != "source_file" {
        return None;
    }
    let mut c = node.walk();
    let kids: Vec<Node> = node.named_children(&mut c).collect();
    let [kw, name, body] = kids.as_slice() else {
        return None;
    };
    (kw.kind() == "object_literal"
        && kw.named_child_count() == 0
        && kw.utf8_text(source).ok()?.trim() == "object"
        && name.kind() == "simple_identifier"
        && body.kind() == "lambda_literal")
        .then(|| (name.utf8_text(source).unwrap_or("").to_string(), *body))
        .filter(|(n, _)| !n.is_empty())
}

/// Whether `node` is written inside a class's declaration.
fn inside_a_class(node: Node) -> bool {
    std::iter::successors(node.parent(), |n| n.parent())
        .any(|n| n.kind() == "class_declaration")
}

/// A call's argument count: its value arguments (named ones too) plus a
/// trailing lambda (`g(1) { … }` is two). `None` with a spread (`*xs`),
/// whose count the source does not show.
fn call_arity(call: Node) -> Option<u32> {
    let suffix = call
        .named_children(&mut call.walk())
        .find(|c| c.kind() == "call_suffix")?;
    arguments_arity(suffix)
}

/// [`call_arity`] of the node holding the arguments.
fn arguments_arity(args: Node) -> Option<u32> {
    let mut n = 0u32;
    for part in args.named_children(&mut args.walk()) {
        match part.kind() {
            "value_arguments" => {
                for a in part.named_children(&mut part.walk()) {
                    if a.kind() != "value_argument" {
                        continue;
                    }
                    if a.named_children(&mut a.walk())
                        .any(|x| x.kind() == "spread_expression")
                    {
                        return None;
                    }
                    n += 1;
                }
            }
            "annotated_lambda" => n += 1,
            _ => {}
        }
    }
    Some(n)
}

/// The call's arguments by name ([`RefRecord::arg_labels`]): `_` for a
/// positional one, `{` for a trailing lambda; empty when it has neither a
/// name nor a trailing lambda, or a spread.
fn call_labels(call: Node, source: &[u8]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for suffix in call.named_children(&mut call.walk()) {
        if suffix.kind() != "call_suffix" {
            continue;
        }
        for part in suffix.named_children(&mut suffix.walk()) {
            if part.kind() == "annotated_lambda" {
                out.push("{".to_string());
            }
            for a in part.named_children(&mut part.walk()).filter(|a| {
                part.kind() == "value_arguments" && a.kind() == "value_argument"
            }) {
                let named = a.children(&mut a.walk()).any(|c| c.kind() == "=");
                let label = a
                    .named_child(0)
                    .filter(|_| named)
                    .and_then(|n| n.utf8_text(source).ok())
                    .unwrap_or("_");
                out.push(label.to_string());
            }
        }
    }
    if out.iter().all(|l| l == "_") {
        out.clear();
    }
    out
}

/// The modifiers a member declaration may open with.
pub(super) const DECLARATION_MODIFIERS: &[&[u8]] = &[
    b"public",
    b"private",
    b"protected",
    b"internal",
    b"override",
    b"open",
    b"final",
    b"abstract",
    b"sealed",
    b"data",
    b"inner",
    b"inline",
    b"suspend",
    b"const",
    b"lateinit",
    b"companion",
    b"enum",
    b"annotation",
    b"operator",
    b"infix",
    b"tailrec",
    b"external",
    b"expect",
    b"actual",
    b"value",
];

/// The keywords a declaration is introduced by, after its modifiers.
const DECLARATION_KEYWORDS: &[&[u8]] = &[
    b"fun",
    b"val",
    b"var",
    b"class",
    b"interface",
    b"object",
    b"init",
    b"constructor",
    b"typealias",
];

/// `source` with the first blank after a `}` written `;` wherever a
/// declaration (its modifiers, then one of [`DECLARATION_KEYWORDS`])
/// follows on the same line; `None` when there is none. Same length, so
/// every offset holds. A `}` in a string or comment only changes text the
/// grammar reads as a string or comment; `} else`, `} catch` and an
/// accessor's `} private set` name no declaration and are left alone.
/// [`one_line_separators`] adds the places no `}` shows, and
/// [`super::kotlin_headers::blanks`] the parts of a top-level declaration's
/// header (and [`type_annotations`](super::kotlin_headers::type_annotations))
/// the grammar must not see, written blank.
fn separate_same_line_declarations(source: &[u8]) -> Option<Vec<u8>> {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut out: Option<Vec<u8>> = None;
    let mut i = 0;
    while let Some(off) = source[i..].iter().position(|&b| b == b'}') {
        let close = i + off;
        i = close + 1;
        let mut j = i;
        while j < source.len() && matches!(source[j], b' ' | b'\t') {
            j += 1;
        }
        if j == i {
            continue;
        }
        // Modifiers, then the keyword.
        let mut k = j;
        let declares = loop {
            let start = k;
            while k < source.len() && is_ident(source[k]) {
                k += 1;
            }
            let word = &source[start..k];
            if word.is_empty() {
                break false;
            }
            if DECLARATION_KEYWORDS.contains(&word) {
                break true;
            }
            if !DECLARATION_MODIFIERS.contains(&word) {
                break false;
            }
            while k < source.len() && matches!(source[k], b' ' | b'\t') {
                k += 1;
            }
        };
        if declares {
            out.get_or_insert_with(|| source.to_vec())[i] = b';';
        }
    }
    for at in one_line_separators(source) {
        out.get_or_insert_with(|| source.to_vec())[at] = b';';
    }
    let mut gaps = super::kotlin_headers::blanks(source);
    gaps.extend(super::kotlin_headers::type_annotations(source));
    for gap in gaps {
        for b in &mut out.get_or_insert_with(|| source.to_vec())[gap] {
            if !matches!(b, b'\n' | b'\r') {
                *b = b' ';
            }
        }
    }
    out
}

/// Where a one-line body needs a separator the grammar does not infer,
/// as the offsets of the blanks to write it over:
///
/// * after an expression body or initializer, before the next declaration
///   (`fun f() = 1 fun g() = 2`). Only a hard keyword starts one there: a
///   modifier after an expression is an infix call to Kotlin too;
/// * after the last member of a type's body opened on the line, before its
///   `}` (`class A { companion object B { fun f() {} } }`).
///
/// Read a line at a time, strings and comments passed over.
fn one_line_separators(source: &[u8]) -> Vec<usize> {
    #[derive(Clone, Copy, PartialEq)]
    enum At {
        Start,
        Declared,
        Value,
    }
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let blank = |b: u8| matches!(b, b' ' | b'\t');
    let mut out = Vec::new();
    let mut base = 0;
    for line in source.split(|&b| b == b'\n') {
        let start = base;
        base += line.len() + 1;
        // Each needs an `=` or a `}`, and a keyword besides.
        if !line.iter().any(|b| matches!(b, b'=' | b'}')) {
            continue;
        }
        // What the current bracket holds so far; whether a type's header
        // is open in it; and the brackets around it, with whether each
        // `{` opened a type's body.
        let mut at = At::Start;
        let mut header = false;
        let mut stack: Vec<(At, bool)> = Vec::new();
        // The last word read, for a keyword an expression continues with.
        let mut word: &[u8] = b"";
        let mut prev = 0u8;
        let mut i = 0;
        while i < line.len() {
            let b = line[i];
            match b {
                b'/' if line.get(i + 1) == Some(&b'/') => break,
                b'/' if line.get(i + 1) == Some(&b'*') => {
                    let Some(end) = line[i + 2..].windows(2).position(|w| w == b"*/")
                    else {
                        break;
                    };
                    i += end + 4;
                    continue;
                }
                b'"' | b'\'' | b'`' => {
                    i += 1;
                    while i < line.len() && line[i] != b {
                        i += if line[i] == b'\\' { 2 } else { 1 };
                    }
                    i += 1;
                    prev = b;
                    word = b"";
                    continue;
                }
                _ => {}
            }
            if is_ident(b) {
                let from = i;
                while i < line.len() && is_ident(line[i]) {
                    i += 1;
                }
                let w = &line[from..i];
                let names_next = line.get(i).is_some_and(|&b| blank(b))
                    && line[i..]
                        .iter()
                        .find(|&&b| !blank(b))
                        .is_some_and(|&b| is_ident(b) || matches!(b, b'<' | b'`'));
                let declares = names_next
                    && matches!(w, b"fun" | b"val" | b"var" | b"class" | b"interface");
                if declares {
                    let ends_a_value = matches!(prev, b')' | b']' | b'"' | b'\'' | b'}')
                        || is_ident(prev) && !CONTINUING_WORDS.contains(&word);
                    if at == At::Value
                        && ends_a_value
                        && from > 0
                        && blank(line[from - 1])
                    {
                        let gap = line[..from]
                            .iter()
                            .rposition(|&b| !blank(b))
                            .map_or(0, |p| p + 1);
                        out.push(start + gap);
                    }
                    at = At::Declared;
                }
                header |= matches!(w, b"class" | b"interface" | b"object");
                word = w;
                prev = b'a';
                continue;
            }
            match b {
                b'(' | b'[' | b'{' => {
                    stack.push((at, b == b'{' && header));
                    at = At::Start;
                    header &= b != b'{';
                }
                b')' | b']' | b'}' => {
                    let member = at != At::Start || prev == b'}';
                    let opened = stack.pop();
                    if b == b'}'
                        && member
                        && opened.is_some_and(|(_, body)| body)
                        && i > 0
                        && blank(line[i - 1])
                    {
                        let gap = line[..i].iter().rposition(|&b| !blank(b));
                        out.push(start + gap.map_or(0, |p| p + 1));
                    }
                    at = opened.map_or(At::Start, |(a, _)| a);
                }
                b',' | b';' => at = At::Start,
                b'=' if at == At::Declared
                    && !matches!(prev, b'=' | b'!' | b'<' | b'>')
                    && line.get(i + 1) != Some(&b'=') =>
                {
                    at = At::Value;
                }
                _ => {}
            }
            if !blank(b) {
                prev = b;
                word = b"";
            }
            i += 1;
        }
    }
    out
}

/// Words an expression goes on after, so a declaration keyword behind one
/// is part of it (`else fun named() {}`).
const CONTINUING_WORDS: &[&[u8]] = &[
    b"else", b"return", b"throw", b"in", b"is", b"as", b"by", b"do", b"try", b"finally",
    b"suspend",
];

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    // WS20 gap 5: the `override` marker is recorded so dead-code can
    // cap an override of an out-of-tree base at medium.
    #[test]
    fn override_modifier_is_recorded() {
        let f = extract(
            "class A : com.ext.Base() {\n    override fun hook() {}\n    fun plain() {}\n}\n",
        );
        let marked = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .attributes
                .iter()
                .any(|a| a == "override")
        };
        assert!(marked("hook"));
        assert!(!marked("plain"));
    }

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_kotlin_sg::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        KotlinPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.kt"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn typealias_is_recorded_with_its_target() {
        let f = extract(
            "package a\ntypealias Base = androidx.paging.PagingSource<Int, String>\n\
             typealias Cb = (Int) -> Unit\nclass C : Base()\n",
        );
        let got: Vec<(&str, &str)> = f
            .type_aliases
            .iter()
            .map(|a| (a.name.as_str(), a.replacement.as_str()))
            .collect();
        assert!(
            got.contains(&("Base", "androidx.paging.PagingSource<Int, String>")),
            "{got:?}"
        );
        assert!(got.iter().any(|(n, _)| *n == "Cb"), "{got:?}");
    }

    #[test]
    fn object_expression_members_carry_its_own_bases() {
        let f = extract(
            "class Holder : Other() {\n  val s = object : Source<Int>() {\n\
             \x20   override fun load() {}\n  }\n  fun keep() {}\n}\n",
        );
        let bases = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .base_types
                .clone()
        };
        assert_eq!(bases("load"), vec!["Source<Int>".to_string()]);
        assert_eq!(bases("keep"), vec!["Other".to_string()]);
    }

    #[test]
    fn a_one_line_top_level_object_keeps_its_scope() {
        // The grammar reads `object X { fun f() = 1 }` at top level as an
        // infix expression; its members are still `X`'s.
        let f = extract(
            "package a\nobject X { fun f() = 1 }\nclass C {\n  object Inner { fun i() = 1 }\n}\n",
        );
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"a.X.f"), "{qns:?}");
        assert!(qns.contains(&"a.C.Inner.i"), "{qns:?}");
        assert!(f.classes.iter().any(|c| c.class_qn == "a.X"));
    }

    #[test]
    fn a_nullable_property_is_typed_as_its_type() {
        let f = extract(
            "class K {\n  private var h: Foo? = null\n  private var g: Foo = Foo()\n  private var n: List<Foo>? = null\n  private var s: String? = null\n}\n",
        );
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.clone())
        };
        assert_eq!(ty("h").as_deref(), Some("Foo"));
        assert_eq!(ty("g").as_deref(), Some("Foo"));
        // Near miss: a nullable container is the container, not `Foo`.
        assert_eq!(ty("n").as_deref(), Some("List"));
        assert_eq!(ty("s").as_deref(), Some("String"));
        let f = extract(
            "class K {\n  var r: Hpack.Reader? = null\n  var b: okio.Buffer? = null\n}\n",
        );
        let ty = |v: &str| {
            f.local_types
                .iter()
                .find(|l| l.var_name == v)
                .map(|l| l.type_name.clone())
        };
        // A nested or package-qualified type keeps its path.
        assert_eq!(ty("r").as_deref(), Some("Hpack.Reader"));
        assert_eq!(ty("b").as_deref(), Some("okio.Buffer"));
    }

    #[test]
    fn class_methods_with_package() {
        let src = "package com.example\nclass Service {\n  fun run() {}\n  fun process(s: String): Int = s.length\n}\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(
            qns.iter().any(|q| q.ends_with("Service.run")),
            "got: {qns:?}"
        );
        assert!(
            qns.iter().any(|q| q.ends_with("Service.process")),
            "got: {qns:?}"
        );
    }

    #[test]
    fn top_level_function() {
        let src = "fun topLevel() {}\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(
            |d| d.simple_name == "topLevel" && d.variant == DefVariant::FreeFunction
        ));
    }

    #[test]
    fn extension_function() {
        let src = "fun String.greet() { println(this) }\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "greet"));
    }

    #[test]
    fn imports_captured() {
        let src =
            "import com.example.Helper\nimport com.example.format as fmt\nfun f() {}\n";
        let f = extract(src);
        assert!(f.imports.iter().any(|i| i.path.contains("Helper")));
        assert!(f.imports.iter().any(|i| i.alias == "fmt"));
    }

    #[test]
    fn call_expressions() {
        let src = "fun f() { helper(); obj.run() }\n";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "helper"),
            "refs: {:?}",
            f.references
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "run" && r.receiver_hint == "obj"),
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn package_is_recorded() {
        let f = extract("package com.acme.util\n\nfun helper() {}\n");
        assert_eq!(f.packages, vec!["com.acme.util"]);
    }

    /// `(name, receiver_hint, dot_call)` of every call named `name`, in
    /// source order.
    fn calls<'f>(f: &'f FileFacts, name: &str) -> Vec<(&'f str, bool)> {
        f.references
            .iter()
            .filter(|r| r.name == name)
            .map(|r| (r.receiver_hint.as_str(), r.dot_call))
            .collect()
    }

    #[test]
    fn a_chained_receiver_is_kept_not_dropped() {
        // FINDINGS A3: only a plain-identifier receiver was kept; every
        // other one came out empty and the call read as a bare one, so
        // `other.stream.close()` bound to the enclosing class's `close`.
        let f = extract(
            "class Conn(val stream: S) {\n\
             \x20 fun close() {}\n\
             \x20 fun shutdown(other: Conn) {\n\
             \x20   other.stream.close()\n\
             \x20   this.stream.close()\n\
             \x20   a.b.c.close()\n\
             \x20   x.a().close()\n\
             \x20   x!!.close()\n\
             \x20   x!!.y!!.close()\n\
             \x20   x?.y?.close()\n\
             \x20   list.map { it }.filter { it }.close()\n\
             \x20   \"s\".close()\n\
             \x20   val z = (y).close()\n\
             \x20 }\n}\n",
        );
        let got: Vec<&str> = calls(&f, "close").iter().map(|(r, _)| *r).collect();
        assert_eq!(
            got,
            vec![
                "other.stream",
                "this.stream",
                "a.b.c",
                "x.a()",
                "x",
                "x.y",
                "x.y",
                "list.map().filter()",
                "\"\"",
                "y",
            ],
            "refs: {:?}",
            f.references
        );
    }

    #[test]
    fn a_receiver_chain_is_rebuilt_without_its_line_breaks() {
        let f = extract("fun f() {\n  obj\n    .one()\n    // note\n    .two()\n}\n");
        assert_eq!(calls(&f, "two"), vec![("obj.one()", false)]);
        assert_eq!(calls(&f, "one"), vec![("obj", false)]);
    }

    #[test]
    fn this_and_super_receivers_are_kept() {
        let f = extract(
            "class A : B() {\n  override fun m() { super.m(); this.n(); super<B>.m() }\n  fun n() {}\n}\n",
        );
        assert_eq!(calls(&f, "m"), vec![("super", false), ("super", false)]);
        assert_eq!(calls(&f, "n"), vec![("this", false)]);
    }

    #[test]
    fn a_this_labelled_with_an_enclosing_class_is_that_class() {
        let f = extract(
            "class Outer {\n  fun close() {}\n  inner class In {\n    fun f() {\n      \
             this@Outer.close()\n      this@In.close()\n      run { this@run.close() }\n    }\n  }\n}\n",
        );
        assert_eq!(
            calls(&f, "close"),
            vec![("Outer", false), ("In", false), ("this@run", false)]
        );
    }

    #[test]
    fn a_constructed_receiver_is_its_type() {
        // Kotlin constructs without `new`: `Foo(x).m()` calls `m` on a
        // `Foo`, the rule `val x = Foo(…)` is typed by. An import from a
        // dependency (`File`) then reaches the external-module refusal,
        // and a workspace type its owner lookup.
        let f = extract(
            "fun f() {\n  File(p).readText()\n  java.io.File(p).delete()\n  \
             Thread { }.start()\n  Foo<Int>(1).m()\n  make(1).m()\n  \
             Registry.lookup(k).m()\n}\n",
        );
        assert_eq!(calls(&f, "readText"), vec![("File", false)]);
        assert_eq!(calls(&f, "delete"), vec![("java.io.File", false)]);
        assert_eq!(calls(&f, "start"), vec![("Thread", false)]);
        // A function's result, or a method's, is not a type.
        assert_eq!(
            calls(&f, "m"),
            vec![
                ("Foo", false),
                ("make()", false),
                ("Registry.lookup()", false)
            ]
        );
    }

    #[test]
    fn a_package_qualified_call_keeps_its_package() {
        // `kotlinx.coroutines.runBlocking { }` named only `runBlocking`
        // with no receiver, so it bound to a workspace `runBlocking`.
        let f = extract(
            "fun f() {\n  kotlinx.coroutines.runBlocking { }\n  runBlocking { }\n}\n",
        );
        assert_eq!(
            calls(&f, "runBlocking"),
            vec![("kotlinx.coroutines", false), ("", false)]
        );
    }

    #[test]
    fn plain_receivers_and_bare_calls_are_unchanged() {
        // Near miss: the shapes the plugin always handled.
        let f =
            extract("fun f() {\n  helper()\n  obj.run()\n  Obj.run()\n  x?.run()\n}\n");
        assert_eq!(calls(&f, "helper"), vec![("", false)]);
        assert_eq!(
            calls(&f, "run"),
            vec![("obj", false), ("Obj", false), ("x", false)]
        );
    }

    #[test]
    fn a_superclass_written_as_a_constructor_call_is_a_base() {
        // `: Base()` and `I by x` were dropped by the text-based reader,
        // so a class's superclass was never recorded.
        let f = extract(
            "class A : Base(1), I, J by x, pkg.Gen<T>() {\n  fun m() {}\n}\n\
             object O : Handler<String, Int> {\n  fun h() {}\n}\n\
             class P {\n  fun p() {}\n}\n",
        );
        let bases = |name: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == name)
                .map(|d| d.base_types.clone())
                .unwrap_or_default()
        };
        assert_eq!(bases("m"), vec!["Base", "I", "J", "pkg.Gen<T>"]);
        let class_bases = |qn: &str| {
            f.classes
                .iter()
                .find(|c| c.class_qn == qn)
                .map(|c| c.base_types.clone())
        };
        assert_eq!(
            class_bases("A"),
            Some(vec![
                "Base".into(),
                "I".into(),
                "J".into(),
                "pkg.Gen<T>".into()
            ])
        );
        assert_eq!(class_bases("O"), Some(vec!["Handler<String, Int>".into()]));
        assert_eq!(class_bases("P"), Some(vec![]));
        assert_eq!(bases("h"), vec!["Handler<String, Int>"]);
        // Near miss: a class with no supertypes has none.
        assert!(bases("p").is_empty());
    }

    fn vis_of(f: &FileFacts, name: &str) -> cgg_core::Vis {
        f.definitions
            .iter()
            .find(|d| d.simple_name == name)
            .unwrap_or_else(|| panic!("{name} not extracted"))
            .vis
    }

    #[test]
    fn an_annotation_argument_does_not_hide_the_visibility_modifier() {
        // The signature used to be cut at the first `(` — here the
        // annotation's — so `private` was lost and the default applied.
        let f = extract(
            "class A {\n\
             \x20 @Suppress(\"x\") private fun p() {}\n\
             \x20 @Deprecated(\"y\") protected fun q() {}\n\
             \x20 @JvmName(\"z\") internal fun r() {}\n\
             \x20 private\n  fun s() {}\n\
             }\n",
        );
        assert_eq!(vis_of(&f, "p"), cgg_core::Vis::Private);
        assert_eq!(vis_of(&f, "q"), cgg_core::Vis::Protected);
        assert_eq!(vis_of(&f, "r"), cgg_core::Vis::Internal);
        assert_eq!(vis_of(&f, "s"), cgg_core::Vis::Private);
    }

    #[test]
    fn visibility_defaults_to_public_and_ignores_parameter_names() {
        // Near miss: Kotlin's default is public, and a parameter named
        // like a modifier is not one.
        let f = extract(
            "class A {\n  fun d(privateKey: String) {}\n  @Suppress(\"x\") fun e() {}\n  public fun g() {}\n}\n",
        );
        assert_eq!(vis_of(&f, "d"), cgg_core::Vis::Public);
        assert_eq!(vis_of(&f, "e"), cgg_core::Vis::Public);
        assert_eq!(vis_of(&f, "g"), cgg_core::Vis::Public);
    }

    /// WS14b: a bare call in a `x.run { … }` / `x.apply { … }` /
    /// `with(x) { … }` lambda carries `x` as its implicit receiver; one in
    /// the argument list, in a plain lambda, or in an object expression
    /// nested in the lambda does not.
    #[test]
    fn scope_function_lambdas_give_bare_calls_their_receiver() {
        let f = extract(
            "fun f(c: Codec) {\n  c.run { decode() }\n  with(c) { encode(1) }\n  \
             c.apply { open(); object : I { override fun m() { inner() } } }\n  \
             with(make()) { other() }\n  list.forEach { plain() }\n}\n",
        );
        let got: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .filter(|r| {
                matches!(
                    r.name.as_str(),
                    "decode" | "encode" | "open" | "inner" | "make" | "other" | "plain"
                )
            })
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.implicit_receiver,
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("decode", "c", true),
                ("encode", "c", true),
                ("open", "c", true),
                ("inner", "", false),
                ("make", "", false),
                ("other", "", false),
                ("plain", "", false),
            ],
            "{got:?}"
        );
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: a bodiless interface or `abstract` member is a
    // declaration; a member with a body, and an `external` one, is not.
    #[test]
    fn bodiless_interface_and_abstract_members_are_tagged_abstract() {
        let f = extract(
            "interface I {\n  fun a(): Int\n  fun b(): Int { return 1 }\n}\n\
             abstract class K {\n  abstract fun c()\n  external fun d()\n  fun e() = 2\n}\n",
        );
        assert_eq!(abstract_tags(&f, "I.a"), vec![true]);
        assert_eq!(abstract_tags(&f, "I.b"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.c"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.d"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.e"), vec![false]);
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_kotlin_sg::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        KotlinPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.kt"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_refs(f: &FileFacts) -> Vec<(String, String)> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect()
    }

    /// WS26 (gap 25): a callable reference names a function without
    /// calling it — `::f`, `Type::m`, `obj::m`, `this::m` — wherever it is
    /// written, and is recorded only when the run asks for reference
    /// sites. A class literal is not one.
    #[test]
    fn callable_references_are_reference_sites() {
        let src = "class C {\n\
                     fun go(obj: Svc) {\n\
                       xs.map(::top)\n\
                       xs.forEach(Type::member)\n\
                       xs.forEach(obj::onItem)\n\
                       xs.forEach(this::handle)\n\
                       val g = ::stored\n\
                       val m = mapOf(\"k\" to ::inPair)\n\
                       val k = Foo::class\n\
                       val j = this::class.java\n\
                       xs.forEach(other.inner::deep)\n\
                     }\n\
                     fun make() = ::returned\n\
                   }\n";
        let got = value_refs(&extract_with_refs(src, true));
        let want = [
            ("", "top"),
            ("Type", "member"),
            ("obj", "onItem"),
            ("this", "handle"),
            ("", "stored"),
            ("", "inPair"),
            ("other.inner", "deep"),
            ("", "returned"),
        ];
        for (recv, name) in want {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}::{name} in {got:?}"
            );
        }
        assert_eq!(got.len(), want.len(), "{got:?}");
        // An ordinary run records none of them, and `a.b` is not one.
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
        let plain = value_refs(&extract_with_refs(
            "fun f() { use(a.b); run(onTick) }\n",
            true,
        ));
        assert!(plain.is_empty(), "{plain:?}");
    }
}
