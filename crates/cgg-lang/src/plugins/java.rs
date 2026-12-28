//! Java plugin — full callable extraction.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct JavaPlugin;

impl LanguagePlugin for JavaPlugin {
    fn id(&self) -> &'static str {
        "java"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".java", ".jsp", ".jspf", ".jspx", ".tag", ".tagx"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            unreachable: true,
            visibility: true,
            attributes: true,
            impls: true,
            value_refs: true,
            dyn_uses: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_java::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = extract_java_like("java", ctx, file, path, tree, source);
        let java = super::java_facts::read(tree, source, &facts.definitions);
        facts.java = Some(Box::new(java));
        facts
    }
}

/// The Java walker over a tree of `language` (Java, or Apex, whose
/// grammar has Java's shape).
pub(super) fn extract_java_like(
    language: &'static str,
    ctx: &crate::ExtractCtx<'_>,
    file: FileId,
    path: &Path,
    tree: &Tree,
    source: &[u8],
) -> FileFacts {
    {
        let mut facts = FileFacts::new(file, path.to_path_buf(), language);
        let mut w = JavaWalker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            bases: Vec::new(),
            sharing: Vec::new(),
            controllers: Vec::new(),
            string_constants: Vec::new(),
        };
        w.walk(tree.root_node());
        // Members Lombok and the compiler generate (accessors, builders,
        // a record's accessors): call targets the source never writes.
        super::java_lombok::synthesize(
            tree.root_node(),
            source,
            &mut facts,
            ctx.lombok(),
        );
        let mut out = facts;
        if ctx.deadcode_signals {
            out.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::JAVA);
        }
        if ctx.deadcode_signals {
            out.dyn_uses = super::dynuse::extract(tree, source, language);
        }
        out
    }
}

struct JavaWalker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Base types of the enclosing class, innermost last. A method
    /// carries its owner's supertypes because the framework rule marks a
    /// callable, and only the class declares the contract.
    bases: Vec<Vec<String>>,
    /// Apex: the enclosing class's sharing mode (`with`, `without`,
    /// `inherited`, `unspecified`), innermost last.
    sharing: Vec<&'static str>,
    /// Spring: whether the enclosing class is a view `@Controller`
    /// (returned strings are view names) and whether it is any web
    /// controller (its throws reach exception handlers), innermost last.
    controllers: Vec<(bool, bool)>,
    /// `static final String NAME = "literal";` of the enclosing classes,
    /// innermost last: a controller often returns a view-name constant.
    string_constants: Vec<std::collections::HashMap<String, String>>,
}

impl<'a> JavaWalker<'a> {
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
        match node.kind() {
            "package_declaration" => {
                if let Some(name) = node.child_by_field_name("name").or_else(|| {
                    node.children(&mut node.walk()).find(|c| {
                        c.kind() == "scoped_identifier" || c.kind() == "identifier"
                    })
                }) {
                    let pkg = self.text(name).replace(';', "").trim().to_string();
                    if !pkg.is_empty() && !self.facts.packages.contains(&pkg) {
                        self.facts.packages.push(pkg.clone());
                    }
                    self.scope.push(pkg);
                }
                return;
            }
            "import_declaration" => {
                self.record_import(node);
                return;
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let bases = super::attrs::base_types(node, self.source);
                if !name.is_empty() {
                    // Every class, bodiless ones included, so an
                    // inheritance chain does not end at a class with no
                    // methods — and so a chain that finds nothing proves
                    // the member lives outside the tree (`super.m()`).
                    self.facts.classes.push(cgg_core::ClassDecl {
                        class_qn: self.qn(&name),
                        base_types: bases.clone(),
                        line: (node.start_position().row as u32) + 1,
                    });
                    super::record_class_annotations(self.facts, node, self.source, &name);
                    self.scope.push(name);
                    self.bases.push(bases);
                    self.sharing.push(apex_sharing(node));
                    let controller = spring_controller(node, self.source);
                    if controller.2 {
                        // A `@ControllerAdvice`: its `@ExceptionHandler`s
                        // receive every controller's throws.
                        let qn = self.scope.join(".");
                        self.facts.view_refs.push(cgg_core::ViewRef {
                            kind: "advice".into(),
                            name: qn,
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                            detail: String::new(),
                        });
                    }
                    self.controllers.push((controller.0, controller.1));
                    self.string_constants
                        .push(string_constants(node, self.source));
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    if matches!(self.facts.language.as_str(), "java" | "apex")
                        && let Some(body) = node.child_by_field_name("body")
                    {
                        let breakers = super::initializer_breakers(
                            body,
                            &[
                                "field_declaration",
                                "constant_declaration",
                                "method_declaration",
                                "constructor_declaration",
                                "compact_constructor_declaration",
                                "static_initializer",
                                "block",
                                "enum_constant",
                            ],
                            &["enum_body_declarations"],
                            |_| false,
                        );
                        let (s, i) = (
                            self.qn(cgg_core::STATIC_INITIALIZER_NAME),
                            self.qn(cgg_core::INSTANCE_INITIALIZER_NAME),
                        );
                        super::merge_class_initializers(
                            self.facts,
                            first_def,
                            [&s, &i],
                            &breakers,
                        );
                    }
                    self.record_member_fields(node, first_def);
                    self.string_constants.pop();
                    self.controllers.pop();
                    self.sharing.pop();
                    self.bases.pop();
                    self.scope.pop();
                } else {
                    self.bases.push(bases);
                    self.walk_children(node);
                    self.bases.pop();
                }
                return;
            }
            "method_declaration" => {
                self.record_method(node);
                self.walk_children(node);
                return;
            }
            // Apex `trigger T on Account (before insert, …) { … }`: a
            // callable the platform runs on the object's data events,
            // carrying `trigger:<object>(<events>)`.
            "trigger_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    let object = node
                        .child_by_field_name("object")
                        .map(|n| self.text(n).to_string())
                        .unwrap_or_default();
                    let mut c = node.walk();
                    let events: Vec<String> = node
                        .children_by_field_name("events", &mut c)
                        .filter(|e| e.is_named())
                        .map(|e| self.text(e).trim().to_string())
                        .collect();
                    let at = self.facts.definitions.len();
                    self.record_def(node, &name, DefVariant::FreeFunction);
                    if let Some(d) = self.facts.definitions.get_mut(at) {
                        d.attributes
                            .push(format!("trigger:{object}({})", events.join(", ")));
                    }
                }
                self.walk_children(node);
                return;
            }
            // `static { … }` and an instance `{ … }` block: code the JVM
            // runs when the class loads or with every constructor. Named
            // `<clinit>` (the JVM's own name) and `<instance-init>`, so the
            // calls inside have a caller and the block is a root.
            "static_initializer" => {
                self.record_initializer(node, cgg_core::STATIC_INITIALIZER_NAME);
                self.walk_children(node);
                return;
            }
            // Only a named class's: an anonymous class's initializer
            // (`new Task<>() {{ task.cancel(); }}`) runs inside the method
            // that creates it, whose locals its calls are typed by.
            "block"
                if node.parent().is_some_and(|p| {
                    p.kind() == "class_body"
                        && p.parent()
                            .is_some_and(|c| c.kind() != "object_creation_expression")
                }) =>
            {
                self.record_initializer(node, cgg_core::INSTANCE_INITIALIZER_NAME);
                self.walk_children(node);
                return;
            }
            "constructor_declaration" => {
                let name = node
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    self.record_def(node, &name, DefVariant::Constructor);
                }
                self.walk_children(node);
                return;
            }
            // Apex `Integer size { get { … } set { … } }`: code of its own.
            // One without a body (`get;`) holds none.
            "accessor_declaration" if node.child_by_field_name("body").is_some() => {
                self.record_accessor(node);
                self.walk_children(node);
                return;
            }
            // `this(…)` / `super(…)` as a constructor's first statement.
            "explicit_constructor_invocation" => {
                self.record_constructor_delegation(node);
                self.walk_children(node);
                return;
            }
            "method_invocation" => {
                self.record_call(node);
                // `mav.setViewName("x")`.
                if self.in_view_controller()
                    && node
                        .child_by_field_name("name")
                        .is_some_and(|n| self.text(n) == "setViewName")
                {
                    self.record_view_arg(node);
                }
                self.walk_children(node);
                return;
            }
            // `return "vets/vetList";` in a view controller.
            "return_statement" if self.in_view_controller() => {
                match node.named_child(0) {
                    Some(s) if s.kind() == "string_literal" => self.record_view(s),
                    // `return VIEWS_OWNER_FORM;`: a constant of the class.
                    Some(id) if id.kind() == "identifier" => {
                        let name = self.text(id).to_string();
                        if let Some(view) = self
                            .string_constants
                            .iter()
                            .rev()
                            .find_map(|m| m.get(&name).cloned())
                        {
                            self.record_view_name(view, id);
                        }
                    }
                    _ => {}
                }
                self.walk_children(node);
                return;
            }
            // `RED { @Override int parse() {…} }`: the body is an anonymous
            // subclass of the enum.
            "enum_constant" if node.child_by_field_name("body").is_some() => {
                match self.scope.last().cloned() {
                    Some(e) => {
                        self.bases.push(vec![e]);
                        self.walk_children(node);
                        self.bases.pop();
                    }
                    None => self.walk_children(node),
                }
                return;
            }
            // `throw new IllegalStateException(…)` in a web controller.
            "throw_statement" if self.controllers.last().is_some_and(|c| c.1) => {
                if let Some(t) = node
                    .named_child(0)
                    .filter(|n| n.kind() == "object_creation_expression")
                    .and_then(|n| n.child_by_field_name("type"))
                {
                    let ty = self.text(t);
                    let ty = ty.split('<').next().unwrap_or(ty);
                    let name = ty.rsplit('.').next().unwrap_or(ty).to_string();
                    self.facts.view_refs.push(cgg_core::ViewRef {
                        kind: "throw".into(),
                        name,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        detail: String::new(),
                    });
                }
                self.walk_children(node);
                return;
            }
            // `this::m`, `Type::m`, `Type::new`, `super::m`: a method
            // named as a value. Only when the run keeps reference sites.
            "method_reference" if self.ctx.reference_sites => {
                self.record_method_reference(node);
                self.walk_children(node);
                return;
            }
            // A class field types its name like a local: `private final
            // Svc svc;` makes `svc.run()` a call of `Svc.run` (issue #18).
            // An interface's fields are `constant_declaration`s, implicitly
            // `static final`.
            "local_variable_declaration"
            | "field_declaration"
            | "constant_declaration" => {
                self.record_local_type(node);
                // `static final Reg R = Reg.register("x", (o, x) -> o.m(x));`
                // runs when the class loads (an instance field's initializer
                // with every constructor): its calls, the lambda's
                // included, belong to the class's `<clinit>` /
                // `<instance-init>`, as a `static { … }` block's do. Not an
                // anonymous class's field, whose initializer runs inside
                // the method creating it.
                if matches!(node.kind(), "field_declaration" | "constant_declaration")
                    && matches!(self.facts.language.as_str(), "java" | "apex")
                    && field_initializer_calls(node)
                    && node.parent().is_some_and(|p| {
                        matches!(
                            p.kind(),
                            "class_body" | "interface_body" | "enum_body_declarations"
                        ) && p
                            .parent()
                            .is_some_and(|c| c.kind() != "object_creation_expression")
                    })
                {
                    let static_field = has_modifier(node, "static")
                        || node.kind() == "constant_declaration"
                        || node.parent().is_some_and(|p| p.kind() == "interface_body");
                    self.record_initializer(
                        node,
                        if static_field {
                            cgg_core::STATIC_INITIALIZER_NAME
                        } else {
                            cgg_core::INSTANCE_INITIALIZER_NAME
                        },
                    );
                }
                self.walk_children(node);
                return;
            }
            "enhanced_for_statement"
            | "catch_formal_parameter"
            | "resource"
            | "instanceof_expression"
            | "type_pattern"
            | "record_pattern_component" => {
                self.record_bound_type(node);
                self.walk_children(node);
                return;
            }
            // A lambda's typed parameter; a method's are read from its
            // signature.
            "formal_parameter"
                if node
                    .parent()
                    .and_then(|p| p.parent())
                    .is_some_and(|p| p.kind() == "lambda_expression") =>
            {
                self.record_bound_type(node);
            }
            "provides_module_directive" => {
                // `provides Iface with Impl, Other;` in module-info.java:
                // ServiceLoader constructs each provider through its
                // no-argument constructor, as `import a.Impl; … new Impl()`
                // would, so it is read as that import and that call.
                let mut c = node.walk();
                let mut after_with = false;
                for p in node.children(&mut c) {
                    if p.kind() == "with" {
                        after_with = true;
                        continue;
                    }
                    if !after_with
                        || !matches!(p.kind(), "identifier" | "scoped_identifier")
                    {
                        continue;
                    }
                    let path = self.text(p).split_whitespace().collect::<String>();
                    let name = path.rsplit('.').next().unwrap_or("").to_string();
                    if name.is_empty() {
                        continue;
                    }
                    if path.contains('.') {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "import".into(),
                            path: path.clone(),
                            alias: name.clone(),
                            site_line: (p.start_position().row as u32) + 1,
                            site_byte: p.start_byte() as u32,
                        });
                    }
                    self.facts.references.push(RefRecord {
                        name,
                        receiver_hint: String::new(),
                        site_line: (p.start_position().row as u32) + 1,
                        site_byte: p.start_byte() as u32,
                        arity: Some(0),
                        constructs: true,
                        ..Default::default()
                    });
                }
                return;
            }
            "object_creation_expression" => {
                // `new ModelAndView("x", …)` in a view controller.
                if self.in_view_controller()
                    && node
                        .child_by_field_name("type")
                        .is_some_and(|t| self.text(t).ends_with("ModelAndView"))
                {
                    self.record_view_arg(node);
                }
                // new Foo(...)
                if let Some(t) = node.child_by_field_name("type") {
                    let name = self.type_without_args(t);
                    if !name.is_empty() {
                        self.facts.references.push(RefRecord {
                            name,
                            receiver_hint: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                            arity: node
                                .child_by_field_name("arguments")
                                .map(super::arg_count),
                            // `outer.new Inner()`: a member class of
                            // `outer`'s type, not one in scope here.
                            constructs: true,
                            dot_call: node.child(0).is_some_and(|c| c.kind() != "new"),
                            ..Default::default()
                        });
                    }
                }
                // `new Base() { @Override void m() { super.m(); } }`: the
                // body's methods belong to an anonymous subclass of `Base`,
                // so `Base` — not the enclosing class's bases — is what
                // they override and what their `super` names. Their
                // qualified names stay under the enclosing class.
                let anon_base = node
                    .children(&mut node.walk())
                    .any(|c| c.kind() == "class_body")
                    .then(|| node.child_by_field_name("type"))
                    .flatten()
                    .map(|t| self.type_without_args(t))
                    .filter(|t| !t.is_empty());
                match anon_base {
                    Some(b) => {
                        self.bases.push(vec![b]);
                        self.walk_children(node);
                        self.bases.pop();
                    }
                    None => self.walk_children(node),
                }
                return;
            }
            _ => {}
        }
        self.walk_children(node);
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

    fn in_view_controller(&self) -> bool {
        self.facts.language == "java" && self.controllers.last().is_some_and(|c| c.0)
    }

    /// A view name written as a string literal (`"vets/vetList"`), not a
    /// redirect or forward.
    fn record_view(&mut self, lit: Node) {
        let name = self.text(lit).trim_matches('"').to_string();
        self.record_view_name(name, lit);
    }

    fn record_view_name(&mut self, name: String, lit: Node) {
        if name.is_empty() || name.contains(':') || name.contains(' ') {
            return;
        }
        self.facts.view_refs.push(cgg_core::ViewRef {
            kind: "view".into(),
            name,
            site_line: (lit.start_position().row as u32) + 1,
            site_byte: lit.start_byte() as u32,
            detail: String::new(),
        });
    }

    /// The first argument of a call or construction, when a literal view name.
    fn record_view_arg(&mut self, node: Node) {
        if let Some(first) = node
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
            .filter(|n| n.kind() == "string_literal")
        {
            self.record_view(first);
        }
    }

    fn record_constructor_delegation(&mut self, node: Node) {
        if let Some(r) = constructor_delegation(node, self.source) {
            self.facts.references.push(r);
        }
    }

    fn record_method(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        // The `static` keyword token among the modifiers — not the text,
        // which an annotation argument (`@SuppressWarnings("static-access")`)
        // or name (`@StaticResource`) also contains.
        let is_static = has_modifier(node, "static");
        let variant = if is_static {
            DefVariant::StaticMethod
        } else {
            DefVariant::InherentMethod
        };
        let from = self.facts.definitions.len();
        self.record_def(node, &simple, variant);
        // An interface method without a `default` body, or an `abstract`
        // one: a declaration. A `native` method's body is out of tree,
        // not absent.
        super::attrs::mark_abstract_from(
            &mut self.facts.definitions,
            from,
            node.child_by_field_name("body").is_none() && !has_native_modifier(node),
        );
    }

    /// The accessor `get` or `set` of an Apex property, named after it
    /// (`A.size.get`): no call by name reaches it. Its access is the
    /// property's unless it has its own.
    fn record_accessor(&mut self, node: Node) {
        let property = node.parent().and_then(|list| list.parent());
        let (Some(property), Some(kind)) =
            (property, node.child_by_field_name("accessor"))
        else {
            return;
        };
        let Some(name) = property
            .child_by_field_name("declarator")
            .and_then(|d| d.child_by_field_name("name"))
        else {
            return;
        };
        let name = format!(
            "{}.{}",
            self.text(name),
            self.text(kind).to_ascii_lowercase()
        );
        let at = self.facts.definitions.len();
        self.record_def(node, &name, DefVariant::Property);
        let own = node
            .children(&mut node.walk())
            .any(|c| c.kind() == "modifiers");
        if let Some(d) = self.facts.definitions.get_mut(at)
            && !own
        {
            d.vis = apex_vis(property);
        }
    }

    /// An initializer block, signed by its line so two blocks of one class
    /// stay two callables.
    fn record_initializer(&mut self, node: Node, name: &str) {
        let at = self.facts.definitions.len();
        let variant = if name == cgg_core::STATIC_INITIALIZER_NAME {
            DefVariant::StaticMethod
        } else {
            DefVariant::InherentMethod
        };
        self.record_def(node, name, variant);
        if let Some(d) = self.facts.definitions.get_mut(at) {
            d.signature_hint = format!("{name} at line {}", d.start_line);
            // A field's annotations (`@Inject`) are the field's, never
            // the initializer's.
            if node.kind() == "field_declaration" {
                d.attributes.clear();
            }
        }
    }

    fn record_def(&mut self, node: Node, simple: &str, variant: DefVariant) {
        let qn = self.qn(simple);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: simple.to_string(),
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis: if self.facts.language == "apex" {
                apex_vis(node)
            } else {
                java_vis(node)
            },
            // Verbatim: `@GetMapping("/users")` keeps its route, which
            // `attribute_key` would discard and an entry node needs.
            attributes: {
                let mut a = super::attrs::collect(node, self.source);
                if self.facts.language == "apex" {
                    // `webservice` is a modifier, not an annotation; the
                    // class's sharing mode is the method's authorization
                    // context.
                    if has_modifier(node, "webservice") {
                        a.push("webservice".to_string());
                    }
                    // What `@IsTest` replaced.
                    if has_modifier(node, "testMethod") {
                        a.push("testMethod".to_string());
                    }
                    if let Some(s) = self.sharing.last() {
                        a.push(format!("sharing:{s}"));
                    }
                }
                // `native` is a modifier, not an annotation, so
                // `attrs::collect` never sees it — which left the JNI
                // family in `classify_ffi` unreachable from Java source
                // even though the docs promise JNI is detected. It is
                // the declaration that says "the body is out of tree".
                if has_native_modifier(node) {
                    a.push("native".to_string());
                }
                a
            },
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    fn record_import(&mut self, node: Node) {
        // Get the full import path from the scoped_identifier child.
        let ident_node = node
            .children(&mut node.walk())
            .find(|c| c.kind() == "scoped_identifier" || c.kind() == "identifier");
        let Some(ident_node) = ident_node else { return };
        let path = self.text(ident_node).to_string();
        if path.is_empty() {
            return;
        }

        // `import static …`: the keyword token, not a substring of the path.
        let is_static = node
            .children(&mut node.walk())
            .any(|c| c.kind() == "static");

        if is_static {
            // `import static a.b.C.*;` imports every static member of `C`:
            // recorded as `*`, not as the class name, so the resolver can
            // tell it from `import static a.b.C.m;`.
            let wildcard = node
                .children(&mut node.walk())
                .any(|c| c.kind() == "asterisk");
            let alias = if wildcard {
                "*".to_string()
            } else {
                path.rsplit('.').next().unwrap_or("").to_string()
            };
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "from-import".into(),
                path,
                alias,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        } else {
            if node
                .children(&mut node.walk())
                .any(|c| c.kind() == "asterisk")
            {
                self.facts.star_imports.push(path.clone());
            }
            let alias = path.rsplit('.').next().unwrap_or("").to_string();
            self.facts.imports.push(ImportRecord {
                scope: None,
                kind: "import".into(),
                path,
                alias,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
            });
        }
    }

    fn record_call(&mut self, node: Node) {
        let name = node
            .child_by_field_name("name")
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();
        let obj = node.child_by_field_name("object");
        let recv = obj.map(|n| self.text(n).to_string()).unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let context = if recv.is_empty() {
            name.clone()
        } else {
            format!("{recv}.{name}")
        };
        // `(f).m()`, `((Foo) o).m()`, `new Foo().m()`: the value or the
        // type the receiver's shape stands for (`crate::receiver`).
        let (recv, typed_receiver) = match obj {
            Some(o) => {
                let lang = self.facts.language.clone();
                let p = crate::receiver::peel(&lang, o, self.source);
                match p.type_name() {
                    Some(t) => (t, true),
                    None => (self.text(p.node).to_string(), false),
                }
            }
            None => (recv, false),
        };
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            arity: node.child_by_field_name("arguments").map(super::arg_count),
            ..Default::default()
        });
        // Shape B/C: a handler passed in argument position. Inert unless
        // a detected framework's rule names this call.
        let extra = super::registrar::capture(&self.ctx, node, self.source, &context);
        extra.into_facts(self.facts);
        self.record_user_handlers(node, &context);
    }

    /// `bus.on("message", m -> f(m))` where a user rule registers `on`:
    /// each lambda is minted as the `handler_at_<line>` the rule enters. A
    /// built-in rule's lambda stays part of its enclosing method, which is
    /// what those rules enter (`bridges::socketio`).
    fn record_user_handlers(&mut self, node: Node, context: &str) {
        if !self.ctx.is_user_registrar(context) {
            return;
        }
        let route = super::registrar::route_of(node, self.source);
        for closure in super::registrar::inline_closures(node) {
            let line = (closure.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            self.facts.definitions.push(cgg_core::DefRecord {
                simple_name: simple.clone(),
                qualified_name: self.qn(&simple),
                variant: cgg_core::DefVariant::NamedClosure,
                start_line: line,
                end_line: (closure.end_position().row as u32) + 1,
                start_byte: closure.start_byte() as u32,
                end_byte: closure.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(closure)),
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

    /// A method reference names a method without calling it. It is
    /// recorded the way the call it stands for is — `this::m` as `m`
    /// through `this`, `h::consume` through the variable `h`, `Type::new`
    /// as `new Type()` — and marked [`RefRecord::value_ref`] so whatever
    /// it resolves to is a reference edge, not a call.
    ///
    /// The site is the method name's own byte (the `new` token for a
    /// constructor reference), which no call expression starts at, so the
    /// reference never shares a site with a call in the same expression.
    fn record_method_reference(&mut self, node: Node) {
        let mut c = node.walk();
        let children: Vec<Node> = node.children(&mut c).collect();
        let Some(recv_node) = children
            .iter()
            .copied()
            .find(|n| n.is_named() && n.kind() != "type_arguments")
        else {
            return;
        };
        let site_line = (node.start_position().row as u32) + 1;
        if let Some(new_tok) =
            children.iter().find(|n| !n.is_named() && n.kind() == "new")
        {
            // `int[]::new` constructs an array: no callable.
            if recv_node.kind() == "array_type" {
                return;
            }
            let ty = self.text(recv_node);
            let ty = ty.split('<').next().unwrap_or("").trim().to_string();
            if ty.is_empty() {
                return;
            }
            self.facts.references.push(RefRecord {
                name: ty,
                constructs: true,
                site_line,
                site_byte: new_tok.start_byte() as u32,
                value_ref: true,
                ..Default::default()
            });
            return;
        }
        let Some(name_node) = children
            .iter()
            .rev()
            .copied()
            .find(|n| n.is_named() && n.kind() == "identifier")
        else {
            return;
        };
        if name_node.id() == recv_node.id() {
            return;
        }
        let recv = if recv_node.kind() == "super" {
            "super".to_string()
        } else {
            self.text(recv_node).to_string()
        };
        self.facts.references.push(RefRecord {
            name: self.text(name_node).to_string(),
            receiver_hint: recv,
            site_line,
            site_byte: name_node.start_byte() as u32,
            value_ref: true,
            ..Default::default()
        });
    }

    /// `private Repo repo;` in the body of the class `node`: each typed
    /// field, as a `this.<name>` local type of each of the class's own
    /// methods (see `super::record_member_fields`), so `this.repo.find()`
    /// and a bare `repo.find()` no local or parameter of the method binds
    /// are typed by the field of the calling class, not by a same-named
    /// local of another method.
    fn record_member_fields(&mut self, node: Node, first_def: usize) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let header =
            std::str::from_utf8(&self.source[node.start_byte()..body.start_byte()])
                .unwrap_or("");
        let params = super::header_type_params(header);
        let mut fields: Vec<(String, String)> = Vec::new();
        let mut c = body.walk();
        for decl in body
            .named_children(&mut c)
            .filter(|n| n.kind() == "field_declaration")
        {
            let Some(ty) = decl
                .child_by_field_name("type")
                .and_then(|t| super::field_type("java", self.text(t), &params))
            else {
                continue;
            };
            let mut dc = decl.walk();
            for d in decl.children_by_field_name("declarator", &mut dc) {
                if let Some(n) = d.child_by_field_name("name") {
                    fields.push((self.text(n).to_string(), ty.clone()));
                }
            }
        }
        let owner = self.scope.join(".");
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

    /// A type as written without its type arguments: `new Box<>()` and
    /// `new Box<String>()` construct `Box`, the class's own name.
    /// Java only: Apex reads its generic collections (`new List<X>()`)
    /// as written.
    fn type_without_args(&self, t: Node) -> String {
        let t = if t.kind() == "generic_type" && self.facts.language == "java" {
            t.named_child(0).unwrap_or(t)
        } else {
            t
        };
        self.text(t).to_string()
    }

    /// The class a written type names, type arguments dropped: `Foo<T>` is
    /// `Foo`, `Map.Entry<K, V>` is `Map.Entry`, `com.x.Foo` keeps its
    /// path, so a nested or qualified type is that one class and not any
    /// class of its last name. `None` for an array, a primitive, `var`, a
    /// union (`catch (A | B e)`).
    fn declared_class(&self, t: Node) -> Option<String> {
        if !matches!(
            t.kind(),
            "type_identifier" | "generic_type" | "scoped_type_identifier"
        ) {
            return None;
        }
        let mut depth = 0usize;
        let mut name = String::new();
        for ch in self.text(t).chars() {
            match ch {
                '<' => depth += 1,
                '>' => depth = depth.saturating_sub(1),
                _ if depth == 0 && !ch.is_whitespace() => name.push(ch),
                _ => {}
            }
        }
        // An annotated segment (`java.lang.@Nullable String`) is left out.
        let last = name.rsplit('.').next().unwrap_or("");
        (last.starts_with(char::is_uppercase) && !name.contains('@')).then_some(name)
    }

    fn push_local_type(&mut self, name: Node, type_name: String, decl: Node) {
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: self.text(name).to_string(),
            type_name,
            scope_byte: decl.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// The variable a construct other than a declaration statement binds
    /// with a written type: `for (T x : xs)`, `catch (T e)`, `try (T r =
    /// …)`, `o instanceof T x`, `case T x`, a record pattern's `T x`, a
    /// lambda's `(T x) ->`.
    fn record_bound_type(&mut self, node: Node) {
        let mut c = node.walk();
        let named: Vec<Node> = node.named_children(&mut c).collect();
        let name = node
            .child_by_field_name("name")
            .or_else(|| {
                // The patterns' names carry no field.
                matches!(node.kind(), "type_pattern" | "record_pattern_component")
                    .then(|| named.iter().rev().find(|n| n.kind() == "identifier"))
                    .flatten()
                    .copied()
            })
            .filter(|n| n.kind() == "identifier");
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("right"))
            .or_else(|| {
                // `catch_type` names one class, or several (`A | B`).
                let t = named.iter().find(|n| n.kind() == "catch_type")?;
                (t.named_child_count() == 1).then(|| t.named_child(0))?
            })
            .or_else(|| {
                named
                    .iter()
                    .copied()
                    .find(|n| self.declared_class(*n).is_some())
            });
        if let (Some(name), Some(ty)) = (name, ty)
            && let Some(ty) = self.declared_class(ty)
            // `for (T x : xs)`: a type variable names no class.
            && !self.is_type_variable(node, &ty)
        {
            // A lambda's parameters are bound from its parameter list on.
            let decl = match (node.kind(), node.parent()) {
                ("formal_parameter", Some(list)) => list,
                _ => node,
            };
            self.push_local_type(name, ty, decl);
        }
    }

    /// Whether `name` is a type parameter of a method or class around
    /// `node`.
    fn is_type_variable(&self, node: Node, name: &str) -> bool {
        let mut at = node.parent();
        while let Some(n) = at {
            if let Some(params) = n.child_by_field_name("type_parameters") {
                let mut c = params.walk();
                if params
                    .named_children(&mut c)
                    .any(|p| p.named_child(0).is_some_and(|id| self.text(id) == name))
                {
                    return true;
                }
            }
            at = n.parent();
        }
        false
    }

    fn record_local_type(&mut self, node: Node) {
        // local_variable_declaration -> type + variable_declarator…
        // A local of a primitive or array type is recorded with no class,
        // so that no other `x` of the file types it.
        let written = node.child_by_field_name("type");
        let declared = written.and_then(|t| self.declared_class(t)).or_else(|| {
            (node.kind() == "local_variable_declaration"
                && written.is_some_and(|t| self.text(t) != "var"))
            .then(String::new)
        });
        let mut c = node.walk();
        let vars: Vec<Node> = node
            .children(&mut c)
            .filter(|c| c.kind() == "variable_declarator")
            .collect();
        for var in vars {
            self.record_declarator_type(node, var, declared.as_deref());
        }
    }

    fn record_declarator_type(&mut self, node: Node, var: Node, declared: Option<&str>) {
        let Some(name) = var
            .child_by_field_name("name")
            .filter(|n| !self.text(*n).is_empty())
        else {
            return;
        };
        // Explicit type first (`T x[]` is an array of them).
        if let Some(ty) = declared
            && var.child_by_field_name("dimensions").is_none()
        {
            self.push_local_type(name, ty.to_string(), node);
            return;
        }
        let Some(value) = var.child_by_field_name("value") else {
            return;
        };
        // Infer from `new Foo(...)` on RHS (covers `var x = new Foo()`)
        if value.kind() == "object_creation_expression" {
            if let Some(ty) = value
                .child_by_field_name("type")
                .and_then(|t| self.declared_class(t))
            {
                self.push_local_type(name, ty, node);
            }
            return;
        }
        // `var t = make()`: the bare call's result, recorded as `make()`
        // for type propagation to read the callee's declared return type.
        if value.kind() == "method_invocation"
            && value.child_by_field_name("object").is_none()
            && let Some(callee) = value.child_by_field_name("name")
        {
            let ty = format!("{}()", self.text(callee));
            self.push_local_type(name, ty, node);
        }
    }
}

/// Whether a field declaration's initializers call anything: a method,
/// a constructor, a lambda or method reference handed on.
fn field_initializer_calls(node: Node) -> bool {
    let mut c = node.walk();
    node.children_by_field_name("declarator", &mut c)
        .filter_map(|d| d.child_by_field_name("value"))
        .any(|v| {
            let mut stack = vec![v];
            while let Some(n) = stack.pop() {
                if matches!(
                    n.kind(),
                    "method_invocation"
                        | "object_creation_expression"
                        | "lambda_expression"
                        | "method_reference"
                ) {
                    return true;
                }
                let mut k = n.walk();
                stack.extend(n.named_children(&mut k));
            }
            false
        })
}

/// Does this declaration's `modifiers` node carry the keyword token
/// `kw` (`native`, `public`, …)?
///
/// Matched on the grammar's keyword token rather than by searching the
/// text, so an annotation such as `@NativeQuery`, or an annotation
/// argument such as `@SuppressWarnings("unchecked")` standing in front
/// of `public`, can neither fake a modifier nor hide one.
pub(super) fn has_modifier(node: Node, kw: &str) -> bool {
    // Apex wraps each keyword in a `modifier` node (`modifier (static)`).
    node.children(&mut node.walk())
        .filter(|c| c.kind() == "modifiers")
        .any(|m| {
            m.children(&mut m.walk()).any(|t| {
                t.kind() == kw
                    || (t.kind() == "modifier"
                        && t.children(&mut t.walk()).any(|k| k.kind() == kw))
            })
        })
}

/// Does this declaration carry the `native` modifier?
/// Whether a class is a Spring `@Controller` (its returned strings are
/// view names) and whether it is any web controller or advice (its throws
/// reach `@ExceptionHandler`s).
fn spring_controller(class: Node, source: &[u8]) -> (bool, bool, bool) {
    let anns = super::attrs::collect(class, source);
    let has = |n: &str| {
        anns.iter().any(|a| {
            let key = a.trim_start_matches('@').split('(').next().unwrap_or("");
            key.rsplit('.').next() == Some(n)
        })
    };
    let view = has("Controller");
    let advice = has("ControllerAdvice") || has("RestControllerAdvice");
    (view, view || has("RestController") || advice, advice)
}

/// A class's `static final String NAME = "literal";` fields.
fn string_constants(
    class: Node,
    source: &[u8],
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let Some(body) = class.child_by_field_name("body") else {
        return out;
    };
    let mut c = body.walk();
    for f in body
        .children(&mut c)
        .filter(|n| n.kind() == "field_declaration")
    {
        if !(has_modifier(f, "static") && has_modifier(f, "final")) {
            continue;
        }
        let mut dc = f.walk();
        for d in f.children_by_field_name("declarator", &mut dc) {
            let (Some(n), Some(v)) = (
                d.child_by_field_name("name"),
                d.child_by_field_name("value"),
            ) else {
                continue;
            };
            if v.kind() == "string_literal" {
                let name = n.utf8_text(source).unwrap_or("").to_string();
                let val = v
                    .utf8_text(source)
                    .unwrap_or("")
                    .trim_matches('"')
                    .to_string();
                out.insert(name, val);
            }
        }
    }
    out
}

/// An Apex class's sharing mode, from its modifiers.
fn apex_sharing(class: Node) -> &'static str {
    if has_modifier(class, "with_sharing") {
        "with"
    } else if has_modifier(class, "without_sharing") {
        "without"
    } else if has_modifier(class, "inherited_sharing") {
        "inherited"
    } else {
        "unspecified"
    }
}

fn has_native_modifier(node: Node) -> bool {
    has_modifier(node, "native")
}

/// Project the declaration's access modifier onto the shared
/// vocabulary. The *absent* case is the interesting one and differs per
/// language — and, in Java, per enclosing declaration — which is exactly
/// why this normalization belongs in the plugin.
///
/// Read from the `modifiers` node's keyword tokens. It used to be read
/// from the signature text cut at the first `(`, which an annotation
/// argument ends early: `@SuppressWarnings("x") public void f()` read as
/// package-private, and so as corroborated dead code.
/// Apex: `global` is visible outside the package too, `webservice` implies
/// it, and a class's member with no modifier is private to the class.
fn apex_vis(node: Node) -> cgg_core::Vis {
    if has_modifier(node, "global")
        || has_modifier(node, "webservice")
        || node.kind() == "trigger_declaration"
    {
        return cgg_core::Vis::Public;
    }
    match java_vis(node) {
        cgg_core::Vis::Internal => cgg_core::Vis::Private,
        vis => vis,
    }
}

fn java_vis(node: Node) -> cgg_core::Vis {
    if has_modifier(node, "public") {
        return cgg_core::Vis::Public;
    }
    if has_modifier(node, "protected") {
        return cgg_core::Vis::Protected;
    }
    if has_modifier(node, "private") {
        return cgg_core::Vis::Private;
    }
    match node.parent().map(|p| p.kind()) {
        // JLS 9.4: a method declared in an interface body without
        // `private` is implicitly public (and `protected` is a compile
        // error there). JLS 9.6.1 says the same of annotation-type
        // elements. Only the *direct* body counts: a class body nested
        // inside an interface — an anonymous class in a default method —
        // follows class rules again.
        Some("interface_body" | "annotation_type_body") => cgg_core::Vis::Public,
        // JLS 8.9.2: an enum constructor with no access modifier is
        // private. Enum *methods* follow class rules (below).
        Some("enum_body_declarations") if node.kind() == "constructor_declaration" => {
            cgg_core::Vis::Private
        }
        // Java has no `internal` keyword — that is Kotlin and C#. An
        // absent modifier in a class, enum or record body means
        // package-private, which is exactly `Vis::Internal`.
        _ => cgg_core::Vis::Internal,
    }
}

/// `this(…)` calls one of the class's own constructors, named after
/// the class as `new Box(…)` is; `super(…)` one of the superclass's,
/// recorded as the `super` call it is so the base chain resolves it.
/// Neither is ever the constructor it is written in. Shared with the
/// Groovy plugin, whose grammar writes these nodes as Java's does.
pub(super) fn constructor_delegation(node: Node, src: &[u8]) -> Option<RefRecord> {
    let text = |n: Node| n.utf8_text(src).unwrap_or("");
    let kw = node.child_by_field_name("constructor")?;
    let ctor = std::iter::successors(node.parent(), |n| n.parent())
        .find(|n| n.kind() == "constructor_declaration")?;
    let class = ctor.parent().and_then(|b| b.parent()).filter(|c| {
        matches!(
            c.kind(),
            "class_declaration" | "enum_declaration" | "record_declaration"
        )
    })?;
    let (name, receiver_hint) = match kw.kind() {
        "this" => (
            text(class.child_by_field_name("name")?).to_string(),
            String::new(),
        ),
        "super" => {
            let sup = class
                .child_by_field_name("superclass")
                .and_then(|s| s.named_child(0))?;
            let name = crate::receiver::type_simple_name(text(sup)).to_string();
            (name, "super".to_string())
        }
        _ => return None,
    };
    if name.is_empty() {
        return None;
    }
    Some(RefRecord {
        name,
        receiver_hint,
        site_line: (node.start_position().row as u32) + 1,
        site_byte: node.start_byte() as u32,
        arity: node.child_by_field_name("arguments").map(super::arg_count),
        not_def: Some(ctor.start_byte() as u32),
        constructs: true,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        JavaPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.java"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_java::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        JavaPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.java"),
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

    /// B3: a method reference names its method through its receiver, the
    /// way the call it stands for would; `Type::new` is `new Type()`.
    #[test]
    fn static_is_the_keyword_not_a_substring() {
        let f = extract(
            "import static a.b.C.m;\nimport a.staticx.D;\nclass K {\n  @SuppressWarnings(\"static-access\") void inst() {}\n  static void stat() {}\n}\n",
        );
        let variant = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .unwrap()
                .variant
        };
        assert_eq!(variant("inst"), DefVariant::InherentMethod);
        assert_eq!(variant("stat"), DefVariant::StaticMethod);
        let kinds: Vec<&str> = f.imports.iter().map(|i| i.kind.as_str()).collect();
        assert_eq!(kinds, vec!["from-import", "import"], "{kinds:?}");
    }

    #[test]
    fn method_references_are_value_refs_through_their_receiver() {
        let src = "class A extends B { void f(java.util.List<String> xs, H h) {\n\
            xs.forEach(this::g); xs.map(A::s); new Thread(this::w);\n\
            java.util.function.Supplier<H> n = H::new; xs.forEach(h::c);\n\
            Runnable r = super::hook; java.util.function.IntFunction<int[]> a = int[]::new;\n\
            java.util.function.Supplier<java.util.List<String>> l = java.util.ArrayList<String>::new; } }";
        let f = extract_refs(src);
        let got = value_refs(&f);
        let want: Vec<(String, String)> = [
            ("this", "g"),
            ("A", "s"),
            ("this", "w"),
            ("", "H"),
            ("h", "c"),
            ("super", "hook"),
            ("", "java.util.ArrayList"),
        ]
        .iter()
        .map(|(a, b)| (a.to_string(), b.to_string()))
        .collect();
        assert_eq!(got, want);
        // The site is the name's own token, never a call's start byte.
        let call_sites: Vec<u32> = f
            .references
            .iter()
            .filter(|r| !r.value_ref)
            .map(|r| r.site_byte)
            .collect();
        assert!(
            f.references
                .iter()
                .filter(|r| r.value_ref)
                .all(|r| !call_sites.contains(&r.site_byte))
        );
    }

    /// An ordinary run records no reference sites: its graph drops every
    /// reference edge anyway.
    #[test]
    fn method_references_need_reference_sites() {
        let f = extract(
            "class A { void f(java.util.List<String> xs) { xs.forEach(this::g); } }",
        );
        assert!(f.references.iter().all(|r| !r.value_ref));
    }

    #[test]
    fn a_native_method_is_marked_native() {
        // `native` is the Java side of a JNI boundary: the body lives
        // outside the tree. It is a modifier rather than an annotation,
        // so it was invisible to attribute collection, which left the
        // documented JNI family in `classify_ffi` unreachable.
        let f = extract("public class X {\n  public native int compute(int x);\n}\n");
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "compute")
            .expect("method captured");
        assert!(
            d.attributes.iter().any(|a| a == "native"),
            "attributes were {:?}",
            d.attributes
        );
    }

    #[test]
    fn an_ordinary_method_is_not_marked_native() {
        let f =
            extract("public class X {\n  public int compute(int x) { return x; }\n}\n");
        let d = f
            .definitions
            .iter()
            .find(|d| d.simple_name == "compute")
            .unwrap();
        assert!(
            !d.attributes.iter().any(|a| a == "native"),
            "{:?}",
            d.attributes
        );
    }

    #[test]
    fn an_annotation_containing_native_is_not_the_modifier() {
        // Guards the token match against a substring search.
        let f = extract(
            "public class X {\n  @NativeQuery(\"native\")\n  public int q() { return 1; }\n}\n",
        );
        let d = f.definitions.iter().find(|d| d.simple_name == "q").unwrap();
        assert!(
            !d.attributes.iter().any(|a| a == "native"),
            "an annotation must not be read as the `native` modifier: {:?}",
            d.attributes
        );
    }

    #[test]
    fn class_methods_with_package() {
        let src = "package com.example;\npublic class Service {\n  public void run() {}\n  private int process(String s) { return 0; }\n}\n";
        let f = extract(src);
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(qns.contains(&"com.example.Service.run"), "got: {qns:?}");
        assert!(qns.contains(&"com.example.Service.process"), "got: {qns:?}");
    }

    #[test]
    fn constructor_variant() {
        let src = "class Foo { public Foo(int x) {} }\n";
        let f = extract(src);
        assert!(
            f.definitions
                .iter()
                .any(|d| d.simple_name == "Foo" && d.variant == DefVariant::Constructor)
        );
    }

    #[test]
    fn imports_captured() {
        let src =
            "import java.util.List;\nimport static java.lang.Math.abs;\nclass C {}\n";
        let f = extract(src);
        assert!(f.imports.iter().any(|i| i.path.contains("java.util.List")));
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "from-import" && i.alias == "abs")
        );
    }

    /// `import static a.b.C.*;` is recorded with `*`, apart from the
    /// single-member form, so the resolver can scope a bare call to `C`.
    #[test]
    fn static_wildcard_import_is_recorded_as_star() {
        let f = extract(
            "import static org.junit.Assert.*;\nimport static a.b.C.m;\nclass X {}\n",
        );
        let got: Vec<(&str, &str)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "from-import")
            .map(|i| (i.path.as_str(), i.alias.as_str()))
            .collect();
        assert_eq!(got, vec![("org.junit.Assert", "*"), ("a.b.C.m", "m")]);
    }

    #[test]
    fn method_invocation_captured() {
        let src = "class C { void f() { helper(); obj.run(); } }\n";
        let f = extract(src);
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "helper" && r.receiver_hint.is_empty())
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "run" && r.receiver_hint == "obj")
        );
    }

    #[test]
    fn static_method_variant() {
        let src = "class C { public static void create() {} }\n";
        let f = extract(src);
        assert!(
            f.definitions
                .iter()
                .any(|d| d.simple_name == "create"
                    && d.variant == DefVariant::StaticMethod)
        );
    }

    #[test]
    fn package_is_recorded() {
        let f = extract("package com.acme.util;\nclass A { void m() {} }\n");
        assert_eq!(f.packages, vec!["com.acme.util"]);
    }

    fn vis_of(f: &FileFacts, name: &str) -> cgg_core::Vis {
        f.definitions
            .iter()
            .find(|d| d.simple_name == name)
            .unwrap_or_else(|| panic!("{name} not extracted"))
            .vis
    }

    #[test]
    fn an_annotation_argument_does_not_hide_the_access_modifier() {
        // FINDINGS B1: the signature was cut at the first `(`, which here
        // is the annotation's, so every modifier after it was lost and
        // the method read as package-private — corroborated dead code.
        let f = extract(
            "class X {\n\
             \x20 @SuppressWarnings(\"unchecked\")\n  public void pub() {}\n\
             \x20 @Deprecated(since = \"1\", forRemoval = false) protected void prot() {}\n\
             \x20 @SuppressWarnings(\"unused\")\n  private void priv() {}\n\
             \x20 @SuppressWarnings(\"unused\")\n  void pkg() {}\n\
             }\n",
        );
        use cgg_core::Vis;
        assert_eq!(vis_of(&f, "pub"), Vis::Public);
        assert_eq!(vis_of(&f, "prot"), Vis::Protected);
        // Near-misses: an explicit `private`, or no modifier at all,
        // behind the same annotation must not change.
        assert_eq!(vis_of(&f, "priv"), Vis::Private);
        assert_eq!(vis_of(&f, "pkg"), Vis::Internal);
    }

    #[test]
    fn modifier_words_outside_the_modifiers_node_are_not_modifiers() {
        use cgg_core::Vis;
        let f = extract(
            "class X {\n\
             \x20 void a(String publicId) {}\n\
             \x20 @Named(\"public\") void b() {}\n\
             }\n",
        );
        assert_eq!(vis_of(&f, "a"), Vis::Internal);
        assert_eq!(vis_of(&f, "b"), Vis::Internal);
    }

    #[test]
    fn interface_members_without_a_modifier_are_implicitly_public() {
        // JLS 9.4 — abstract, default and static interface methods alike.
        use cgg_core::Vis;
        let f = extract(
            "interface Repo {\n\
             \x20 void findAll();\n\
             \x20 @SuppressWarnings(\"x\") void annotated();\n\
             \x20 default void dflt() {}\n\
             \x20 static void stat() {}\n\
             \x20 private void helper() {}\n\
             }\n\
             class Outer { interface Inner { void nested(); } }\n",
        );
        assert_eq!(vis_of(&f, "findAll"), Vis::Public);
        assert_eq!(vis_of(&f, "annotated"), Vis::Public);
        assert_eq!(vis_of(&f, "dflt"), Vis::Public);
        assert_eq!(vis_of(&f, "stat"), Vis::Public);
        assert_eq!(vis_of(&f, "nested"), Vis::Public);
        // Java 9 private interface methods stay private.
        assert_eq!(vis_of(&f, "helper"), Vis::Private);
    }

    #[test]
    fn class_bodies_inside_an_interface_follow_class_rules() {
        // Near-miss: only the interface's *own* body makes members
        // public. An anonymous class in a default method is a class.
        use cgg_core::Vis;
        let f = extract(
            "interface I {\n  default void make() {\n    Object o = new Object() { void anon() {} };\n  }\n}\n",
        );
        assert_eq!(vis_of(&f, "make"), Vis::Public);
        assert_eq!(vis_of(&f, "anon"), Vis::Internal);
    }

    #[test]
    fn enum_and_record_members_follow_class_rules() {
        // Enum and record methods have no implicit-public rule; an enum
        // constructor with no modifier is private (JLS 8.9.2).
        use cgg_core::Vis;
        let f = extract(
            "enum Color {\n  RED(1);\n  Color(int x) {}\n  void m() {}\n  public void p() {}\n}\n\
             record Point(int x) {\n  void r() {}\n}\n\
             class K {\n  K() {}\n}\n",
        );
        assert_eq!(vis_of(&f, "Color"), Vis::Private);
        assert_eq!(vis_of(&f, "m"), Vis::Internal);
        assert_eq!(vis_of(&f, "p"), Vis::Public);
        assert_eq!(vis_of(&f, "r"), Vis::Internal);
        // A class constructor with no modifier is package-private.
        assert_eq!(vis_of(&f, "K"), Vis::Internal);
    }

    #[test]
    fn every_class_is_recorded_with_its_bases_bodiless_ones_included() {
        let f = extract(
            "package p;\nclass Middle extends Base {}\ninterface I extends J, K { void m(); }\nclass Leaf extends Middle implements I { public void m() {} }\n",
        );
        let by: Vec<(&str, Vec<&str>)> = f
            .classes
            .iter()
            .map(|c| {
                (
                    c.class_qn.as_str(),
                    c.base_types.iter().map(|b| b.as_str()).collect(),
                )
            })
            .collect();
        assert!(by.contains(&("p.Middle", vec!["Base"])), "{by:?}");
        assert!(by.contains(&("p.I", vec!["J", "K"])), "{by:?}");
        assert!(by.contains(&("p.Leaf", vec!["Middle", "I"])), "{by:?}");
    }

    #[test]
    fn anonymous_class_methods_carry_the_anonymous_base() {
        let f = extract(
            "package p;\nclass Outer extends Top {\n  void go() {\n    Runnable r = new Task() { @Override public void run() { } };\n  }\n  void after() { }\n}\n",
        );
        let bases = |n: &str| {
            f.definitions
                .iter()
                .find(|d| d.simple_name == n)
                .map(|d| d.base_types.clone())
                .unwrap()
        };
        assert_eq!(bases("run"), vec!["Task"]);
        assert_eq!(bases("after"), vec!["Top"]);
    }

    /// WS16 (e): calls and constructions carry their argument count.
    #[test]
    fn calls_record_their_argument_count() {
        let f = extract_refs(
            "class A { void m() { f(); g(1, \"x\" /* c */); new B(a, b, c); o.h(x); } }",
        );
        let got: Vec<(&str, Option<u32>)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.arity))
            .collect();
        assert!(got.contains(&("f", Some(0))), "{got:?}");
        assert!(got.contains(&("g", Some(2))), "{got:?}");
        assert!(got.contains(&("B", Some(3))), "{got:?}");
        assert!(got.contains(&("h", Some(1))), "{got:?}");
    }

    #[test]
    fn constructor_delegation_is_a_call() {
        let f = extract(
            "class B { B(int x) {} } class C extends B implements I { \
             C() { this(1); } C(int y) { super(y); } } \
             class D implements I { D() { super(); } }",
        );
        let refs: Vec<(&str, &str, Option<u32>, bool)> = f
            .references
            .iter()
            .map(|r| {
                (
                    r.name.as_str(),
                    r.receiver_hint.as_str(),
                    r.arity,
                    r.not_def.is_some(),
                )
            })
            .collect();
        assert!(refs.contains(&("C", "", Some(1), true)), "{refs:?}");
        assert!(refs.contains(&("B", "super", Some(1), true)), "{refs:?}");
        // Near miss: no superclass, so `super()` is `Object`'s.
        assert_eq!(refs.len(), 2, "{refs:?}");
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: a bodiless interface or `abstract` method is a
    // declaration; a `default`, `native` or concrete one is not.
    #[test]
    fn bodiless_interface_and_abstract_methods_are_tagged_abstract() {
        let f = extract(
            "interface I { void a(); default void b() {} }\n\
             abstract class K { abstract void c(); native void d(); void e() {} }\n",
        );
        assert_eq!(abstract_tags(&f, "I.a"), vec![true]);
        assert_eq!(abstract_tags(&f, "I.b"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.c"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.d"), vec![false]);
        assert_eq!(abstract_tags(&f, "K.e"), vec![false]);
    }
}
