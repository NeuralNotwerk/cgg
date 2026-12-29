//! Dart plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct DartPlugin;

impl LanguagePlugin for DartPlugin {
    fn id(&self) -> &'static str {
        "dart"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".dart"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_dart::LANGUAGE.into()
    }

    /// Primary constructors (`class const X(final int a)`) in the syntax
    /// the grammar knows.
    fn parse_source(&self, _path: &Path, source: &[u8]) -> Option<Vec<u8>> {
        super::dart_headers::rewrite(source)
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "dart");
        let mut w = DartWalker {
            reference_sites: ctx.reference_sites,
            dead_code: ctx.deadcode_signals,
            entered: Default::default(),
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            extension_on: None,
            types: Vec::new(),
            flow: Default::default(),
            returns: Vec::new(),
        };
        w.walk(tree.root_node());
        w.facts.promotions = w.flow.finish();
        let entered = std::mem::take(&mut w.entered);
        facts.elements = crate::element_values::collect(true, tree, source).map(Box::new);
        if ctx.deadcode_signals {
            facts.property_uses = super::dart_properties::collect(tree, source);
            super::dart_properties::constructors(&mut facts, entered);
        }
        // The package this file belongs to (`pubspec.yaml` `name:`), and
        // the directory it is rooted at: `package:<name>/x.dart` is
        // `<root>/lib/x.dart`.
        if let Some((name, root)) = super::manifest::dart_package(path, ctx.tree_files())
        {
            facts.packages.push(name);
            facts.imports.push(ImportRecord {
                scope: None,
                kind: "package-root".into(),
                path: root.to_string_lossy().into_owned(),
                alias: String::new(),
                site_line: 0,
                site_byte: 0,
            });
        }
        facts
    }
}

/// The longest parameter list of a primary constructor read for its default
/// values.
const MAX_PRIMARY: usize = 32 * 1024;

struct DartWalker<'a> {
    /// Record tear-offs as value references; see
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    /// The run looks for dead code.
    dead_code: bool,
    /// The constructors [`Self::enters`] was told of.
    entered: std::collections::BTreeSet<String>,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Supertypes of the enclosing class, innermost last.
    bases: Vec<Vec<String>>,
    /// The type the `extension` around the node is on.
    extension_on: Option<String>,
    /// The type declarations around the node, innermost last.
    types: Vec<TypeAround>,
    flow: super::dart_flow::Flow,
    /// What each function around the node gives back, innermost last; empty
    /// where nothing says it.
    returns: Vec<String>,
}

/// What the constructors of a type are read by.
#[derive(Default)]
struct TypeAround {
    /// The superclass as `extends` writes it, without type arguments.
    superclass: Option<String>,
    is_enum: bool,
    /// The name of its primary constructor, the type's own where that is
    /// unnamed.
    primary: Option<String>,
}

impl<'a> DartWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.scope.join("::"))
        }
    }

    /// The name of the type `node` declares ([`FileFacts::declared_types`]).
    fn record_declared_type(&mut self, node: Node) {
        let mut c = node.walk();
        let name = declared_name(node).or_else(|| {
            // A `typedef` names it in no field.
            node.named_children(&mut c)
                .find(|n| n.kind() == "type_identifier")
        });
        if let Some(name) = name.map(|n| self.text(n).trim().to_string())
            && !name.is_empty()
        {
            self.facts.declared_types.push(name);
        }
    }

    fn walk(&mut self, node: Node) {
        let again = self.flow.enter(node, self.source, self.facts);
        let returns = self.enter_function(node);
        self.walk_node(node);
        if returns {
            self.returns.pop();
        }
        if again {
            self.flow.leave();
        }
    }

    fn walk_node(&mut self, node: Node) {
        crate::closure_types::record("dart", node, self.source, self.facts);
        if self.reference_sites {
            self.capture_value_positions(node);
        }
        if matches!(
            node.kind(),
            "class_declaration"
                | "mixin_declaration"
                | "enum_declaration"
                | "extension_type_declaration"
                | "type_alias"
        ) {
            self.record_declared_type(node);
        }
        if node.kind() == "extension_declaration" {
            let name = node.child_by_field_name("name");
            let name = name.map_or("", |n| self.text(n)).to_string();
            let src = self.source;
            crate::member_values::record("dart", node, src, name, &[], self.facts);
        }
        match node.kind() {
            "annotation" => self.record_annotation(node),
            // `{Api: Api.new}`
            "constructor_tearoff" => {
                let mut c = node.walk();
                let class = node
                    .named_children(&mut c)
                    .filter(|k| k.kind() == "type_identifier")
                    .last()
                    .map(|k| self.text(k).to_string());
                if let Some(class) = class {
                    self.enters(&class, &class);
                }
            }
            // A mixin, an enum and an extension type own their members as a
            // class does.
            "class_declaration"
            | "mixin_declaration"
            | "enum_declaration"
            | "extension_type_declaration" => {
                self.walk_type(node);
                return;
            }
            // `double area();` in a class body: an abstract member (a
            // `declaration` holding a bare signature, no body). Recorded
            // so a call typed to the class binds to the declaration its
            // implementations are dispatched from; tagged `abstract` so
            // duck-typed fan-out prefers an implementation.
            "declaration"
                if !self.scope.is_empty()
                    && node.parent().is_some_and(|p| p.kind() == "class_member") =>
            {
                if let Some(sig) = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "function_signature")
                    && let Some(name) = sig
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_string())
                    && !name.is_empty()
                {
                    self.record_def(&name, node, DefVariant::TraitMethod);
                    if let Some(d) = self.facts.definitions.last_mut() {
                        d.attributes.push("abstract".to_string());
                    }
                    return;
                }
                // `Sub(this.a);`, `const Sub.c() : x = 1;`: a constructor
                // whose whole work is its initializers. Without it a call
                // of it read as one of a base's member of the name.
                if let Some(name) = self.bodiless_constructor_name(node) {
                    self.record_def(&name, node, DefVariant::InherentMethod);
                }
                self.walk_children(node);
                return;
            }
            "local_variable_declaration" => {
                let mut c = node.walk();
                for d in node.named_children(&mut c) {
                    if d.kind() == "initialized_variable_definition" {
                        self.record_local_types(d, node);
                    }
                }
                self.walk_children(node);
                return;
            }
            // `final store = Db();` at the top of the file.
            "top_level_variable_declaration" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node.named_children(&mut c).collect();
                let ty = kids.iter().copied().find(|k| k.kind() == "type");
                for list in &kids {
                    let mut lc = list.walk();
                    for item in list.named_children(&mut lc) {
                        if item.child_by_field_name("name").is_some() {
                            self.record_top_level_type(item, ty);
                            self.shorthand_value(item, ty);
                        }
                    }
                }
                self.walk_children(node);
                return;
            }
            // `Db get store => …` at the top of the file is read like one,
            // and what its body calls is called by it.
            "getter_declaration"
            | "setter_declaration"
            | "external_getter_declaration"
            | "external_setter_declaration"
            | "external_function_declaration" => {
                if let Some(sig) = node.child_by_field_name("signature") {
                    if sig.kind() == "getter_signature" {
                        let ty = sig.child_by_field_name("return_type");
                        self.record_top_level_type(sig, ty);
                    }
                    let name = sig.child_by_field_name("name");
                    let name = name.map_or("", |n| self.text(n)).to_string();
                    if !name.is_empty() {
                        self.record_def(&name, node, DefVariant::FreeFunction);
                    }
                }
                self.walk_children(node);
                return;
            }
            // `for (final Db d in dbs)`.
            "for_statement" if node.child_by_field_name("name").is_some() => {
                let mut c = node.walk();
                let ty = node.named_children(&mut c).find(|k| k.kind() == "type");
                if ty.is_some() {
                    self.record_local_type(node, ty, node);
                }
                self.walk_children(node);
                return;
            }
            "function_declaration" | "local_function_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .or_else(|| {
                        let mut c = node.walk();
                        node.child_by_field_name("signature")
                            // A local function's signature is in no field.
                            .or_else(|| {
                                node.named_children(&mut c)
                                    .find(|n| n.kind() == "function_signature")
                            })
                            .and_then(|sig| sig.child_by_field_name("name"))
                    })
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                // In a function, or in a closure of a constructor's
                // initializers or a variable's value.
                let nested = super::nested_in_function(
                    node,
                    &[
                        "function_declaration",
                        "local_function_declaration",
                        "class_member",
                        "top_level_variable_declaration",
                    ],
                    &["class_body", "enum_body", "extension_body"],
                );
                // A local function whose block is not known has no node.
                let local = node.kind() == "local_function_declaration";
                if !name.is_empty() && (nested.is_some() || !local) {
                    self.record_def(&name, node, DefVariant::FreeFunction);
                    if let Some(block) = nested
                        && let Some(d) = self.facts.definitions.last_mut()
                    {
                        super::mark_nested(d, block);
                    }
                }
                self.walk_children(node);
                return;
            }
            "method_declaration" => {
                // method_declaration -> signature: method_signature ->
                // function/getter/setter/operator/constructor signature,
                // then `body`. The callable spans the whole declaration,
                // so the calls in its body have it as their source.
                let name = node
                    .child_by_field_name("signature")
                    .and_then(|sig| self.member_signature_name(sig))
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.record_def(&name, node, DefVariant::InherentMethod);
                    if let Some(on) = &self.extension_on {
                        self.facts
                            .extension_targets
                            .push((node.start_byte() as u32, on.clone()));
                    }
                }
                self.walk_children(node);
                return;
            }
            "function_signature" | "method_signature" => {
                // Only record if not inside a declaration (avoid
                // double-counting): neither directly, nor as the inner
                // signature of a `method_declaration`'s `method_signature`.
                let in_declaration = |p: Node| p.kind().ends_with("declaration");
                let inside = |p: Node| {
                    in_declaration(p)
                        || (p.kind() == "method_signature"
                            && p.parent().is_some_and(in_declaration))
                };
                if !node.parent().is_some_and(inside) {
                    let name = node
                        .child_by_field_name("name")
                        .or_else(|| {
                            (0..node.child_count())
                                .filter_map(|i| node.child(i as u32))
                                .find(|ch| ch.kind() == "identifier")
                        })
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    if !name.is_empty() {
                        let variant = if node.kind() == "method_signature" {
                            DefVariant::InherentMethod
                        } else {
                            DefVariant::FreeFunction
                        };
                        self.record_def(&name, node, variant);
                    }
                }
                self.walk_children(node);
                return;
            }
            "extension_declaration" => {
                let around = self.extension_on.take();
                self.extension_on = self.extension_target(node);
                let first_def = self.facts.definitions.len();
                self.walk_children(node);
                if let Some(name) = declared_name(node) {
                    let owner = self.text(name).to_string();
                    self.record_field_initializers(node, &owner, first_def);
                }
                self.extension_on = around;
                return;
            }
            "cascade_call_expression" => {
                self.record_cascade_call(node);
                self.walk_children(node);
                return;
            }
            "import_or_export" => {
                self.record_import(node);
                self.walk_children(node);
                return;
            }
            "part_directive" | "part_of_directive" | "library_name" => {
                self.record_directive(node);
                return;
            }
            "call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            "const_object_expression"
            | "new_expression"
            | "initializer_list_entry"
            | "redirection"
            | "redirecting_factory_constructor_signature" => {
                self.record_construction(node);
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// A class, mixin, enum or extension type and its members.
    fn walk_type(&mut self, node: Node) {
        let name = declared_name(node)
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        let is_enum = node.kind() == "enum_declaration";
        let primary = self.primary_constructor(node);
        // `extends A with M implements I`: superclass, mixins and
        // interfaces, which a call typed to any of them reaches.
        let mut c = node.walk();
        let application = node
            .named_children(&mut c)
            .find(|n| n.kind() == "mixin_application_class");
        let bases = match application {
            // `class A = B with M;`.
            Some(a) => self.applied_bases(a),
            None => {
                let mut bases = super::attrs::base_types(node, self.source);
                if let Some(p) = &primary {
                    bases.extend(p.bases(self.source));
                }
                bases
            }
        };
        let mut bases = mixins_first(bases, &self.mixins_of(node, primary.as_ref()));
        // `mixin M on B`, `extension type E(…) implements B`: the grammar
        // leaves these as bare `type` children, in no clause node.
        let opens = match node.kind() {
            "mixin_declaration" => "on",
            "extension_type_declaration" => "implements",
            _ => "",
        };
        if !opens.is_empty() {
            let mut listed = false;
            let mut c = node.walk();
            for child in node.children(&mut c) {
                match child.kind() {
                    k if k == opens => listed = true,
                    "type" if listed => {
                        let t = self.text(child).trim().to_string();
                        if !t.is_empty() && !bases.contains(&t) {
                            bases.push(t);
                        }
                    }
                    "," => {}
                    _ => listed = false,
                }
            }
        }
        super::record_class_bases(self.facts, node, &name, &bases);
        let (src, owner) = (self.source, name.clone());
        crate::member_values::record("dart", node, src, owner, &bases, self.facts);
        if let Some(p) = &primary
            && let Some(scope) = self.facts.member_scopes.last_mut()
        {
            let at = p.params.start as u32;
            scope
                .values
                .extend(p.fields(src).into_iter().map(|(name, _)| {
                    cgg_core::facts::MemberValue {
                        name,
                        start_byte: at,
                        end_byte: at,
                        ..Default::default()
                    }
                }));
        }
        if name.is_empty() {
            self.bases.push(bases);
            self.walk_children(node);
            self.bases.pop();
            return;
        }
        // `class X._(…)` and `extension type X._(…)` declare the constructor
        // `X._`, `class X(…)` and `extension type X(…)` the unnamed one.
        let header = primary.as_ref().map(|p| {
            let named = match node.child_by_field_name("name") {
                Some(n) if n.kind() == "extension_type_name" => {
                    n.named_child(1).map(|n| self.text(n))
                }
                _ => p.name(self.source),
            };
            let named = named.filter(|n| *n != "new");
            (named.unwrap_or(&name).to_string(), p.params.end)
        });
        // A constructor enters one of the superclass's whether or not it
        // says so, a mixin application lends them, and a value becomes an
        // extension type without its primary constructor (`x as Ext`).
        let superclass = self.superclass_of(node, primary.as_ref());
        let entered = match application {
            Some(a) => self.applied_bases(a).into_iter().next(),
            None => superclass.clone(),
        };
        if let Some(base) = entered {
            let (_, class) = unnamed_constructor(base.split('<').next().unwrap_or(""));
            self.enters(&class, &class);
        }
        if let Some((named, _)) = header.as_ref()
            && node.kind() == "extension_type_declaration"
        {
            self.enters(&name, named);
        }
        self.types.push(TypeAround {
            superclass,
            is_enum,
            primary: header.as_ref().map(|(n, _)| n.clone()),
        });
        self.bases.push(bases);
        self.scope.push(name.clone());
        let first_def = self.facts.definitions.len();
        // An enum's is called by its constants alone, and one with a body
        // (`this {…}`) is recorded where the body stands.
        if let Some((named, end)) = header
            && !is_enum
            && !self.primary_has_body(node)
        {
            self.record_def(&named, node, DefVariant::InherentMethod);
            if let Some(d) = self.facts.definitions.last_mut() {
                // Its parameters, not the class's body.
                d.end_byte = end as u32;
                d.end_line = d.start_line
                    + self.source[node.start_byte()..end]
                        .iter()
                        .filter(|b| **b == b'\n')
                        .count() as u32;
            }
        }
        if let Some(p) = &primary {
            self.record_defaults(node, p);
        }
        self.walk_children(node);
        self.record_field_initializers(node, &name, first_def);
        self.record_fields(node, primary.as_ref(), first_def);
        if is_enum {
            self.record_enum_constants(node, &name);
        } else if node.kind() != "mixin_declaration"
            // `class A = B with M;` lends B's constructors.
            && application.is_none()
            && !self.facts.definitions[first_def..]
                .iter()
                .any(|d| d.simple_name == name)
        {
            self.facts.silent_constructors.push(name);
        }
        self.scope.pop();
        self.bases.pop();
        self.types.pop();
    }

    /// `final db = Db();`, `static final all = load();` in the type `node`:
    /// what a field's value calls belongs to the type's `<instance-init>` or
    /// `<clinit>`, as in Java and Swift, and so does what an enum's constants
    /// hand to its constructor.
    fn record_field_initializers(&mut self, node: Node, owner: &str, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        // Where a member stands that calls but has no node.
        let mut breakers: Vec<u32> = Vec::new();
        let mut found = 0;
        for member in body.named_children(&mut c) {
            if member.kind() == "enum_constant" {
                let mut c = member.walk();
                let args = member
                    .named_children(&mut c)
                    .find(|k| matches!(k.kind(), "arguments" | "argument_part"))
                    .filter(|a| calls_anything(*a));
                if let Some(args) = args {
                    self.record_initializer(args, args, true, owner);
                    found += 1;
                }
                continue;
            }
            let mut c = member.walk();
            let parts: Vec<Node> = member.named_children(&mut c).collect();
            // An extension's members are named without it.
            let method = parts.iter().any(|p| p.kind() == "method_declaration");
            if method && node.kind() == "extension_declaration" {
                breakers.push(member.start_byte() as u32);
            }
            for decl in parts.into_iter().filter(|d| d.kind() == "declaration") {
                let mut c = decl.walk();
                let mut is_static = false;
                let mut list = None;
                for k in decl.children(&mut c) {
                    match k.kind() {
                        "static" => is_static = true,
                        "initialized_identifier_list"
                        | "static_final_declaration_list" => list = Some(k),
                        // An enum's constructor has no node.
                        k if k.ends_with("constructor_signature")
                            && node.kind() == "enum_declaration" =>
                        {
                            breakers.push(decl.start_byte() as u32);
                        }
                        _ => {}
                    }
                }
                let Some(list) = list.filter(|l| calls_anything(*l)) else {
                    continue;
                };
                let mut c = list.walk();
                let values: Vec<Node> = list
                    .named_children(&mut c)
                    .filter(|i| calls_anything(*i))
                    .collect();
                if let [first, .., last] | [first @ last] = values[..] {
                    let first = first.child_by_field_name("value").unwrap_or(first);
                    self.record_initializer(first, last, is_static, owner);
                    found += 1;
                }
            }
        }
        if found > 1 {
            super::merge_class_initializers(
                self.facts,
                first_def,
                [
                    &format!("{owner}::{}", cgg_core::STATIC_INITIALIZER_NAME),
                    &format!("{owner}::{}", cgg_core::INSTANCE_INITIALIZER_NAME),
                ],
                &breakers,
            );
        }
    }

    fn record_initializer(
        &mut self,
        first: Node,
        last: Node,
        is_static: bool,
        owner: &str,
    ) {
        let (name, variant) = if is_static {
            (cgg_core::STATIC_INITIALIZER_NAME, DefVariant::StaticMethod)
        } else {
            (
                cgg_core::INSTANCE_INITIALIZER_NAME,
                DefVariant::InherentMethod,
            )
        };
        let line = first.start_position().row as u32 + 1;
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: format!("{owner}::{name}"),
            variant,
            start_line: line,
            end_line: last.end_position().row as u32 + 1,
            start_byte: first.start_byte() as u32,
            end_byte: last.end_byte() as u32,
            signature_hint: format!("{name} at line {line}"),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// The calls in the default values of a primary constructor, whose
    /// parameters the tree does not hold.
    fn record_defaults(&mut self, class: Node, primary: &super::dart_headers::Primary) {
        let at = primary.params.clone();
        let params = &self.source[at.clone()];
        // Text the grammar cannot read costs the square of its length.
        if !params.contains(&b'=') || params.len() > MAX_PRIMARY {
            return;
        }
        let head = b"class C { C";
        let read = [head, params, b"; }"].concat();
        let mut parser = tree_sitter::Parser::new();
        if parser
            .set_language(&tree_sitter_dart::LANGUAGE.into())
            .is_err()
        {
            return;
        }
        let Some(tree) = parser.parse(&read, None) else {
            return;
        };
        let mut facts = FileFacts::new(self.facts.file, self.facts.path.clone(), "dart");
        let mut w = DartWalker {
            reference_sites: false,
            dead_code: false,
            entered: Default::default(),
            source: &read,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            extension_on: None,
            types: Vec::new(),
            flow: Default::default(),
            returns: Vec::new(),
        };
        w.walk(tree.root_node());
        let shift = |byte: u32| byte + at.start as u32 - head.len() as u32;
        let above = self.source[class.start_byte()..at.start]
            .iter()
            .filter(|b| **b == b'\n');
        let line = (class.start_position().row + above.count()) as u32;
        for mut r in facts.references {
            r.site_byte = shift(r.site_byte);
            r.site_line += line;
            self.facts.references.push(r);
        }
        for (site, len, chain) in facts.receiver_chains {
            self.facts.receiver_chains.push((shift(site), len, chain));
        }
    }

    /// Notes, for a dead-code run, that the constructor `name` of `class`
    /// is entered without a call that says so.
    fn enters(&mut self, class: &str, name: &str) {
        if self.dead_code && !class.is_empty() {
            self.entered.insert(format!("{class}::{name}"));
        }
    }

    /// `@Foo(1)` and `@Foo.named(1)` build a `Foo`.
    fn record_annotation(&mut self, node: Node) {
        let mut c = node.walk();
        let built = node
            .named_children(&mut c)
            .any(|k| k.kind() == "annotation_arguments");
        let Some(name) = node.child_by_field_name("name").filter(|_| built) else {
            return;
        };
        let written = self.text(name).to_string();
        let (head, last) = unnamed_constructor(&written);
        if crate::receiver::dart_type_name(&last) {
            self.enters(&last, &last);
        } else {
            let (_, class) = unnamed_constructor(&head);
            self.enters(&class, &last);
        }
    }

    /// The bases of the mixin application `class A = B with M implements I`.
    fn applied_bases(&self, application: Node) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![application];
        while let Some(n) = stack.pop() {
            if n.kind() == "type" {
                let t = self.text(n).trim().to_string();
                if !t.is_empty() && !out.contains(&t) {
                    out.push(t);
                }
                continue;
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        out
    }

    /// The mixins `node` applies, as written.
    fn mixins_of(
        &self,
        node: Node,
        primary: Option<&super::dart_headers::Primary>,
    ) -> Vec<String> {
        // A class without a body has its clauses blanked.
        if let Some(clauses) = primary.and_then(|p| p.clauses(self.source)) {
            return super::dart_headers::mixins(clauses);
        }
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            for k in n.named_children(&mut c) {
                match k.kind() {
                    "mixins" => return super::dart_headers::mixins(self.text(k)),
                    "superclass" | "mixin_application_class" | "mixin_application" => {
                        stack.push(k)
                    }
                    _ => {}
                }
            }
        }
        Vec::new()
    }

    /// The class `node` extends, as written without type arguments.
    fn superclass_of(
        &self,
        node: Node,
        primary: Option<&super::dart_headers::Primary>,
    ) -> Option<String> {
        let mut c = node.walk();
        let written = match node
            .named_children(&mut c)
            .find(|k| k.kind() == "superclass")
        {
            Some(s) => self.text(s),
            None => primary?.clauses(self.source)?.trim_start(),
        };
        let base = written.strip_prefix("extends")?.trim_start();
        let base: String = base
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
            .collect();
        (!base.is_empty()).then_some(base)
    }

    /// Whether the body of `node` holds its primary constructor's
    /// (`this {…}`, `this : …;`).
    fn primary_has_body(&self, node: Node) -> bool {
        let Some(body) = node.child_by_field_name("body") else {
            return false;
        };
        let mut c = body.walk();
        body.named_children(&mut c).any(|m| {
            let rest = &self.source[m.start_byte()..m.end_byte()];
            rest.strip_prefix(b"this")
                .and_then(|r| r.trim_ascii_start().first())
                .is_some_and(|b| matches!(b, b'{' | b':'))
        })
    }

    /// `red` of `enum Color { red }`, a `Color`.
    fn record_enum_constants(&mut self, node: Node, name: &str) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        for k in body.named_children(&mut c) {
            if k.kind() != "enum_constant" {
                continue;
            }
            let Some(constant) = k.child_by_field_name("name") else {
                continue;
            };
            let field = self.text(constant).to_string();
            self.facts.field_types.push(cgg_core::FieldType {
                owner: name.to_string(),
                field,
                type_name: name.to_string(),
            });
        }
    }

    /// Notes what the function `node` gives back, and reads the `.make()` of
    /// `Foo get a => .make();`. Whether `node` is one.
    fn enter_function(&mut self, node: Node) -> bool {
        match node.kind() {
            "function_declaration"
            | "method_declaration"
            | "local_function_declaration"
            | "getter_declaration" => {}
            "function_expression" => {
                self.returns.push(String::new());
                return true;
            }
            "return_statement" => {
                if let Some(v) = node.named_child(0)
                    && let Some(ty) = self.returns.last().cloned()
                {
                    self.dot_shorthand(v, &ty, 0);
                }
                return false;
            }
            _ => return false,
        }
        // `method_signature` holds the function's or getter's own.
        let mut c = node.walk();
        let sig = node.child_by_field_name("signature").or_else(|| {
            node.named_children(&mut c)
                .find(|n| n.kind() == "function_signature")
        });
        let sig = sig.and_then(|s| {
            if s.kind() == "method_signature" {
                s.named_child(0)
            } else {
                Some(s)
            }
        });
        let ty = sig.and_then(|s| s.child_by_field_name("return_type"));
        let ty = ty.map_or("", |t| self.text(t)).to_string();
        let mut c = node.walk();
        let body = node
            .named_children(&mut c)
            .find(|n| n.kind() == "function_body");
        let arrow = body.and_then(super::dart_flow::last_child);
        if let Some(value) = arrow.filter(|v| v.kind() != "block") {
            self.dot_shorthand(value, &ty, 0);
        }
        self.returns.push(ty);
        true
    }

    /// `.make(1)` as the value of `item`, declared as a `ty`.
    fn shorthand_value(&mut self, item: Node, ty: Option<Node>) {
        if let Some((ty, value)) = ty.zip(item.child_by_field_name("value")) {
            let ty = self.text(ty).to_string();
            self.dot_shorthand(value, &ty, 0);
        }
    }

    /// `.make(1)` where a `ty` is expected is `ty.make(1)`, `.new(1)` its
    /// unnamed constructor. `value` is the expression in that place.
    fn dot_shorthand(&mut self, value: Node, ty: &str, depth: u8) {
        if depth > 24 || ty.is_empty() {
            return;
        }
        let mut n = value;
        let mut called = false;
        // The head of `.mk().next.go()`.
        loop {
            let next = match n.kind() {
                "call_expression" => n.child_by_field_name("function"),
                "instantiation_expression" => n.child_by_field_name("function"),
                "member_expression" | "null_aware_member_expression" => {
                    n.child_by_field_name("object")
                }
                "null_assertion_expression" => n.named_child(0),
                "parenthesized_expression" => {
                    if let Some(k) = n.named_child(0) {
                        self.dot_shorthand(k, ty, depth + 1);
                    }
                    return;
                }
                "conditional_expression" => {
                    for f in ["consequence", "alternative"] {
                        if let Some(k) = n.child_by_field_name(f) {
                            self.dot_shorthand(k, ty, depth + 1);
                        }
                    }
                    return;
                }
                "if_null_expression" => {
                    let mut c = n.walk();
                    let sides: Vec<Node> = n.named_children(&mut c).collect();
                    for k in sides {
                        self.dot_shorthand(k, ty, depth + 1);
                    }
                    return;
                }
                "static_member_shorthand" => break,
                _ => return,
            };
            called = n.kind() == "call_expression"
                || n.kind() == "instantiation_expression" && called;
            let Some(next) = next else { return };
            n = next;
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.named_children(&mut c).collect();
        // `.new` holds no identifier.
        let name = kids.iter().rfind(|k| k.kind() == "identifier");
        let name = name.map_or("new", |k| self.text(*k)).to_string();
        // `const .of(1)` holds its arguments.
        if !called && !kids.iter().any(|k| k.kind() == "arguments") {
            return;
        }
        let ty = ty.trim();
        let ty = ["Future<", "FutureOr<"]
            .iter()
            .find_map(|w| ty.trim_end_matches('?').strip_prefix(w)?.strip_suffix('>'))
            .unwrap_or(ty);
        let Some(ty) = super::field_type("dart", ty, &[]) else {
            return;
        };
        let (receiver, name) = match name.as_str() {
            "new" => unnamed_constructor(&ty),
            _ => (ty, name),
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (n.start_position().row as u32) + 1,
            site_byte: n.start_byte() as u32,
            ..Default::default()
        });
    }

    /// The class `written` names, or `Future<Foo>` for a future of one, which
    /// `await` opens.
    fn value_type(&self, written: &str, params: &[String]) -> Option<String> {
        let t = written.trim().trim_end_matches('?');
        let of = ["Future<", "FutureOr<"]
            .iter()
            .find_map(|w| t.strip_prefix(w)?.strip_suffix('>'));
        if let Some(of) = of
            && !of.contains(['<', '.'])
            && let Some(ty) = super::field_type("dart", of, params)
        {
            return Some(format!("Future<{ty}>"));
        }
        super::field_type("dart", t, params)
    }

    /// `Db x = …, y = …` in a function: the first name sits in the
    /// definition `d` itself, the others in it as `initialized_identifier`s
    /// of the same type.
    fn record_local_types(&mut self, d: Node, statement: Node) {
        let mut c = d.walk();
        let kids: Vec<Node> = d.named_children(&mut c).collect();
        let ty = kids.iter().copied().find(|k| k.kind() == "type");
        if ty.is_some() {
            for k in kids
                .iter()
                .filter(|k| k.kind() == "initialized_identifier")
                .chain([&d])
            {
                self.shorthand_value(*k, ty);
            }
        }
        self.record_local_type(d, ty, statement);
        for k in kids
            .into_iter()
            .filter(|k| k.kind() == "initialized_identifier")
        {
            self.record_local_type(k, ty, statement);
        }
    }

    /// The variable `item` names and its type: the written one, `ty`, or
    /// what its value makes it (`crate::receiver::value_type`).
    fn typed_variable(&self, item: Node, ty: Option<Node>) -> Option<(String, String)> {
        let name = item.child_by_field_name("name")?;
        let type_name = match ty {
            Some(t) => self.value_type(self.text(t), &[]),
            None => crate::receiver::value_type(
                "dart",
                item.child_by_field_name("value")?,
                self.source,
            ),
        }?;
        Some((self.text(name).to_string(), type_name))
    }

    /// The type is empty where nothing says it.
    fn record_top_level_type(&mut self, item: Node, ty: Option<Node>) {
        let Some(name) = item.child_by_field_name("name") else {
            return;
        };
        let (var_name, type_name) = self
            .typed_variable(item, ty)
            .unwrap_or_else(|| (self.text(name).to_string(), String::new()));
        self.facts.module_types.push(cgg_core::ModuleType {
            var_name,
            type_name,
            decl_byte: item.start_byte() as u32,
            start_byte: 0,
            end_byte: self.source.len() as u32,
            mutable: false,
        });
    }

    fn record_local_type(&mut self, item: Node, ty: Option<Node>, statement: Node) {
        let Some((var_name, type_name)) = self.typed_variable(item, ty) else {
            return;
        };
        self.facts.local_types.push(cgg_core::LocalType {
            var_name,
            type_name,
            scope_byte: statement.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// Tear-offs, when the run records reference sites: a function,
    /// method or constructor named without being called — a call's
    /// argument (`onPressed: _handleTap`, `xs.map(parse)`), a variable's,
    /// field's or assignment's value (`final f = obj.method`,
    /// `final g = Foo.new`), a returned value. Recorded the way the call
    /// would be — `f` bare, `m` through `this`, a type or a variable,
    /// `Foo.new` as the construction `Foo(…)` — marked `value_ref`. A
    /// field or getter a class declares is recorded as data
    /// (`FileFacts::data_members`), so a bare read of one is not a
    /// function; locals are dropped through the Dart locals (both in
    /// `value_refs::prune`).
    fn capture_value_positions(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "arguments" => {
                let mut c = node.walk();
                node.named_children(&mut c)
                    .filter_map(|a| match a.kind() {
                        "named_argument" => a.named_child(
                            (a.named_child_count() as u32).saturating_sub(1),
                        ),
                        _ => Some(a),
                    })
                    .collect()
            }
            "initialized_variable_definition" | "initialized_identifier" => {
                node.child_by_field_name("value").into_iter().collect()
            }
            "assignment_expression" => {
                node.child_by_field_name("right").into_iter().collect()
            }
            "return_statement" => node.named_child(0).into_iter().collect(),
            "class_member" => {
                self.record_members(node);
                return;
            }
            _ => return,
        };
        for v in values {
            self.value_ref_in(v);
        }
    }

    /// The fields and getters a class member declares, as data.
    fn record_members(&mut self, member: Node) {
        let mut names: Vec<String> = Vec::new();
        let mut c = member.walk();
        for ch in member.named_children(&mut c) {
            match ch.kind() {
                "declaration" => {
                    let mut dc = ch.walk();
                    for list in ch.named_children(&mut dc).filter(|n| {
                        matches!(
                            n.kind(),
                            "initialized_identifier_list"
                                | "static_final_declaration_list"
                        )
                    }) {
                        let mut lc = list.walk();
                        for item in list.named_children(&mut lc) {
                            let name = item
                                .child_by_field_name("name")
                                .or_else(|| item.named_child(0))
                                .filter(|n| n.kind() == "identifier");
                            if let Some(n) = name {
                                names.push(self.text(n).to_string());
                            }
                        }
                    }
                }
                "method_declaration" => {
                    let sig = ch.child_by_field_name("signature");
                    let getter = sig.and_then(|s| {
                        let mut sc = s.walk();
                        s.named_children(&mut sc)
                            .find(|n| n.kind() == "getter_signature")
                    });
                    if let Some(name) = getter.and_then(|g| g.child_by_field_name("name"))
                    {
                        names.push(self.text(name).to_string());
                    }
                }
                _ => {}
            }
        }
        for n in names {
            if !self.facts.data_members.contains(&n) {
                self.facts.data_members.push(n);
            }
        }
    }

    fn value_ref_in(&mut self, v: Node) {
        let (name_node, recv) = match v.kind() {
            "identifier" => (v, String::new()),
            // `Foo.new`: the unnamed constructor, as `Foo(…)` calls it.
            "constructor_tearoff" => {
                let Some(t) = v.named_child(0).filter(|t| t.kind() == "type_identifier")
                else {
                    return;
                };
                (t, String::new())
            }
            "member_expression" => {
                let (Some(obj), Some(prop)) = (
                    v.child_by_field_name("object"),
                    v.child_by_field_name("property"),
                ) else {
                    return;
                };
                let recv = match obj.kind() {
                    "this" => "this".to_string(),
                    "identifier" => self.text(obj).to_string(),
                    _ => return,
                };
                (prop, recv)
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
            site_line: (name_node.start_position().row as u32) + 1,
            site_byte: name_node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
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

    /// The member name a `method_signature` declares: the `name` of its
    /// function, getter or setter signature; the class name for an
    /// unnamed constructor and the suffix for a named one (`K.named`);
    /// `operator+` for an operator.
    fn member_signature_name(&self, sig: Node) -> Option<String> {
        let mut c = sig.walk();
        let inner: Vec<Node> = sig.named_children(&mut c).collect();
        for n in inner {
            match n.kind() {
                "function_signature" | "getter_signature" | "setter_signature" => {
                    return n
                        .child_by_field_name("name")
                        .map(|x| self.text(x).to_string());
                }
                "constructor_signature" | "factory_constructor_signature" => {
                    let mut c = n.walk();
                    return n
                        .children_by_field_name("name", &mut c)
                        .last()
                        .map(|x| self.constructor_name(x));
                }
                "operator_signature" => {
                    return n
                        .child_by_field_name("operator")
                        .map(|x| format!("operator{}", self.text(x)));
                }
                _ => {}
            }
        }
        None
    }

    /// The name of the constructor a `declaration` without a body declares,
    /// the class's for an unnamed one; `None` for any other member.
    fn bodiless_constructor_name(&self, decl: Node) -> Option<String> {
        let mut c = decl.walk();
        let sig = decl.named_children(&mut c).find(|n| {
            matches!(
                n.kind(),
                "constructor_signature"
                    | "constant_constructor_signature"
                    | "factory_constructor_signature"
                    | "redirecting_factory_constructor_signature"
            )
        })?;
        let mut c = sig.walk();
        let names: Vec<Node> = sig
            .children_by_field_name("name", &mut c)
            .filter(|n| n.is_named())
            .collect();
        // An enum's constructor is called by its constants alone.
        if self.types.last().is_some_and(|t| t.is_enum) {
            return None;
        }
        let name = self.constructor_name(*names.last()?);
        (!name.is_empty()).then_some(name)
    }

    /// The name of the constructor whose signature ends its name at `n`:
    /// the class's where it is written `new(…)`, `X.new(…)` or
    /// `factory(…)`, the primary constructor's where it is that one's body
    /// (`this {…}`, `dart_headers::rewrite`).
    fn constructor_name(&self, n: Node) -> String {
        let text = self.text(n);
        let own = match text {
            "factory" | "new" => true,
            "t" if self.source[n.start_byte()..].starts_with(b"this") => {
                let primary = self.types.last().and_then(|t| t.primary.clone());
                if let Some(primary) = primary {
                    return primary;
                }
                true
            }
            _ => false,
        };
        match self.scope.last() {
            Some(class) if own => class.clone(),
            _ => text.to_string(),
        }
    }

    /// The primary constructor in the header of `class`, if it has one.
    fn primary_constructor(&self, class: Node) -> Option<super::dart_headers::Primary> {
        let name = class.child_by_field_name("name")?;
        super::dart_headers::primary(self.source, name.end_byte())
            .filter(|p| !p.params.is_empty())
    }

    /// `@override` and `@pragma('vm:entry-point')`, where the member or
    /// function carries them: a child of the declaration, or of the
    /// `class_member` holding a bodiless `declaration`. Only those markers
    /// are recorded; Dart does not declare attribute capture.
    fn markers(&self, node: Node) -> Vec<String> {
        let holders = [
            Some(node),
            node.parent().filter(|p| p.kind() == "class_member"),
        ];
        let written: Vec<&str> = holders
            .into_iter()
            .flatten()
            .flat_map(|h| {
                let mut c = h.walk();
                h.children(&mut c)
                    .filter(|n| n.kind() == "annotation")
                    .map(|n| self.text(n).trim())
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut out = Vec::new();
        if written.contains(&"@override") {
            out.push("@override".to_string());
        }
        let entry_point = |a: &&str| {
            a.strip_prefix("@pragma(")
                .map(|args| args.trim_start().trim_start_matches(['\'', '"']))
                .is_some_and(|name| name.starts_with(cgg_core::facts::DART_ENTRY_POINT))
        };
        if written.iter().any(entry_point) {
            out.push(cgg_core::facts::DART_ENTRY_POINT.to_string());
        }
        out
    }

    /// `final Svc realm;`, `late Svc? realm;`, `static Svc realm = …;` in
    /// the body of the class (or mixin) `class`: each typed field, as a
    /// `this.<field>` local type of each of the class's own methods (see
    /// `super::record_member_fields`). A bare `realm` in a method reaches
    /// the field where no local or parameter of the name is in scope.
    /// A primary constructor's `final Svc realm` declares one too.
    fn record_fields(
        &mut self,
        class: Node,
        primary: Option<&super::dart_headers::Primary>,
        first_def: usize,
    ) {
        let Some(body) = class.child_by_field_name("body") else {
            return;
        };
        let header =
            std::str::from_utf8(&self.source[class.start_byte()..body.start_byte()])
                .unwrap_or("");
        let params = super::header_type_params(header);
        let mut fields: Vec<(String, String)> = Vec::new();
        // Those of no type a class has, which hide a name outside the class.
        let mut untyped: Vec<String> = Vec::new();
        for (name, ty) in primary.map_or_else(Vec::new, |p| p.fields(self.source)) {
            match self.value_type(&ty, &params) {
                Some(ty) => fields.push((name.clone(), ty)),
                None => untyped.push(name.clone()),
            }
            if self.reference_sites && !self.facts.data_members.contains(&name) {
                self.facts.data_members.push(name);
            }
        }
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            let mut mc = member.walk();
            for decl in member.named_children(&mut mc) {
                if decl.kind() != "declaration" {
                    continue;
                }
                let mut dc = decl.walk();
                let children: Vec<Node> = decl.named_children(&mut dc).collect();
                let written = children.iter().find(|n| n.kind() == "type");
                let ty = written.and_then(|t| self.value_type(self.text(*t), &params));
                let outside_types = written.is_some() && ty.is_none();
                for list in &children {
                    if !matches!(
                        list.kind(),
                        "initialized_identifier_list" | "static_final_declaration_list"
                    ) {
                        continue;
                    }
                    let mut lc = list.walk();
                    for item in list.named_children(&mut lc) {
                        self.shorthand_value(item, written.copied());
                        let name = item.child_by_field_name("name").or_else(|| {
                            item.named_children(&mut item.walk())
                                .find(|n| n.kind() == "identifier")
                        });
                        // `final z = Zz();` names its type by its value.
                        let ty = ty.clone().or_else(|| {
                            let v = item
                                .child_by_field_name("value")
                                .filter(|_| !outside_types)?;
                            crate::receiver::value_type("dart", v, self.source)
                        });
                        match (name, ty) {
                            (Some(n), Some(ty)) => {
                                fields.push((self.text(n).to_string(), ty));
                            }
                            (Some(n), None) => untyped.push(self.text(n).to_string()),
                            _ => {}
                        }
                    }
                }
            }
        }
        let owner = self.scope.join("::");
        // Read back by `super::dart_type_parameter`.
        untyped.extend(params.iter().map(|p| format!("<{p}>")));
        for field in untyped {
            self.facts.field_types.push(cgg_core::FieldType {
                owner: owner.clone(),
                field,
                type_name: String::new(),
            });
        }
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            "::",
            "this.",
            &fields,
        );
    }

    /// The text of a declaration, past the annotations in front of it, whose
    /// arguments (`@Tag(4) bool has()`) read as its parameters.
    fn declaration_text(&self, node: Node) -> &str {
        let mut c = node.walk();
        let from = node
            .children(&mut c)
            .find(|n| n.kind() != "annotation" && !n.kind().contains("comment"))
            .map_or(node.start_byte(), |n| n.start_byte());
        std::str::from_utf8(&self.source[from..node.end_byte()]).unwrap_or("")
    }

    fn record_def(&mut self, name: &str, node: Node, variant: DefVariant) {
        let qn = self.qn(name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.declaration_text(node)),
            visibility: String::new(),
            attributes: self.markers(node),
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        // The library, then each `if (dart.library.io) 'io.dart'`: which one
        // is built in depends on the platform, and each is the program's.
        fn uris<'a>(n: tree_sitter::Node<'a>, src: &[u8], out: &mut Vec<String>) {
            if n.kind() == "uri_test" || n.kind() == "combinator" {
                return;
            }
            if n.kind() == "uri" {
                let raw = n.utf8_text(src).unwrap_or("").trim();
                let raw = raw.strip_prefix('r').unwrap_or(raw);
                let uri = raw.trim_matches(['\'', '"']);
                if !uri.is_empty() && !out.iter().any(|u| u == uri) {
                    out.push(uri.to_string());
                }
                return;
            }
            let mut c = n.walk();
            for k in n.named_children(&mut c) {
                uris(k, src, out);
            }
        }
        // Find an `as <ident>` sibling for the alias.
        fn find_alias<'a>(n: tree_sitter::Node<'a>, src: &[u8]) -> String {
            let mut stack = vec![n];
            while let Some(cur) = stack.pop() {
                let mut c = cur.walk();
                if !c.goto_first_child() {
                    continue;
                }
                let mut saw_as = false;
                loop {
                    let ch = c.node();
                    if ch.kind() == "as" {
                        saw_as = true;
                    } else if saw_as && ch.kind() == "identifier" {
                        return ch.utf8_text(src).unwrap_or("").to_string();
                    } else {
                        stack.push(ch);
                    }
                    if !c.goto_next_sibling() {
                        break;
                    }
                }
            }
            String::new()
        }

        let mut paths = Vec::new();
        uris(node, self.source, &mut paths);
        let alias = find_alias(node, self.source);
        // `export 'x.dart'` re-exports a library's names; it brings none
        // into this file's own scope.
        let is_export = node
            .named_child(0)
            .is_some_and(|c| c.kind() == "library_export");
        let site_line = (node.start_position().row as u32) + 1;
        let site_byte = node.start_byte() as u32;
        // `show a, b` / `hide c`: one record each, keyed to the directive
        // by its URI and position.
        let mut stack = vec![node];
        let mut combinators = Vec::new();
        while let Some(cur) = stack.pop() {
            if cur.kind() == "combinator" {
                combinators.push(cur);
                continue;
            }
            let mut c = cur.walk();
            for ch in cur.children(&mut c) {
                stack.push(ch);
            }
        }
        combinators.sort_by_key(|c| c.start_byte());
        let mut shown: Vec<(&str, String)> = Vec::new();
        for comb in combinators {
            let mut c = comb.walk();
            let kids: Vec<Node> = comb.children(&mut c).collect();
            let Some(kw) = kids.first().map(|k| k.kind()) else {
                continue;
            };
            if kw != "show" && kw != "hide" {
                continue;
            }
            let names: Vec<&str> = kids
                .iter()
                .filter(|k| k.kind() == "identifier")
                .map(|k| self.text(*k))
                .collect();
            shown.push((kw, names.join(",")));
        }
        let kind = if is_export { "export" } else { "import" };
        for path in paths {
            let mut record = |kind: &str, alias: &str| {
                self.facts.imports.push(ImportRecord {
                    scope: None,
                    kind: kind.into(),
                    path: path.clone(),
                    alias: alias.to_string(),
                    site_line,
                    site_byte,
                });
            };
            record(kind, &alias);
            for (kw, names) in &shown {
                record(kw, names);
            }
        }
    }

    /// `part 'x.dart';`, `part of 'lib.dart';` / `part of a.b;`,
    /// `library a.b;`: which files form one library, whose top-level
    /// names every part sees.
    fn record_directive(&mut self, node: Node) {
        let mut uri = String::new();
        let mut dotted = String::new();
        let mut stack = vec![node];
        while let Some(cur) = stack.pop() {
            match cur.kind() {
                k if k.starts_with("template_chars_") => {
                    uri = self.text(cur).to_string();
                    continue;
                }
                "dotted_identifier_list" => {
                    dotted = self.text(cur).split_whitespace().collect();
                    continue;
                }
                _ => {}
            }
            let mut c = cur.walk();
            for ch in cur.children(&mut c) {
                stack.push(ch);
            }
        }
        let (kind, path) = match node.kind() {
            "part_directive" => ("part", uri),
            "part_of_directive" if !uri.is_empty() => ("part-of", uri),
            "part_of_directive" => ("part-of-library", dotted),
            _ => ("library", dotted),
        };
        if path.is_empty() {
            return;
        }
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: kind.into(),
            path,
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// A constructor called without the shape of a call: `const X(1)`, `new
    /// X.of(1)`, `: this.of(1)`, `: super(1)` and `factory X() = Y.of;`.
    fn record_construction(&mut self, node: Node) {
        let (receiver, name) = match node.kind() {
            "initializer_list_entry" | "redirection" => {
                let mut c = node.walk();
                let kids: Vec<Node> =
                    node.children(&mut c).filter(|k| k.kind() != ":").collect();
                match kids[..] {
                    [on, _, name, _]
                        if name.kind() == "identifier"
                            && matches!(self.text(on), "this" | "super") =>
                    {
                        (self.text(on).to_string(), self.text(name).to_string())
                    }
                    [on, args] if args.kind() == "arguments" => {
                        let class = match self.text(on) {
                            "this" => self.scope.last().cloned(),
                            "super" => {
                                self.types.last().and_then(|t| t.superclass.clone())
                            }
                            _ => None,
                        };
                        match class {
                            Some(class) => unnamed_constructor(&class),
                            None => return,
                        }
                    }
                    _ => return,
                }
            }
            "redirecting_factory_constructor_signature" => {
                let target = node.child_by_field_name("target");
                let Some(target) = target.map(|t| self.text(t)) else {
                    return;
                };
                match target.rsplit_once('.') {
                    Some((ty, name)) if !crate::receiver::dart_type_name(name) => {
                        let ty = ty.split('<').next().unwrap_or(ty);
                        (ty.trim().to_string(), name.trim().to_string())
                    }
                    _ => unnamed_constructor(target),
                }
            }
            _ => match crate::receiver::dart_construction(node, self.source) {
                Some((ty, Some(name))) if name != "new" => (ty, name),
                Some((ty, _)) => unnamed_constructor(&ty),
                _ => return,
            },
        };
        self.facts.references.push(RefRecord {
            typed_receiver: receiver.starts_with(char::is_uppercase),
            name,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        });
    }

    /// The name of the type `extension … on T` extends: `*` where `T` is
    /// one of its own type parameters.
    fn extension_target(&self, node: Node) -> Option<String> {
        let mut c = node.walk();
        let on = node.named_children(&mut c).find(|k| k.kind() == "type")?;
        let on = self.text(on).split(['<', '?']).next()?.trim();
        let mut c = node.walk();
        let own = node
            .named_children(&mut c)
            .filter(|k| k.kind() == "type_parameters")
            .flat_map(|k| {
                (0..k.named_child_count() as u32).filter_map(move |i| k.named_child(i))
            })
            .filter_map(|p| p.named_child(0))
            .any(|p| self.text(p) == on);
        let on = on.rsplit('.').next().unwrap_or(on);
        Some(if own { "*" } else { on }.to_string())
    }

    /// `..b()` of `a..b()`, `..c.d()`: a call made on the cascade's target,
    /// or on what the section reads off it.
    fn record_cascade_call(&mut self, node: Node) {
        let Some(target) = crate::receiver::dart_cascade_target(node) else {
            return;
        };
        let (name, object) = match node.child_by_field_name("property") {
            Some(name) => (name, None),
            None => {
                let Some(f) = node.child_by_field_name("function").filter(|f| {
                    matches!(
                        f.kind(),
                        "cascade_member_expression"
                            | "cascade_null_aware_member_expression"
                    )
                }) else {
                    return;
                };
                let Some(name) = f.child_by_field_name("property") else {
                    return;
                };
                (name, f.child_by_field_name("object"))
            }
        };
        let name = self.text(name).to_string();
        let base = crate::receiver::dart_chain(target, self.source);
        // `(x) => x.a()..b()` is read as `((x) => x).a()..b()`: the call is
        // made inside the closure.
        let mut head = target;
        while head.kind() != "function_expression"
            && let Some(first) = head.child(0)
        {
            head = first;
        }
        let in_closure = head.kind() == "function_expression";
        let mut chain = base.as_deref().and_then(|base| match object {
            Some(o) => crate::receiver::dart_cascade_chain(o, base, self.source),
            None => Some(base.to_string()),
        });
        let core = crate::receiver::dart_literal_type(target);
        let built = crate::receiver::peel("dart", target, self.source)
            .type_name()
            .or_else(|| {
                let ty = base.as_deref()?.strip_suffix("()")?;
                let plain = crate::receiver::dart_type_name(ty) && !ty.contains('.');
                plain.then(|| ty.to_string())
            });
        let mut typed_receiver = false;
        let receiver = match (object, core, built, &chain) {
            (None, Some(core), ..) => {
                typed_receiver = true;
                format!("{}{core}", cgg_core::facts::DART_CORE)
            }
            (None, None, Some(ty), _) => {
                typed_receiver = true;
                ty
            }
            // `(await p.open())..run()` is made on what `p.open()` gives.
            (_, _, _, Some(c)) if in_closure || !c.contains('.') => c.clone(),
            (None, ..) => {
                let p = crate::receiver::peel("dart", target, self.source);
                self.text(p.node).to_string()
            }
            (Some(o), ..) => format!("{}.{}", self.text(target), self.text(o)),
        };
        let site = if in_closure { target } else { node };
        let site_byte = site.start_byte() as u32;
        chain = chain.filter(|c| !typed_receiver && c.contains(['.', '(']));
        if let Some(chain) = chain {
            self.facts
                .receiver_chains
                .push((site_byte, receiver.len() as u32, chain));
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte,
            typed_receiver,
            ..Default::default()
        });
    }

    fn record_call(&mut self, node: Node) {
        // call_expression layout:
        //   call_expression -> [identifier | member_expression] arguments
        //   member_expression -> [identifier | super | call_expression] . identifier
        let callee = node.child(0);
        let Some(mut callee) = callee else { return };
        // The grammar reads `() => f()` as `(() => f)()`: the closure is
        // applied to the arguments. The call is of the closure's body
        // expression, made inside it (`onPressed: () => _save()`).
        callee = closure_body_receiver(callee);
        // `f<int>()` / `b.m<T>()`: explicit type arguments wrap the callee
        // in an `instantiation_expression`; the call is of what it wraps.
        if callee.kind() == "instantiation_expression" {
            let Some(inner) = callee.child_by_field_name("function") else {
                return;
            };
            callee = inner;
        }
        let mut typed_receiver = false;
        let mut chain = None;
        let (name, receiver) = match callee.kind() {
            "identifier" => (self.text(callee).to_string(), String::new()),
            // `x?.m()` is `x.m()` when `x` is not null.
            "member_expression" | "null_aware_member_expression" => {
                // Last identifier child is the called name; preceding text is the receiver.
                let mut last_ident: Option<Node> = None;
                let mut first_recv: Option<Node> = None;
                let mut c = callee.walk();
                if c.goto_first_child() {
                    loop {
                        let n = c.node();
                        if n.kind() == "identifier" {
                            if first_recv.is_none() && last_ident.is_none() {
                                // identifier in receiver position
                            }
                            last_ident = Some(n);
                        } else if matches!(n.kind(), "super" | "this" | "call_expression")
                            && first_recv.is_none()
                        {
                            first_recv = Some(n);
                        }
                        if !c.goto_next_sibling() {
                            break;
                        }
                    }
                }
                let name_node = last_ident;
                let recv_node = first_recv
                    .or_else(|| callee.child(0))
                    .map(closure_body_receiver);
                let name = name_node
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                chain = recv_node
                    .and_then(|n| crate::receiver::dart_chain(n, self.source))
                    .filter(|c| c.contains(['.', '(']));
                // `(f).m()`, `(o as Foo).m()`, `Foo().m()`, `(await f).m()`:
                // the value or the type the receiver's shape stands for
                // (`crate::receiver`).
                let mut receiver = recv_node
                    .map(|n| {
                        // `'key'.t()`: a member of the core type, or of an
                        // extension on it.
                        if let Some(core) = crate::receiver::dart_literal_type(n) {
                            typed_receiver = true;
                            return format!("{}{core}", cgg_core::facts::DART_CORE);
                        }
                        let p = crate::receiver::peel("dart", n, self.source);
                        match p.type_name() {
                            Some(t) => {
                                typed_receiver = true;
                                t
                            }
                            None => self.text(p.node).to_string(),
                        }
                    })
                    .unwrap_or_default();
                // If receiver == name (only one identifier was found), receiver is empty.
                if name == receiver {
                    receiver.clear();
                }
                (name, receiver)
            }
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        // `Foo.new(1)` is `Foo(1)`.
        let (name, receiver) = if name == "new" && !typed_receiver {
            chain = None;
            let (prefix, class) = unnamed_constructor(&receiver);
            (class, prefix)
        } else {
            (name, receiver)
        };

        if let Some(chain) = chain.filter(|_| !typed_receiver) {
            let site = node.start_byte() as u32;
            self.facts
                .receiver_chains
                .push((site, receiver.len() as u32, chain));
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: receiver,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            ..Default::default()
        });
    }
}

/// Whether a call or a construction stands in `n`.
fn calls_anything(n: Node) -> bool {
    let mut stack = vec![n];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "call_expression"
                | "cascade_call_expression"
                | "const_object_expression"
                | "new_expression"
                | "static_member_shorthand"
        ) {
            return true;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    false
}

/// The unnamed constructor of the class written `path` as a call names it:
/// receiver (an import's prefix) and name.
fn unnamed_constructor(path: &str) -> (String, String) {
    match path.trim().rsplit_once('.') {
        Some((prefix, class)) => (prefix.to_string(), class.to_string()),
        None => (String::new(), path.trim().to_string()),
    }
}

/// The name of the class, mixin, enum or extension type `node` declares.
fn declared_name(node: Node<'_>) -> Option<Node<'_>> {
    if let Some(name) = node.child_by_field_name("name") {
        // `extension type E<T>._(…)`.
        return if name.kind() == "extension_type_name" {
            name.named_child(0)
        } else {
            Some(name)
        };
    }
    // `class A = B with M;`.
    let mut c = node.walk();
    node.named_children(&mut c)
        .find(|n| n.kind() == "mixin_application_class")?
        .named_child(0)
}

/// `bases` in the order Dart looks a member up: the mixins, the last one
/// first, then the superclass and the interfaces.
fn mixins_first(bases: Vec<String>, mixins: &[String]) -> Vec<String> {
    let (mut mixed, rest): (Vec<String>, Vec<String>) =
        bases.into_iter().partition(|b| mixins.contains(b));
    mixed.reverse();
    mixed.extend(rest);
    mixed
}

/// The grammar reads `(x) => x.run()` as `((x) => x).run()`: the member
/// access binds to the closure, whose expression body is just `x`. The
/// call is made on that body expression, inside the closure — where `x`
/// is the closure's parameter. Any other receiver is itself.
fn closure_body_receiver(recv: Node) -> Node {
    Some(recv)
        .filter(|n| n.kind() == "function_expression")
        .and_then(crate::receiver::dart_closure_value)
        .unwrap_or(recv)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    /// `() => f()` parses as the closure `() => f` applied to `()`; the
    /// call is of `f`, as in a block body.
    #[test]
    fn an_arrow_closure_body_call_is_a_call() {
        let f = extract(
            "int a1() => 1;\nint a2() => 2;\nclass C { void m() {} }\n\
             void main(C c) {\n  run(() => a1());\n  reg('x', callback: (a, b) async => a2());\n  run(() => c.m());\n}\nvoid run(Function f) {}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(calls.contains(&("a1", "")), "{calls:?}");
        assert!(calls.contains(&("a2", "")), "{calls:?}");
        assert!(calls.contains(&("m", "c")), "{calls:?}");
    }

    // WS20 gap 5: the `override` marker is recorded so dead-code can
    // cap an override of an out-of-tree base at medium.
    #[test]
    fn override_modifier_is_recorded() {
        let f = extract(
            "class A extends Ext {\n  @override\n  void hook() {}\n  @override\n  int get g => 1;\n  void plain() {}\n}\n",
        );
        let marked = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap_or_else(|| panic!("{n} not extracted"))
                .attributes
                .iter()
                .any(|a| a == "@override")
        };
        assert!(marked("hook"));
        assert!(marked("g"), "an overriding getter");
        assert!(!marked("plain"));
    }

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_dart::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        DartPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.dart"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn plugin_loads() {
        let plugin = DartPlugin;
        assert_eq!(plugin.id(), "dart");
        assert!(plugin.extensions().contains(&".dart"));
    }

    fn defs(f: &FileFacts) -> Vec<String> {
        f.definitions
            .iter()
            .map(|d| d.qualified_name.clone())
            .collect()
    }
    fn refs(f: &FileFacts) -> Vec<String> {
        f.references.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn extracts_definitions() {
        let src = "class Service {\n  void run() {}\n}\n";
        let f = extract(src);
        assert!(!f.definitions.is_empty(), "should extract definitions");
    }

    #[test]
    fn a_method_is_qualified_by_its_class() {
        // Bare `run` would collide with every other `run` in the tree;
        // the class scope is what makes the graph addressable.
        let f = extract("class Service {\n  void run() {}\n}\n");
        assert!(
            defs(&f)
                .iter()
                .any(|d| d.contains("Service") && d.ends_with("run")),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn a_method_spans_its_body_and_is_recorded_once() {
        // The method's name sits one level down (method_signature ->
        // function_signature); recording only the inner signature left
        // every call in the body without a source.
        let src = "class K {\n  K(this.x) {\n    a();\n  }\n  int get v => b();\n  void run() {\n    c();\n  }\n  int x;\n}\n";
        let f = extract(src);
        let run: Vec<_> = f
            .definitions
            .iter()
            .filter(|d| d.qualified_name == "K::run")
            .collect();
        assert_eq!(run.len(), 1, "{:?}", defs(&f));
        assert_eq!((run[0].start_line, run[0].end_line), (6, 8));
        // Constructor and getter bodies are callables too.
        assert!(defs(&f).contains(&"K::K".to_string()), "{:?}", defs(&f));
        assert!(defs(&f).contains(&"K::v".to_string()), "{:?}", defs(&f));
        // A bodiless abstract member still records once, as before.
        let f = extract("abstract class A {\n  void m();\n}\n");
        assert_eq!(defs(&f), vec!["A::m".to_string()]);
    }

    #[test]
    fn a_top_level_function_is_captured() {
        let f = extract("void main() {}\n");
        assert!(
            f.definitions.iter().any(|d| d.simple_name == "main"),
            "{:?}",
            defs(&f)
        );
    }

    #[test]
    fn extracts_references() {
        // Was a no-op assertion (`let _ = f.references`), so a plugin
        // that stopped recording calls entirely still passed.
        let f = extract("void main() { greet(); }\n");
        assert!(
            refs(&f).iter().any(|r| r == "greet"),
            "refs: {:?}",
            refs(&f)
        );
    }

    #[test]
    fn a_method_call_on_a_receiver_is_recorded() {
        let f = extract("void main() { svc.run(); }\n");
        assert!(
            refs(&f).iter().any(|r| r == "run" || r == "svc.run"),
            "refs: {:?}",
            refs(&f)
        );
    }

    #[test]
    fn a_call_in_an_expression_bodied_closure_is_on_the_body_value() {
        let f = extract(
            "void f(List<Foo> xs) {\n  xs.forEach((x) => x.run());\n  xs.forEach((Foo y) => y!.stop());\n  z!.go();\n  ((x) => x).call();\n}\n",
        );
        let pairs: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(pairs.contains(&("run", "x")), "{pairs:?}");
        assert!(pairs.contains(&("stop", "y")), "{pairs:?}");
        assert!(pairs.contains(&("go", "z")), "{pairs:?}");
        assert!(
            f.scoped_types
                .iter()
                .any(|s| s.name == "y" && s.type_name == "Foo"),
            "{:?}",
            f.scoped_types
        );
    }

    #[test]
    fn an_import_records_its_uri() {
        let f = extract("import 'package:foo/bar.dart';\nvoid main() {}\n");
        assert!(
            f.imports.iter().any(|i| i.path.contains("bar.dart")),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn an_aliased_import_keeps_the_alias() {
        let f = extract("import 'package:foo/bar.dart' as fb;\nvoid main() {}\n");
        let i = f
            .imports
            .iter()
            .find(|i| i.path.contains("bar.dart"))
            .unwrap_or_else(|| panic!("imports: {:?}", f.imports));
        assert_eq!(
            i.alias, "fb",
            "the `as` alias must survive: {:?}",
            f.imports
        );
    }

    #[test]
    fn an_empty_file_yields_nothing_and_does_not_panic() {
        let f = extract("");
        assert!(f.definitions.is_empty());
        assert!(f.imports.is_empty());
    }

    #[test]
    fn malformed_source_does_not_panic() {
        let f = extract("class Broken {\n  void run( {\n");
        let _ = defs(&f);
    }

    /// WS14: an `export` is not an import, `show`/`hide` follow their
    /// directive, `part`/`part of` tie a library together.
    #[test]
    fn dart_directives_are_told_apart() {
        let f = extract(
            "library a;\nimport 'x.dart' as p show f, g hide h;\nexport 'y.dart' show k;\n\
             part 'z.dart';\n",
        );
        let got: Vec<(&str, &str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind != "package-root")
            .map(|i| (i.kind.as_str(), i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("library", "a", ""),
                ("import", "x.dart", "p"),
                ("show", "x.dart", "f,g"),
                ("hide", "x.dart", "h"),
                ("export", "y.dart", ""),
                ("show", "y.dart", "k"),
                ("part", "z.dart", ""),
            ]
        );
        let part = extract("part of 'lib.dart';\n");
        assert!(
            part.imports
                .iter()
                .any(|i| i.kind == "part-of" && i.path == "lib.dart")
        );
    }

    #[test]
    fn abstract_members_are_declarations_and_supertypes_are_bases() {
        let f = extract(
            "abstract class Shape { double area(); final int n = 1; }\nclass Sq extends Shape with M implements I { double area() => 1; }\nmixin M { void mm() {} }\n",
        );
        let decl = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Shape::area")
            .expect("abstract member");
        assert_eq!(decl.variant, DefVariant::TraitMethod);
        assert!(decl.attributes.iter().any(|a| a == "abstract"));
        let imp = f
            .definitions
            .iter()
            .find(|d| d.qualified_name == "Sq::area")
            .expect("implementation");
        // In the order Dart looks a member up: mixins, last first.
        assert_eq!(imp.base_types, vec!["M", "Shape", "I"]);
        assert!(f.definitions.iter().any(|d| d.qualified_name == "M::mm"));
        assert!(f.definitions.iter().all(|d| d.simple_name != "n"));
    }

    /// A clause of mixins alone, a mixin's `on` clause and a `with` that
    /// `dart format` moved to its own line all name bases.
    #[test]
    fn mixin_only_on_and_multi_line_with_clauses_record_bases() {
        let f = extract(
            "class Pair with EquatableMixin {\n  List<Object?> get props => [];\n}\n\
             mixin Live on GetxController, Other {\n  void onInit() {}\n}\n\
             class Ctl extends GetxController\n    with Live, OtherMixin {\n  void onClose() {}\n}\n",
        );
        let bases = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .unwrap_or_else(|| panic!("{qn}"))
                .base_types
                .clone()
        };
        assert_eq!(bases("Pair::props"), vec!["EquatableMixin"]);
        assert_eq!(bases("Live::onInit"), vec!["GetxController", "Other"]);
        assert_eq!(
            bases("Ctl::onClose"),
            vec!["OtherMixin", "Live", "GetxController"]
        );
    }

    /// C1: `f<int>()` / `b.m<T>()` wrap the callee in an
    /// `instantiation_expression`; they are calls of `f` and `b.m`.
    #[test]
    fn explicit_type_argument_calls_are_recorded() {
        let f = extract(
            "void caller(B b) {\n  f<int>(1);\n  b.m<String>('a');\n  g(2);\n}\n",
        );
        let calls: Vec<(&str, &str)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert!(calls.contains(&("f", "")), "{calls:?}");
        assert!(calls.contains(&("m", "b")), "{calls:?}");
        assert!(calls.contains(&("g", "")), "{calls:?}");
        assert!(!calls.iter().any(|(n, _)| n.contains('<')), "{calls:?}");
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_dart::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        DartPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.dart"),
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

    /// WS26 (gap 25): a tear-off — a named argument's or an argument's
    /// value, an initializer, an assignment, a return, `Foo.new`,
    /// `Foo.named` — is a reference site, only when the run asks for them;
    /// a string is not, and a class's fields and getters are data.
    #[test]
    fn tear_offs_are_reference_sites() {
        let src = "class W {\n\
                     final int count = 0;\n\
                     final cb = _onField;\n\
                     int get size => 1;\n\
                     void build() {\n\
                       var b = ElevatedButton(onPressed: _handleTap);\n\
                       xs.map(parse);\n\
                       final f = obj.method;\n\
                       final g = Foo.new;\n\
                       final h = Foo.named;\n\
                       final t = this.own;\n\
                       _x = helper;\n\
                       log('named');\n\
                       return made;\n\
                     }\n\
                   }\n";
        let f = extract_with_refs(src, true);
        let got = value_refs(&f);
        for (recv, name) in [
            ("", "_onField"),
            ("", "_handleTap"),
            ("", "parse"),
            ("obj", "method"),
            ("", "Foo"),
            ("Foo", "named"),
            ("this", "own"),
            ("", "helper"),
            ("", "made"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        assert!(!got.iter().any(|(_, n)| n == "named'"), "{got:?}");
        let mut members = f.data_members.clone();
        members.sort();
        assert_eq!(members, vec!["cb", "count", "size"]);
        let plain = extract_with_refs(src, false);
        assert!(value_refs(&plain).is_empty());
        assert!(plain.data_members.is_empty());
    }
}
