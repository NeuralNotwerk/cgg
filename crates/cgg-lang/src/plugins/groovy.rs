//! Groovy plugin — callable extraction for Groovy and Gradle.
//!
//! Parses with the `dekobon-tree-sitter-groovy` crate (0.8.0 or later, the
//! first release carrying upstream PR #132), which reads Groovy's own forms —
//! command expressions, closures, `?.`/`*.`, method pointers, string-named
//! methods, slashy strings — as nodes of their own.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

/// The Groovy grammar.
pub(crate) fn language() -> tree_sitter::Language {
    dekobon_tree_sitter_groovy::LANGUAGE.into()
}

#[derive(Debug)]
pub struct GroovyPlugin;

impl LanguagePlugin for GroovyPlugin {
    fn id(&self) -> &'static str {
        "groovy"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".groovy", ".gradle"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        language()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "groovy");
        let mut w = GroovyWalker {
            bases: Vec::new(),
            source,
            facts: &mut facts,
            scope: Vec::new(),
            in_closure: false,
            reference_sites: ctx.reference_sites,
        };
        w.walk(tree.root_node());
        // Property accessors and `groovy.transform` members: call targets
        // the source never writes.
        super::generated::groovy(tree.root_node(), source, &mut facts);
        let (java, reassigned) =
            super::groovy_facts::read(tree, source, &facts.definitions);
        // `x = new B()` further on: the declaration's value says no type.
        if !reassigned.is_empty() {
            let reassigned: std::collections::HashSet<_> =
                reassigned.into_iter().collect();
            facts
                .local_types
                .retain(|l| !reassigned.contains(&(l.var_name.clone(), l.scope_byte)));
        }
        facts.java = Some(Box::new(java));
        facts
    }
}

/// Attribute of a method declared with a string name (`def "…"()`), which
/// the `spock` rule reads as a feature method.
const STRING_NAMED: &str = "string-named";

/// Attribute of a class's method holding a Spock block label at its top
/// level (`rules::SPOCK_BLOCK_LABELS`), which makes it a feature method
/// whatever its name.
const BLOCK_LABELLED: &str = "block-labelled";

/// Type declarations: each names a scope for the members inside it.
pub(super) const TYPE_DECLARATIONS: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "trait_declaration",
    "record_declaration",
    "annotation_type_declaration",
];

/// Type declarations that may declare constructors. An interface, a trait
/// or an annotation type declares none (Groovy rejects one), and an
/// anonymous class body (`new Base() { … }`) has no name to give one.
const CONSTRUCTOR_OWNERS: &[&str] = &[
    "class_declaration",
    "enum_declaration",
    "record_declaration",
];

/// The type declaration whose body holds the member `node`: the class,
/// enum, record, interface, trait or annotation type of a `class_body` or
/// `enum_body`, looking through ERROR nodes error recovery puts between
/// them. `None` at script level and in an anonymous class body.
fn member_owner(node: Node) -> Option<Node> {
    let mut p = node.parent()?;
    while p.kind() == "ERROR" {
        p = p.parent()?;
    }
    if !matches!(p.kind(), "class_body" | "enum_body") {
        return None;
    }
    let mut owner = p.parent()?;
    while owner.kind() == "ERROR" {
        owner = owner.parent()?;
    }
    TYPE_DECLARATIONS.contains(&owner.kind()).then_some(owner)
}

/// Whether the member declaration `node` is a constructor, by Groovy's
/// own rule (Apache's `AstBuilder`): no return type, a body, and the
/// simple name of the class, enum or record whose body holds it. The
/// grammar reads every member with modifiers or annotations and no return
/// type as a `constructor_declaration` (`public m() { … }`, `private
/// static n() { … }`, `@A f(x) { … }`; dekobon-tree-sitter-groovy issue
/// #91), and `def Foo(…) { … }`, a constructor of `Foo` since `def` is a
/// modifier, as a `method_declaration`; the node kind decides neither.
pub(super) fn is_constructor(node: Node, src: &[u8]) -> bool {
    if node.child_by_field_name("return_type").is_some()
        || node.child_by_field_name("body").is_none()
    {
        return false;
    }
    let Some(name) = node
        .child_by_field_name("name")
        .filter(|n| n.kind() == "identifier")
    else {
        return false;
    };
    member_owner(node).is_some_and(|owner| {
        CONSTRUCTOR_OWNERS.contains(&owner.kind())
            && owner
                .child_by_field_name("name")
                .is_some_and(|n| n.utf8_text(src).ok() == name.utf8_text(src).ok())
    })
}

/// Member accesses through which a call names its method: the receiver is
/// `object`, the name `field` or `property`.
pub(super) const MEMBER_ACCESSES: &[&str] = &[
    "field_access",
    "safe_navigation_expression",
    "safe_chain_dot_expression",
    "spread_dot_expression",
];

/// The name a method declaration or a member access writes: an identifier,
/// or the content of a string (`def "stops when …"()`, `obj.'NAME'()`),
/// with whether it was a string.
pub(super) fn member_name(n: Node, src: &[u8]) -> (String, bool) {
    let text = n.utf8_text(src).unwrap_or("");
    if n.kind() == "quoted_identifier" {
        let inner = text
            .strip_prefix(['"', '\''])
            .and_then(|t| t.strip_suffix(['"', '\'']))
            .unwrap_or(text);
        (inner.to_string(), true)
    } else {
        (text.to_string(), false)
    }
}

/// Whether `n` is a statement that continues a command chain the grammar
/// splits (`module('a') tries('1')`, Groovy's `module('a').tries('1')`):
/// the statement before it ends on its line, with no `;` between them.
pub(super) fn continues_a_command_chain(n: Node, src: &[u8]) -> bool {
    let stmt = match n.parent() {
        Some(p) if p.kind() == "expression_statement" => p,
        _ if n.kind() == "command_chain" => n,
        _ => return false,
    };
    let Some(prev) = stmt.prev_sibling() else {
        return false;
    };
    if !matches!(prev.kind(), "expression_statement" | "command_chain") {
        return false;
    }
    let between = src.get(prev.end_byte()..stmt.start_byte()).unwrap_or(&[]);
    !between.is_empty() && between.iter().all(|b| matches!(b, b' ' | b'\t'))
}

/// Whether evaluating `value`, or a closure in it, calls something.
fn holds_call(value: Node) -> bool {
    let mut stack = vec![value];
    while let Some(n) = stack.pop() {
        if matches!(
            n.kind(),
            "method_invocation"
                | "object_creation_expression"
                | "command_chain"
                | "method_pointer_expression"
                | "method_reference_expression"
        ) {
            return true;
        }
        stack.extend(n.named_children(&mut n.walk()));
    }
    false
}

struct GroovyWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Supertypes of the enclosing class, innermost last.
    bases: Vec<Vec<String>>,
    /// The walk is in a closure or an anonymous class body, whose bare
    /// calls another object may answer (a closure's delegate, the
    /// anonymous class's supertype): `RefRecord::loose_self`.
    in_closure: bool,
    /// Record method pointers as value references (WS26); see
    /// `crate::ExtractCtx`.
    reference_sites: bool,
}

impl<'a> GroovyWalker<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.to_string()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    /// `private final Svc realm` in the body of the type `node`: each
    /// typed field, as a `this.<field>` local type of each of the type's
    /// own methods (see `super::record_member_fields`). A bare `realm` in
    /// a method reaches the field where no local or parameter of the name
    /// is in scope. An untyped field (`def svc = new Svc()`) takes the
    /// class it is constructed with only where that comes from outside the
    /// tree (`cgg_core::FIELD_VALUE_SUFFIX`).
    fn record_member_fields(&mut self, node: Node, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let header =
            std::str::from_utf8(&self.source[node.start_byte()..body.start_byte()])
                .unwrap_or("");
        let params = super::header_type_params(header);
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut built: Vec<(String, String)> = Vec::new();
        let mut c = body.walk();
        for decl in body
            .named_children(&mut c)
            .filter(|n| n.kind() == "field_declaration")
        {
            if crate::locals::groovy_declaration_has_error(decl) {
                continue;
            }
            let declared = decl.child_by_field_name("type").map(|t| self.text(t));
            let ty = declared.and_then(|t| super::field_type("groovy", t, &params));
            let mut dc = decl.walk();
            for v in decl
                .named_children(&mut dc)
                .filter(|n| n.kind() == "variable_declarator")
            {
                let Some(n) = v.child_by_field_name("name") else {
                    continue;
                };
                if let Some(ty) = &ty {
                    fields.push((self.text(n).to_string(), ty.clone()));
                } else if declared.is_none_or(|t| t == "def")
                    && let Some(ty) = v
                        .child_by_field_name("value")
                        .filter(|x| x.kind() == "object_creation_expression")
                        .and_then(|x| x.child_by_field_name("type"))
                        .and_then(|t| super::field_type("groovy", self.text(t), &params))
                {
                    built.push((
                        format!("{}{}", self.text(n), cgg_core::FIELD_VALUE_SUFFIX),
                        ty,
                    ));
                }
            }
        }
        let owner = self.scope.join(".");
        super::record_method_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            ".",
            "this.",
            &built,
        );
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            ".",
            "this.",
            &fields,
        );
    }

    /// The types whose members the type `node` has beside those it
    /// declares and inherits ([`super::GROOVY_LENT_KIND`]).
    fn record_lent_members(&mut self, node: Node) {
        let mut types: Vec<String> = Vec::new();
        for a in self.annotations(node, "SelfType") {
            let Some(args) = a.child_by_field_name("arguments") else {
                continue;
            };
            for arg in args.named_children(&mut args.walk()) {
                if arg.kind() == "list_literal" {
                    let mut c = arg.walk();
                    types.extend(
                        arg.named_children(&mut c)
                            .filter_map(|t| self.local_class(t)),
                    );
                } else {
                    types.extend(self.local_class(arg));
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            for f in body.named_children(&mut body.walk()) {
                if f.kind() == "field_declaration"
                    && !self.annotations(f, "Delegate").is_empty()
                {
                    types.extend(
                        f.child_by_field_name("type")
                            .and_then(|t| self.local_class(t)),
                    );
                }
            }
        }
        if !types.is_empty() {
            self.facts.view_refs.push(cgg_core::ViewRef {
                kind: super::GROOVY_LENT_KIND.into(),
                name: self.scope.join("."),
                site_line: node.start_position().row as u32 + 1,
                site_byte: node.start_byte() as u32,
                detail: types.join("\n"),
            });
        }
    }

    /// The annotations of the declaration `node` named `name`, by simple
    /// name.
    fn annotations<'t>(&self, node: Node<'t>, name: &str) -> Vec<Node<'t>> {
        node.children(&mut node.walk())
            .filter(|a| {
                a.kind() == "annotation"
                    && a.child_by_field_name("name")
                        .is_some_and(|n| self.text(n).rsplit('.').next() == Some(name))
            })
            .collect()
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "package_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let package = self.text(name).trim().to_string();
                    self.facts.packages.push(package.clone());
                    self.scope.push(package);
                }
                return;
            }
            "import_declaration" => {
                self.record_import(node);
                return;
            }
            k if TYPE_DECLARATIONS.contains(&k) => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let class_bases = super::attrs::base_types(node, self.source);
                let named = !name.is_empty();
                if named {
                    self.scope.push(name);
                    // A class with no member carries its bases nowhere else.
                    let path = self.scope.join(".");
                    super::record_class_bases(self.facts, node, &path, &class_bases);
                    crate::member_values::record(
                        "groovy",
                        node,
                        self.source,
                        path,
                        &class_bases,
                        self.facts,
                    );
                }
                if named {
                    self.facts.classes.push(cgg_core::ClassDecl {
                        class_qn: self.scope.join("."),
                        base_types: class_bases.clone(),
                        line: (node.start_position().row as u32) + 1,
                    });
                }
                self.bases.push(class_bases);
                let first_def = self.facts.definitions.len();
                let outer = std::mem::replace(&mut self.in_closure, false);
                self.walk_children(node);
                self.in_closure = outer;
                if named {
                    self.merge_initializers(node, first_def);
                    self.record_member_fields(node, first_def);
                    self.record_lent_members(node);
                }
                self.bases.pop();
                if named {
                    self.scope.pop();
                }
                return;
            }
            // `Box(int x) { … }`, `def Box() { … }`: a constructor, named
            // after its class as Java's is, so `new Box(…)` and `this(…)`
            // reach it. Any other member is a method, whichever of the two
            // node kinds the grammar gave it (`is_constructor`).
            "method_declaration" | "constructor_declaration" => {
                if is_constructor(node, self.source) {
                    if let Some(n) = node.child_by_field_name("name") {
                        let name = self.text(n);
                        self.record_def(node, name, DefVariant::Constructor);
                    }
                } else {
                    self.record_method(node);
                }
            }
            // `static { … }`: run when the class loads (see the Java plugin).
            "static_initializer" => {
                self.record_initializer(node, true);
            }
            // `new Box(…)`: a call of `Box`'s constructor, looked up on the
            // type as a construction receiver is.
            "object_creation_expression" => self.record_construction(node),
            "method_invocation" => self.record_invocation(node),
            "command_chain" => self.record_command(node),
            // `def t = make()`: the bare call's result, recorded as
            // `make()` for type propagation to read the callee's declared
            // return type (WS23). An untyped field's too (WS27): type
            // propagation reads a declaration no local binding records as
            // a field, visible where no local or parameter of its name is.
            "local_variable_declaration" | "field_declaration" => {
                self.record_call_result_locals(node);
                if node.kind() == "field_declaration" {
                    self.record_field_initializer(node);
                }
            }
            // `this.&m`, `obj.&m`, `Util.&m`: a method pointer.
            "method_pointer_expression" if self.reference_sites => {
                if let (Some(recv), Some(name)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("method"),
                ) {
                    self.push_pointer(recv, name);
                }
            }
            // Groovy 3 `this::m` / `Util::m`.
            "method_reference_expression" if self.reference_sites => {
                if let (Some(recv), Some(name)) = (
                    node.child_by_field_name("target"),
                    node.child_by_field_name("name"),
                ) && name.kind() == "identifier"
                {
                    self.push_pointer(recv, name);
                }
            }
            "closure" | "class_body" => {
                if let Some(params) = node
                    .children(&mut node.walk())
                    .find(|n| n.kind() == "closure_parameters")
                {
                    self.record_parameter_types(params, node);
                }
                // A `class_body` met inside a construction is an anonymous
                // class's; a type declaration's has its own scope.
                let created = node
                    .parent()
                    .filter(|p| p.kind() == "object_creation_expression");
                if let Some(ty) = created.and_then(|p| p.child_by_field_name("type")) {
                    let base = self.text(ty).to_string();
                    super::record_anonymous_body(self.facts, node, vec![base]);
                }
                if node.kind() == "closure" || created.is_some() {
                    let outer = std::mem::replace(&mut self.in_closure, true);
                    self.walk_children(node);
                    self.in_closure = outer;
                    return;
                }
            }
            "lambda_expression" => {
                if let Some(params) = node.child_by_field_name("parameters") {
                    self.record_parameter_types(params, node);
                }
            }
            // `for (Svc s in xs)`, `catch (Failure e)`, `try (Svc s =
            // open())`: the variable's written type, from where
            // `locals::collect_groovy` starts its declaration.
            "for_in_statement" => self.record_typed_name(node, "variable", node),
            "resource" => self.record_typed_name(node, "name", node),
            "catch_formal_parameter" => {
                if let Some(clause) = node.parent() {
                    self.record_typed_name(node, "name", clause);
                }
            }
            "multi_assignment_declaration" => {
                for d in node.named_children(&mut node.walk()) {
                    self.record_typed_name(d, "name", node);
                }
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Code that runs when the class loads, or with every constructor.
    fn record_initializer(&mut self, node: Node, with_class: bool) {
        let (name, variant) = if with_class {
            (cgg_core::STATIC_INITIALIZER_NAME, DefVariant::StaticMethod)
        } else {
            (
                cgg_core::INSTANCE_INITIALIZER_NAME,
                DefVariant::InherentMethod,
            )
        };
        let at = self.facts.definitions.len();
        self.record_def(node, name, variant);
        if let Some(d) = self.facts.definitions.get_mut(at) {
            d.signature_hint = format!("{name} at line {}", d.start_line);
        }
    }

    /// `Svc s = Svc.make()`, `def list = { … }` in a type's body: the calls
    /// of a field's value run in the class's `<clinit>` or
    /// `<instance-init>`, a closure's included, as the Java plugin has it.
    /// An anonymous class's field is read inside the method creating it.
    fn record_field_initializer(&mut self, node: Node) {
        let Some(owner) = member_owner(node) else {
            return;
        };
        let mut c = node.walk();
        let calls = node
            .named_children(&mut c)
            .filter(|n| n.kind() == "variable_declarator")
            .filter_map(|v| v.child_by_field_name("value"))
            .any(holds_call);
        if calls {
            let with_class = super::java::has_modifier(node, "static")
                || node
                    .children(&mut node.walk())
                    .any(|c| c.kind() == "static")
                || matches!(
                    owner.kind(),
                    "interface_declaration" | "annotation_type_declaration"
                );
            self.record_initializer(node, with_class);
        }
    }

    fn merge_initializers(&mut self, node: Node, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let breakers = super::initializer_breakers(
            body,
            &[
                "field_declaration",
                "method_declaration",
                "constructor_declaration",
                "compact_constructor_declaration",
                "static_initializer",
                "enum_constant",
            ],
            &[],
            |_| false,
        );
        let (s, i) = (
            self.qn(cgg_core::STATIC_INITIALIZER_NAME),
            self.qn(cgg_core::INSTANCE_INITIALIZER_NAME),
        );
        super::merge_class_initializers(self.facts, first_def, [&s, &i], &breakers);
    }

    /// The written types of the parameters of the closure or lambda
    /// `owner` (`{ Svc s -> … }`).
    fn record_parameter_types(&mut self, params: Node, owner: Node) {
        for p in params.named_children(&mut params.walk()) {
            self.record_typed_name(p, "name", owner);
        }
    }

    /// The local `node` names in its `field`, typed by the `type` it
    /// writes (several of a `catch (A | B e)` give none), its declaration
    /// starting where `decl` does.
    fn record_typed_name(&mut self, node: Node, field: &str, decl: Node) {
        if let Some(name) = node.child_by_field_name(field)
            && let Some(ty) = node
                .child_by_field_name("type")
                .filter(|t| t.kind() != "multi_type")
                .and_then(|t| self.local_class(t))
        {
            self.push_local(decl, name, ty);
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

    fn record_method(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let (simple, string_named) = member_name(name_node, self.source);
        if simple.is_empty() {
            return;
        }
        let keyword = |kw: &str| {
            node.children(&mut node.walk())
                .any(|c| !c.is_named() && c.kind() == kw)
        };
        // A method outside every type is a script's own function.
        let variant = if self.bases.is_empty()
            && node
                .parent()
                .is_some_and(|p| matches!(p.kind(), "source_file" | "block"))
        {
            DefVariant::FreeFunction
        } else if keyword("static") {
            DefVariant::StaticMethod
        } else {
            DefVariant::InherentMethod
        };
        let from = self.facts.definitions.len();
        self.record_def(node, &simple, variant);
        // `def "…"()`: a Spock feature method (`spock` rule).
        if string_named && let Some(d) = self.facts.definitions.get_mut(from) {
            d.attributes.push(STRING_NAMED.to_string());
        } else if !string_named
            && self.bases.last().is_some_and(|b| !b.is_empty())
            && self.holds_spock_block(node)
            && let Some(d) = self.facts.definitions.get_mut(from)
        {
            d.attributes.push(BLOCK_LABELLED.to_string());
        }
        // An interface or `abstract` method: a declaration. An
        // `@interface` element (`String value() default 'x'`) has no body
        // either, and declares nothing a call runs.
        super::attrs::mark_abstract_from(
            &mut self.facts.definitions,
            from,
            node.child_by_field_name("body").is_none() && !keyword("native"),
        );
    }

    /// Whether a statement of the method's own body carries a Spock block
    /// label (`expect: x == 1`).
    fn holds_spock_block(&self, method: Node) -> bool {
        let Some(body) = method.child_by_field_name("body") else {
            return false;
        };
        let mut c = body.walk();
        body.named_children(&mut c).any(|s| {
            s.kind() == "labeled_statement"
                && s.child_by_field_name("label").is_some_and(|l| {
                    cgg_core::frameworks::rules::SPOCK_BLOCK_LABELS
                        .contains(&self.text(l))
                })
        })
    }

    fn record_def(&mut self, node: Node, simple: &str, variant: DefVariant) {
        let qn = self.qn(simple);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        let bases = self.bases.last().cloned().unwrap_or_default();
        self.facts.definitions.push(DefRecord {
            base_types: bases,
            simple_name: simple.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            // Annotations are `@FunctionName("X")` here exactly as in
            // Java, and the shared collector reads them the same way.
            // A field's (`@Shared`) are not its initializer's.
            attributes: match node.kind() {
                "field_declaration" => Vec::new(),
                _ => super::attrs::collect_with_preceding(node, self.source),
            },
            ..Default::default()
        });
    }

    /// `new Box(…)` / `new pkg.Box<T>(…)`: the constructor is named after
    /// the type and looked up on it, as a typed receiver is. An anonymous
    /// class body (`new Base() { … }`) still constructs `Base`.
    fn record_construction(&mut self, node: Node) {
        let Some(ty) = node.child_by_field_name("type") else {
            return;
        };
        let path = self.text(ty);
        let path = path.split('<').next().unwrap_or(path).trim().to_string();
        let name = crate::receiver::type_simple_name(&path).to_string();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: path,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver: true,
            arity: node.child_by_field_name("arguments").map(super::arg_count),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let path = self.text(name).to_string();
        if path.is_empty() {
            return;
        }
        let token = |kw: &str| {
            node.children(&mut node.walk())
                .any(|c| !c.is_named() && c.kind() == kw)
        };
        let wildcard = token(".*");
        if wildcard && !token("static") {
            self.facts.star_imports.push(path.clone());
        }
        let alias = match node.child_by_field_name("alias") {
            Some(a) => self.text(a).to_string(),
            // `import static a.b.C.*` imports every static member of `C`:
            // recorded as `*`, not as the class name, as Java's is.
            None if wildcard && token("static") => "*".to_string(),
            None => path.rsplit('.').next().unwrap_or("").to_string(),
        };
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: if token("static") {
                "from-import"
            } else {
                "import"
            }
            .into(),
            path,
            alias,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// `f(a)`, `obj.m(a) { … }`, `a?.m()`, `xs*.m()`, `obj."name"()`, and
    /// `this(…)`/`super(…)` in a constructor.
    fn record_invocation(&mut self, node: Node) {
        let Some(callee) = node.child_by_field_name("function") else {
            return;
        };
        let args = node.child_by_field_name("arguments");
        // `this(…)`/`super(…)`: a constructor's delegation, or a call of
        // the object itself (`this()` invokes its `call` method), never a
        // method named `this` or `super`.
        if callee.kind() == "identifier" && matches!(self.text(callee), "this" | "super")
        {
            if let Some(r) = self.constructor_delegation(node, callee, args) {
                self.facts.references.push(r);
            }
            return;
        }
        // The argument count, for overload narrowing (WS23): the listed
        // arguments plus a trailing closure. Named arguments (`f(a: 1)`)
        // are collected into one map parameter, and a spread passes an
        // unknown number, so neither has a count.
        let countable = args.is_none_or(|a| {
            !a.has_error()
                && a.named_children(&mut a.walk())
                    .all(|c| !uncountable(c.kind()))
        });
        let arity = countable.then(|| {
            args.map_or(0, super::arg_count)
                + u32::from(node.child_by_field_name("closure").is_some())
        });
        self.push_call(node, callee, arity);
    }

    /// `println x`, `foo 'a', b: 1`, `obj.m arg`: a call without
    /// parentheses, its `receiver` the callee.
    fn record_command(&mut self, node: Node) {
        let Some(callee) = node.child_by_field_name("receiver") else {
            return;
        };
        let mut c = node.walk();
        let args: Vec<Node> = node.children_by_field_name("argument", &mut c).collect();
        let arity = (!node.has_error() && args.iter().all(|a| !uncountable(a.kind())))
            .then_some(args.len() as u32);
        self.push_call(node, callee, arity);
    }

    /// A call of `callee`, a name or a member access, at `node`.
    fn push_call(&mut self, node: Node, callee: Node, arity: Option<u32>) {
        // The site is the method's name: the links of a chain
        // (`a.b()\n  .c()\n  .c()`) all start where `a` does, and would
        // otherwise share one site.
        let (name, recv, site) = match callee.kind() {
            "identifier" => (self.text(callee).to_string(), None, node),
            k if MEMBER_ACCESSES.contains(&k) => {
                let Some(field) = callee
                    .child_by_field_name("field")
                    .or_else(|| callee.child_by_field_name("property"))
                else {
                    return;
                };
                (
                    member_name(field, self.source).0,
                    callee.child_by_field_name("object"),
                    field,
                )
            }
            _ => return,
        };
        if name.is_empty() {
            return;
        }
        // `(f).m()`, `((Foo) o).m()`, `new Foo().m()`: the value or the
        // type the receiver's shape stands for (`crate::receiver`).
        let mut typed_receiver = false;
        let receiver_hint = recv
            .map(|n| {
                let p = crate::receiver::peel("groovy", n, self.source);
                match p.type_name() {
                    Some(t) => {
                        typed_receiver = true;
                        t
                    }
                    None => self.text(p.node).to_string(),
                }
            })
            .unwrap_or_default();
        // `module('a') tries('1')`: Groovy calls `tries` on the result of
        // `module('a')`, a method call, never a bare one.
        let dot_call = recv.is_none() && continues_a_command_chain(node, self.source);
        // A bare call another object may answer, and a `super` of a class
        // the qualified names do not show: an anonymous one, or the one a
        // trait is mixed into.
        let loose_self = match recv {
            None => !dot_call && self.in_closure,
            Some(_) if receiver_hint == "super" => {
                self.in_closure
                    || std::iter::successors(node.parent(), |n| n.parent())
                        .find(|n| TYPE_DECLARATIONS.contains(&n.kind()))
                        .is_some_and(|n| n.kind() == "trait_declaration")
            }
            Some(_) => false,
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint,
            site_line: (site.start_position().row as u32) + 1,
            site_byte: site.start_byte() as u32,
            typed_receiver,
            arity,
            dot_call,
            loose_self,
            ..Default::default()
        });
    }

    /// `this(…)` calls one of the class's own constructors, named after
    /// the class as `new Box(…)` is; `super(…)` one of the superclass's,
    /// recorded as the `super` call it is so the base chain resolves it.
    /// Neither is ever the constructor it is written in. Only as a
    /// constructor's statement: elsewhere `this(…)` calls the object.
    fn constructor_delegation(
        &self,
        node: Node,
        kw: Node,
        args: Option<Node>,
    ) -> Option<RefRecord> {
        let stmt = node
            .parent()
            .filter(|p| p.kind() == "expression_statement")?;
        // A constructor by Groovy's rule, not by node kind: in `public m()
        // { this(1) }`, a method, `this(1)` calls the object.
        let ctor = stmt
            .parent()
            .filter(|b| b.kind() == "block")?
            .parent()
            .filter(|c| {
                matches!(c.kind(), "constructor_declaration" | "method_declaration")
                    && is_constructor(*c, self.source)
            })?;
        let class = member_owner(ctor)?;
        let (name, receiver_hint) = match self.text(kw) {
            "this" => (
                self.text(class.child_by_field_name("name")?).to_string(),
                String::new(),
            ),
            _ => {
                let mut c = class.walk();
                let sup = class
                    .children(&mut c)
                    .find(|n| n.kind() == "superclass")
                    .and_then(|s| s.named_child(0))?;
                let name = crate::receiver::type_simple_name(self.text(sup)).to_string();
                (name, "super".to_string())
            }
        };
        if name.is_empty() {
            return None;
        }
        Some(RefRecord {
            name,
            receiver_hint,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            arity: args.map(super::arg_count),
            not_def: Some(ctor.start_byte() as u32),
            ..Default::default()
        })
    }

    /// `Foo t = …`, `def t = new Foo()` and `def t = o as Foo`: the local
    /// `t` typed `Foo`.
    /// `def t = make()` (a local, or an untyped field): `t` typed as the
    /// result of the bare call `make()`. A declaration holding an ERROR is
    /// not read.
    fn record_call_result_locals(&mut self, node: Node) {
        if crate::locals::groovy_declaration_has_error(node)
            || (node.kind() == "field_declaration"
                && node.child_by_field_name("type").is_some())
        {
            return;
        }
        let mut pairs: Vec<(Node, Node)> = Vec::new();
        if let (Some(n), Some(v)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("value"),
        ) {
            pairs.push((n, v));
        }
        let declared = (node.kind() == "local_variable_declaration")
            .then(|| node.child_by_field_name("type"))
            .flatten()
            .and_then(|t| self.local_class(t));
        if let Some(ty) = &declared
            && let Some(name) = node.child_by_field_name("name")
        {
            self.push_local(node, name, ty.clone());
        }
        let mut c = node.walk();
        for d in node.named_children(&mut c) {
            if d.kind() == "variable_declarator"
                && let (Some(n), Some(v)) = (
                    d.child_by_field_name("name"),
                    d.child_by_field_name("value"),
                )
            {
                pairs.push((n, v));
            }
        }
        for (name, value) in pairs {
            if declared.is_some() {
                if node.child_by_field_name("name") != Some(name)
                    && let Some(ty) = &declared
                {
                    self.push_local(node, name, ty.clone());
                }
            } else if value.kind() == "method_invocation"
                && let Some(callee) = value.child_by_field_name("function")
                && callee.kind() == "identifier"
            {
                let ty = format!("{}()", self.text(callee));
                self.push_local(node, name, ty);
            } else if node.kind() == "local_variable_declaration"
                && matches!(
                    value.kind(),
                    // `new Svc()`, `o as Svc`, `(Svc) o`.
                    "object_creation_expression"
                        | "cast_expression"
                        | "parenthesized_type_cast"
                )
                && let Some(ty) = value
                    .child_by_field_name("type")
                    .and_then(|t| self.local_class(t))
            {
                self.push_local(node, name, ty);
            }
        }
    }

    fn push_local(&mut self, decl: Node, name: Node, type_name: String) {
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(name).to_string(),
            type_name,
            scope_byte: decl.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// The class a local's written type names (`Foo`, `Map.Entry<K, V>` →
    /// `Map.Entry`, `com.x.Foo`).
    fn local_class(&self, t: Node) -> Option<String> {
        super::field_type("groovy", self.text(t), &[])
    }

    /// A method pointer: a value reference to `name` through `recv` —
    /// `this`, a type (`Util`), or a value bound only through its type.
    fn push_pointer(&mut self, recv: Node, name: Node) {
        let p = crate::receiver::peel("groovy", recv, self.source);
        let (receiver_hint, typed_receiver) = match p.type_name() {
            Some(t) => (t, true),
            None => (self.text(p.node).to_string(), false),
        };
        let (site_line, site_byte) = (
            (name.start_position().row as u32) + 1,
            name.start_byte() as u32,
        );
        let name = self.text(name).to_string();
        if name.is_empty() || receiver_hint.is_empty() {
            return;
        }
        self.facts.references.push(RefRecord {
            name,
            receiver_hint,
            site_line,
            site_byte,
            typed_receiver,
            value_ref: true,
            ..Default::default()
        });
    }
}

/// Arguments that make a call's count unknown: named arguments, collected
/// into one map parameter, and spreads.
fn uncountable(kind: &str) -> bool {
    matches!(
        kind,
        "named_argument" | "spread_arguments" | "spread_map_entry"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract_ctx(src: &str, ctx: &crate::ExtractCtx<'_>) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&language()).unwrap();
        let tree = p.parse(src, None).unwrap();
        GroovyPlugin.extract(
            ctx,
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.groovy"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract(src: &str) -> FileFacts {
        extract_ctx(src, &crate::ExtractCtx::plain())
    }

    fn extract_with_refs(src: &str) -> FileFacts {
        extract_ctx(src, &crate::ExtractCtx::plain().with_reference_sites(true))
    }

    /// WS26: `this.&m`, `obj.&m`, `Util.&m` (also inside arguments and
    /// command expressions) and `this::m` are method pointers; a bitwise
    /// `a & b` is not.
    #[test]
    fn method_pointers_are_value_references() {
        let f = extract_with_refs(
            "class A {\n\
             \x20 def m(x) { x }\n\
             \x20 def run(List xs, B obj, int a, int b) {\n\
             \x20   def f = this.&m\n\
             \x20   xs.each(this.&m)\n\
             \x20   def g = obj.&go\n\
             \x20   def h = Util.&helper\n\
             \x20   def k = this::m\n\
             \x20   def bits = a & b\n\
             \x20   def c = this.&curried.curry(1)\n\
             \x20   def fa = obj.field\n\
             \x20   return f\n\
             \x20 }\n\
             }\n",
        );
        let got: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("m", "this"),
                ("m", "this"),
                ("go", "obj"),
                ("helper", "Util"),
                ("m", "this"),
                ("curried", "this"),
            ]
        );
        let f = extract_with_refs(
            "class A {\n  def b() { owner.onFailure this.&onFailure }\n  def c() { foo Util.&bar, 1 }\n}\n",
        );
        let got: Vec<(&str, &str)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str()))
            .collect();
        assert_eq!(got, vec![("onFailure", "this"), ("bar", "Util")]);
        let plain = extract("class A { def run() { def f = this.&m } }\n");
        assert!(plain.references.iter().all(|r| !r.value_ref));
    }

    /// WS30: a Spock feature method named by a string is a method under
    /// its string name, marked `string-named`, with the rest of the class
    /// and its calls intact.
    #[test]
    fn string_named_methods_are_methods() {
        let src = "package p\n\
                   import spock.lang.Specification\n\
                   class BuildSpec extends Specification {\n\
                   \x20 def setup() { prepare() }\n\
                   \x20 def \"stops when the build fails\"() {\n\
                   \x20   when:\n\
                   \x20   run()\n\
                   \x20   then:\n\
                   \x20   check()\n\
                   \x20 }\n\
                   \x20 void 'handles a single-quoted name'() { other() }\n\
                   \x20 def helper() { 1 }\n\
                   }\n";
        let f = extract(src);
        let got: Vec<(&str, bool)> = f
            .definitions
            .iter()
            .map(|d| {
                (
                    d.qualified_name.as_str(),
                    d.attributes.iter().any(|a| a == STRING_NAMED),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("p.BuildSpec.setup", false),
                ("p.BuildSpec.stops when the build fails", true),
                ("p.BuildSpec.handles a single-quoted name", true),
                ("p.BuildSpec.helper", false),
            ]
        );
        let calls: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        for c in ["prepare", "run", "check", "other"] {
            assert!(calls.contains(&c), "{c}: {calls:?}");
        }
        assert!(
            GroovyPlugin
                .parse_source(Path::new("t.groovy"), src.as_bytes())
                .is_none()
        );
    }

    #[test]
    fn class_methods_with_package() {
        let src = "package com.example\nclass Service {\n  void run() {}\n  int process(String s) { return 0 }\n}\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"com.example.Service.run"), "got: {qns:?}");
        assert!(qns.contains(&"com.example.Service.process"), "got: {qns:?}");
    }

    /// Calls with and without parentheses, through `.`, `?.`, `*.` and a
    /// string name, and their argument counts.
    #[test]
    fn calls_in_every_form() {
        let src = "class C {\n  void f(B obj, List xs) {\n    helper(); obj.run(1) { it }\n    \
                   println x\n    foo 'a', b: 1\n    obj?.safe()\n    xs*.each()\n    \
                   obj.\"quoted\"()\n    obj.cmd 1, 2\n    def r = script.sh script: 'x'\n  }\n}\n";
        let f = extract(src);
        let got: Vec<(&str, &str, Option<u32>)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.arity))
            .collect();
        assert_eq!(
            got,
            vec![
                ("helper", "", Some(0)),
                ("run", "obj", Some(2)),
                ("println", "", Some(1)),
                ("foo", "", None),
                ("safe", "obj", Some(0)),
                ("each", "xs", Some(0)),
                ("quoted", "obj", Some(0)),
                ("cmd", "obj", Some(2)),
                ("sh", "script", None),
            ]
        );
    }

    /// WS27: a chain continued on a new line is a member access; the call
    /// on it is a method call. A command chain the grammar splits into
    /// statements (`module('a') tries('1')`) calls the later names on the
    /// earlier results: method calls, not bare ones.
    #[test]
    fn continued_chains_are_method_calls() {
        let src = "class C {\n  def f(commandLine) {\n    def e = new Builder()\n      \
                   .commandLine(commandLine)\n      ?.run()\n    helper()\n    \
                   def r = 0..size()\n    module('a') tries('1')\n    a(); b()\n  }\n}\n";
        let f = extract(src);
        let r = |n: &str| f.references.iter().find(|r| r.name == n).unwrap();
        assert_eq!(r("commandLine").receiver_hint, "Builder");
        assert!(r("commandLine").typed_receiver);
        assert!(!r("helper").dot_call);
        assert!(!r("size").dot_call);
        assert!(!r("module").dot_call);
        assert!(r("tries").dot_call);
        assert!(!r("b").dot_call);
        // Each link of a chain is its own site, on its own line.
        let f = extract("def f(rule) {\n  rule.reset()\n    .with(1)\n    .with(2)\n}\n");
        let sites: Vec<u32> = f
            .references
            .iter()
            .filter(|r| r.name == "with")
            .map(|r| r.site_line)
            .collect();
        assert_eq!(sites, vec![4, 3]);
    }

    fn defs(f: &FileFacts) -> Vec<String> {
        f.definitions
            .iter()
            .map(|d| d.qualified_name.clone())
            .collect()
    }

    #[test]
    fn imports_plain_static_aliased_and_wildcard() {
        let f = extract(
            "import com.example.Service\nimport static java.lang.Math.max\n\
             import a.b.C as D\nimport static a.b.U.*\nimport x.y.*\nclass C { void f() {} }\n",
        );
        let got: Vec<(&str, &str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("import", "com.example.Service", "Service"),
                ("from-import", "java.lang.Math.max", "max"),
                ("import", "a.b.C", "D"),
                ("from-import", "a.b.U", "*"),
                ("import", "x.y", "y"),
            ]
        );
    }

    #[test]
    fn a_closure_body_still_yields_its_calls() {
        // Gradle build scripts are mostly closures; missing calls inside
        // them would empty the graph for `.gradle` files.
        let f = extract(
            "class C {\n  void f() {\n    items.each { helper(it) }\n  }\n}\n\
             dependencies {\n  implementation 'a:b:1'\n}\n",
        );
        let names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        for n in ["each", "helper", "dependencies", "implementation"] {
            assert!(names.contains(&n), "{n}: {names:?}");
        }
    }

    #[test]
    fn script_functions_are_free_functions() {
        let f = extract("def helper(x) { return x }\nvoid other() { }\nhelper(1)\n");
        let got: Vec<(&str, DefVariant)> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.variant))
            .collect();
        assert_eq!(
            got,
            vec![
                ("helper", DefVariant::FreeFunction),
                ("other", DefVariant::FreeFunction),
            ]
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
        let f = extract("class Broken {\n  void f( {\n");
        let _ = defs(&f);
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: interface and `abstract` methods are declarations.
    #[test]
    fn bodiless_interface_and_abstract_methods_are_tagged_abstract() {
        let f = extract(
            "interface I { int a() }\nabstract class K { abstract int b()\n int c() { 1 }\n native int d() }\n",
        );
        assert_eq!(abstract_tags(&f, "I.a"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.b"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.c"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.d"), vec![false]);
        let f = extract("class S { static int s() { 1 } }\n");
        let variants: Vec<DefVariant> = f.definitions.iter().map(|d| d.variant).collect();
        assert_eq!(variants, vec![DefVariant::StaticMethod]);
    }

    // WS22 (WS21 carry-over): constructors are callables named after
    // their class; `new` and `this(…)`/`super(…)` call them.
    #[test]
    fn constructors_and_constructions_are_recorded() {
        let f = extract(
            "class B { B(int n) { } }\nclass C extends B {\n  C(int x) { super(x) }\n  C() { this(1) }\n}\n\
             class P { P() { super() } }\nclass M { void run() { new C(1); new java.util.ArrayList<String>() } }\n",
        );
        let ctors: Vec<&str> = f
            .definitions
            .iter()
            .filter(|d| d.variant == DefVariant::Constructor)
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(ctors, vec!["B.B", "C.C", "C.C", "P.P"]);
        let refs: Vec<(&str, &str, Option<u32>, bool)> = f
            .references
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.arity,
                    r.typed_receiver,
                )
            })
            .collect();
        assert!(refs.contains(&("B", "super", Some(1), false)), "{refs:?}");
        assert!(refs.contains(&("C", "", Some(1), false)), "{refs:?}");
        assert!(refs.contains(&("C", "C", Some(1), true)), "{refs:?}");
        assert!(
            refs.contains(&("ArrayList", "java.util.ArrayList", Some(0), true)),
            "{refs:?}"
        );
        // Near miss: `super()` in a class with no superclass calls nothing
        // in the tree, and is no call of a method named `super` either.
        assert!(
            !refs
                .iter()
                .any(|r| (r.1 == "super" && r.0 != "B") || r.0 == "super"),
            "{refs:?}"
        );
    }

    /// (qualified name, variant) of every definition the walker records
    /// (generated members excluded).
    fn variants(f: &FileFacts) -> Vec<(&str, DefVariant)> {
        f.definitions
            .iter()
            .filter(|d| !d.attributes.iter().any(|a| a.starts_with("derive:")))
            .map(|d| (d.qualified_name.as_str(), d.variant))
            .collect()
    }

    /// dekobon-tree-sitter-groovy #91: a member with modifiers or
    /// annotations and no return type (`public m() { … }`, `private static
    /// n() { … }`, `@A p(x) { … }`) parses as a `constructor_declaration`.
    /// Groovy makes it a method unless it is named after its class
    /// (Apache's `AstBuilder`), and so does the plugin: an instance method,
    /// or a static one with `static`, with the method's attributes,
    /// signature and arity.
    #[test]
    fn untyped_members_with_modifiers_are_methods() {
        let f = extract(
            "class Foo {\n\
             \x20 public m() { n() }\n\
             \x20 private static n() { 1 }\n\
             \x20 def o() { m() }\n\
             \x20 @Deprecated p(x) { x }\n\
             \x20 @Override public String toString() { 'x' }\n\
             \x20 @Override public equals(Object other) { false }\n\
             \x20 final q() { 2 }\n\
             \x20 synchronized r(a, b) { 3 }\n\
             \x20 protected <T> s(T t) { t }\n\
             }\n",
        );
        assert_eq!(
            variants(&f),
            vec![
                ("Foo.m", DefVariant::InherentMethod),
                ("Foo.n", DefVariant::StaticMethod),
                ("Foo.o", DefVariant::InherentMethod),
                ("Foo.p", DefVariant::InherentMethod),
                ("Foo.toString", DefVariant::InherentMethod),
                ("Foo.equals", DefVariant::InherentMethod),
                ("Foo.q", DefVariant::InherentMethod),
                ("Foo.r", DefVariant::InherentMethod),
                ("Foo.s", DefVariant::InherentMethod),
            ]
        );
        let def = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .unwrap()
        };
        assert!(def("Foo.p").attributes.iter().any(|a| a == "@Deprecated"));
        assert!(
            def("Foo.equals")
                .attributes
                .iter()
                .any(|a| a == "@Override")
        );
        assert_eq!(def("Foo.r").signature_hint, "synchronized r(a, b)");
        assert!(def("Foo.m").attributes.iter().all(|a| a != "abstract"));
        // The calls inside them are still read.
        let calls: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(calls, vec!["n", "m"]);
    }

    /// The constructors Groovy declares: a member with no return type
    /// named after its class, enum or record, `def` included (a modifier,
    /// not a type), overloaded or not, in a nested or inner class too
    /// (named after that class). A member named after an enclosing class
    /// other than its own, any member of an anonymous class, interface or
    /// trait, and a script's untyped functions are methods.
    #[test]
    fn constructors_are_the_members_named_after_their_type() {
        let f = extract(
            "class Outer {\n\
             \x20 Outer() { }\n\
             \x20 public Outer(int a) { this() }\n\
             \x20 def Outer(String s) { this(1) }\n\
             \x20 @Inject protected Outer(List l) { }\n\
             \x20 class Inner {\n\
             \x20   public Inner() { }\n\
             \x20   public Inner(int a) { this() }\n\
             \x20   public Outer() { }\n\
             \x20   public im() { }\n\
             \x20 }\n\
             \x20 static class Nested { protected Nested(int x) { } ; protected nm() { } }\n\
             \x20 void run() { new Object() { public helper() { } ; public Object() { } } }\n\
             }\n\
             enum E { A, B; private E() { } ; public em() { 1 } ; static es() { 2 } }\n\
             record R(int x) { public rm() { 1 } ; R(String s) { this(1) } }\n\
             trait T { public tm() { 1 } }\n\
             interface I { public I() { } }\n",
        );
        let got = variants(&f);
        let ctor = DefVariant::Constructor;
        let method = DefVariant::InherentMethod;
        assert_eq!(
            got,
            vec![
                ("Outer.Outer", ctor),
                ("Outer.Outer", ctor),
                ("Outer.Outer", ctor),
                ("Outer.Outer", ctor),
                ("Outer.Inner.Inner", ctor),
                ("Outer.Inner.Inner", ctor),
                ("Outer.Inner.Outer", method),
                ("Outer.Inner.im", method),
                ("Outer.Nested.Nested", ctor),
                ("Outer.Nested.nm", method),
                ("Outer.run", method),
                ("Outer.helper", method),
                ("Outer.Object", method),
                ("E.E", ctor),
                ("E.em", method),
                ("E.es", DefVariant::StaticMethod),
                ("R.rm", method),
                ("R.R", ctor),
                ("T.tm", method),
                ("I.I", method),
            ]
        );
        // `this(…)` in each constructor delegates to its own class's.
        let delegations: Vec<(&str, u32)> = f
            .references
            .iter()
            .filter(|r| r.not_def.is_some())
            .map(|r| (r.name.as_str(), r.site_line))
            .collect();
        assert_eq!(
            delegations,
            vec![("Outer", 3), ("Outer", 4), ("Inner", 8), ("R", 16)]
        );
    }

    /// Near miss: `this(…)` in a method the grammar read as a constructor
    /// calls the object (`this.call(…)`), never a constructor, so it
    /// records no delegation; nor does `super(…)` there.
    #[test]
    fn this_call_in_an_untyped_method_is_no_delegation() {
        let f = extract(
            "class B { B(int n) { } }\n\
             class C extends B {\n\
             \x20 C() { super(1) }\n\
             \x20 public m() { this(1) }\n\
             \x20 private n() { super(2) }\n\
             }\n",
        );
        let refs: Vec<(&str, &str, u32)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.site_line))
            .collect();
        assert_eq!(refs, vec![("B", "super", 3)]);
        assert_eq!(
            variants(&f),
            vec![
                ("B.B", DefVariant::Constructor),
                ("C.C", DefVariant::Constructor),
                ("C.m", DefVariant::InherentMethod),
                ("C.n", DefVariant::InherentMethod),
            ]
        );
    }

    /// A script's untyped functions with modifiers (`public m() { … }`,
    /// which the grammar reads as methods there) are free functions.
    #[test]
    fn script_functions_with_modifiers_are_free_functions() {
        let f = extract("public m() { n() }\nprivate static n() { 1 }\nm()\n");
        assert_eq!(
            variants(&f),
            vec![
                ("m", DefVariant::FreeFunction),
                ("n", DefVariant::FreeFunction),
            ]
        );
    }

    /// `def t = make()` and an untyped field record the bare call's
    /// result; a call through a receiver does not, and a local's written
    /// type is its type. The
    /// typed field is recorded as the declared type of `this.c` in each
    /// method of the class instead (issue #18), the `<instance-init>` of
    /// `a`, `b` and `c` included.
    #[test]
    fn call_results_type_their_locals() {
        let f = extract(
            "class C {\n  def a = make()\n  private b = build()\n  Foo c = other()\n  \
             void f() { def t = tool(); String s = name(); def u = x.y() }\n}\n",
        );
        let fields: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|l| l.var_name.starts_with("this."))
            .map(|l| (l.var_name.as_str(), l.type_name.as_str()))
            .collect();
        assert_eq!(fields, vec![("this.c", "Foo"), ("this.c", "Foo")]);
        let got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|l| !l.var_name.starts_with("this."))
            .map(|l| (l.var_name.as_str(), l.type_name.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("a", "make()"),
                ("b", "build()"),
                ("t", "tool()"),
                ("s", "String")
            ]
        );
    }
}
