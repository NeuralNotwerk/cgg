//! Go plugin.
//!
//! Two-phase AST pass over `tree-sitter-go`:
//!
//! * **Package root** — derived from the `package foo` clause. Module
//!   qualified names look like `pkg.Plain` (free functions) or
//!   `pkg.T.Do` (methods with receiver type `T` or `*T`).
//! * **Definitions** — `function_declaration` and
//!   `method_declaration` (receiver's type_identifier is folded into
//!   the qualified name; pointer-vs-value receivers are treated the
//!   same, matching Go's method-set rules for calls).
//! * **References** — `call_expression` with callee either a bare
//!   `identifier` or a `selector_expression` (`x.y`), and function values
//!   handed to a call (`reg(handler)`, `http.HandleFunc("/", h)`) as value
//!   references.
//! * **Function literals** — `f := func(…) {…}` is a callable named after
//!   its variable; a literal handed to a registrar is minted as the
//!   route's handler (`extract_inline_handler`), and so is one written into
//!   a field a framework calls (`RunE: func(…) {…}`). Any other literal's body
//!   belongs to the enclosing function.
//! * **Imports** — `import_declaration` specs, including aliased
//!   (`al "path"`), dot-imports (`. "path"`), and blank imports
//!   (`_ "path"`). Alias becomes the import's `alias`; the path is
//!   the quoted string content.
//!
//! Struct fields and embedded types are recorded for
//! `cgg_resolve::go_fields`, which types receivers through them, and
//! interface method calls reach their implementations only through
//! `dispatch::fanout` (`--dynamic-dispatch`).

use std::path::Path;

use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use tree_sitter::{Node, Tree};

use crate::LanguagePlugin;

#[derive(Debug)]
pub struct GoPlugin;

impl LanguagePlugin for GoPlugin {
    fn id(&self) -> &'static str {
        "go"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".go"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            test_defs: true,
            unreachable: true,
            value_refs: true,
            visibility: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_go::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "go");
        let root = tree.root_node();

        // Discover the package name first (default to file stem).
        let pkg = package_name(root, source).unwrap_or_else(|| {
            path.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("main")
                .to_string()
        });

        // Synthetic marker so cross-file / other resolvers know the
        // file's package namespace without re-parsing.
        facts.imports.push(ImportRecord {
            scope: None,
            kind: "package-root".into(),
            path: pkg.clone(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
        });

        // The module path(s) this file is importable under, so the
        // resolver can tell `example.com/app/internal/jobs` (workspace)
        // from `github.com/google/uuid` (a dependency).
        let (modules, package_path) =
            super::manifest::go_module_info(path, ctx.tree_files());
        facts.packages = modules;

        let mut w = Walker {
            ctx: *ctx,
            source,
            facts: &mut facts,
            pkg,
            param_frames: Vec::new(),
        };
        w.walk(root);
        let mut out = facts;
        // The import path of this file's package, after every real
        // import so nothing keyed on "first import naming X" sees it.
        // The path rides in `alias`, never `path`: it is where the file
        // lives, not something it depends on.
        if let Some(p) = package_path {
            out.imports.push(ImportRecord {
                scope: None,
                kind: "package-path".into(),
                path: String::new(),
                alias: p,
                site_line: 1,
                site_byte: 0,
            });
        }
        if ctx.deadcode_signals {
            out.unreachable =
                super::cfg::unreachable_after_terminator(tree, &super::cfg::GO);
        }
        if ctx.deadcode_signals {
            out.dyn_uses = super::dynuse::extract(tree, source, "go");
        }
        out
    }
}

fn package_name(root: Node, source: &[u8]) -> Option<String> {
    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if child.kind() == "package_clause" {
            for c2 in child.children(&mut child.walk()) {
                if c2.kind() == "package_identifier" {
                    return Some(c2.utf8_text(source).unwrap_or("").to_string());
                }
            }
        }
    }
    None
}

struct Walker<'a> {
    source: &'a [u8],
    /// Per-run extraction switches; see `crate::ExtractCtx`.
    ctx: crate::ExtractCtx<'a>,
    facts: &'a mut FileFacts,
    pkg: String,
    /// The receiver and parameter names of each function, method and
    /// function literal around the node being walked, innermost last,
    /// with its body's start byte (see [`Self::shadow_params`]).
    param_frames: Vec<(Vec<String>, u32)>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn walk(&mut self, node: Node) {
        if self.ctx.reference_sites {
            self.capture_value_positions(node);
        }
        self.record_field_values(node);
        match node.kind() {
            "function_declaration" => {
                self.record_function(node);
                self.record_param_shadows(node);
                // Continue into body for call sites.
                self.walk_in_function(node);
                return;
            }
            "method_declaration" => {
                self.record_method(node);
                self.record_param_shadows(node);
                self.walk_in_function(node);
                return;
            }
            "func_literal" => {
                self.record_param_shadows(node);
                // `f := func(s *T) {…}` is a callable of its own, whose
                // parameters type its body; only an anonymous literal's
                // parameters hide the enclosing function's.
                let named = node
                    .parent()
                    .map(|p| {
                        if p.kind() == "expression_list" {
                            p.parent().unwrap_or(p)
                        } else {
                            p
                        }
                    })
                    .is_some_and(|p| p.kind() == "short_var_declaration");
                self.walk_in_function_as(node, !named);
                return;
            }
            "range_clause" => {
                if let (Some(left), Some(scope)) =
                    (node.child_by_field_name("left"), node.parent())
                {
                    let names = self.bound_names(left);
                    self.shadow_params(&names, node.end_byte() as u32, scope, true);
                }
                self.walk_children(node);
                return;
            }
            "type_switch_statement" => {
                if let Some(alias) = node.child_by_field_name("alias") {
                    let names = self.bound_names(alias);
                    let at = node
                        .child_by_field_name("value")
                        .map_or(alias.end_byte(), |v| v.end_byte());
                    self.shadow_params(&names, at as u32, node, true);
                }
                self.walk_children(node);
                return;
            }
            "import_declaration" => {
                self.record_imports(node);
                return;
            }
            "type_declaration" => {
                // Extract interface method specs
                self.extract_interface_methods(node);
                self.record_embedded_types(node);
                self.record_struct_fields(node);
                self.walk_children(node);
                return;
            }
            // `F[int](x)`, `pkg.F[*T](err)`: an explicitly instantiated
            // generic function called with one argument parses exactly
            // like a conversion to a generic type. It is recorded as the
            // call it is when a function of that name exists; a real
            // conversion (`List[int](x)`) names a type, which no callable
            // carries, the same as the non-generic `MyInt(3)`.
            "type_conversion_expression" => {
                if let Some(r) = self.ref_from_generic_conversion(node) {
                    self.facts.references.push(r);
                }
                self.walk_children(node);
                return;
            }
            "call_expression" => {
                if let Some(r) = self.ref_from_call(node) {
                    // One `receiver.VERB(string, handler)` matcher covers
                    // Gin, Echo, Fiber, Chi and net/http at once — the
                    // handler is always in argument position.
                    let context = if r.receiver_hint.is_empty() {
                        r.name.clone()
                    } else {
                        format!("{}.{}", r.receiver_hint, r.name)
                    };
                    self.facts.references.push(r);
                    // A call of an in-tree registrar wrapper registers
                    // through the registrar it forwards to.
                    let context = self
                        .ctx
                        .wrapper_registrar(&context, node.start_byte() as u32)
                        .map(str::to_string)
                        .unwrap_or(context);
                    let extra =
                        super::registrar::capture(&self.ctx, node, self.source, &context);
                    extra.into_facts(self.facts);
                    self.extract_inline_handler(node, &context);
                }
                self.walk_children(node);
                return;
            }
            "var_declaration" => {
                self.record_var_type(node);
                self.walk_children(node);
                return;
            }
            "short_var_declaration" => {
                self.record_short_var_type(node);
                self.walk_children(node);
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Shape C — a handler written in place: `m.Get("/", func() string
    /// { … })`. Martini's README writes every route this way, and a
    /// `func_literal` has no name, so without a node here the route has
    /// nothing to point at. The body's calls are already attributed to
    /// the enclosing function; this adds the node the entry names.
    ///
    /// Gated on a registrar verb and the registration shape, as in the
    /// JavaScript plugin, so `sort.Slice(xs, func…)`, goroutines and
    /// `defer func(){}()` mint nothing.
    fn extract_inline_handler(&mut self, node: Node, context: &str) {
        if !self
            .ctx
            .is_registrar_verb(super::registrar::last_segment(context))
            || !super::registrar::mint_evidence_ok(
                "go",
                context,
                self.source,
                self.ctx.mint_evidence(),
            )
        {
            return;
        }
        let Some(route) = super::registrar::is_registration_shape(node, self.source)
        else {
            return;
        };
        // `r.Match(methods, "/x", func(…) {…})`, `r.Method("GET", "/x",
        // func(…) {…})`: the path comes second.
        let route = super::registrar::path_argument(node, self.source).unwrap_or(route);
        for closure in super::registrar::inline_closures(node) {
            let line = (closure.start_position().row as u32) + 1;
            let simple = self.mint_handler(closure);
            self.facts.references.push(cgg_core::RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: closure.start_byte() as u32,
                context: context.to_string(),
                route: route.clone(),
                name_arg: super::registrar::name_arg_of(node, self.source),
                ..Default::default()
            });
        }
    }

    /// The node of a function literal a framework calls, `handler_at_<line>`.
    fn mint_handler(&mut self, closure: Node) -> String {
        let line = (closure.start_position().row as u32) + 1;
        let simple = format!("handler_at_{line}");
        self.facts.definitions.push(cgg_core::DefRecord {
            simple_name: simple.clone(),
            qualified_name: format!("{}.{simple}", self.pkg),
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
        simple
    }

    /// Walks a function, method or function literal with its receiver
    /// and parameter names on [`Self::param_frames`]. A literal's own
    /// parameter named like one of an enclosing function's hides it over
    /// the literal's body.
    fn walk_in_function(&mut self, node: Node) {
        self.walk_in_function_as(node, false);
    }

    /// [`Self::walk_in_function`]; `hides` says whether the parameters
    /// hide same-named ones of the enclosing functions (an anonymous
    /// function literal's do).
    fn walk_in_function_as(&mut self, node: Node, hides: bool) {
        let mut names: Vec<String> = Vec::new();
        for field in ["receiver", "parameters"] {
            let Some(list) = node.child_by_field_name(field) else {
                continue;
            };
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let mut nc = p.walk();
                for n in p.children_by_field_name("name", &mut nc) {
                    names.push(self.text(n).to_string());
                }
            }
        }
        let body = node.child_by_field_name("body");
        if let Some(body) = body
            && hides
        {
            self.shadow_params(&names, body.start_byte() as u32, body, false);
        }
        let start = body.map_or(node.start_byte(), |b| b.start_byte()) as u32;
        self.param_frames.push((names, start));
        self.walk_children(node);
        self.param_frames.pop();
    }

    /// Value positions, when the run records reference sites: a function
    /// or method named without being called — a call's argument
    /// (`sort.Slice(xs, less)`, `wg.Go(s.run)`), a composite literal's
    /// element or value (`Handler{Fn: h}`, `map[string]func(){"a": f}`,
    /// `[]func(){f, g}`), the right side of `=`, `:=` and `var`, and a
    /// returned value. A struct literal's key is a field name, never a
    /// reference.
    ///
    /// Each is recorded the way the call it would be is: `f` bare,
    /// `pkg.F` through the package, `s.m` (a method value) through `s`,
    /// marked `value_ref`. A bare name a parameter or local in scope
    /// binds (`FileFacts::locals`, `crate::locals`), or that no Go
    /// callable carries, is dropped before resolution
    /// (`value_refs::prune`). A registrar verb's arguments were captured
    /// by `registrar::capture` on the call's own turn.
    fn capture_value_positions(&mut self, node: Node) {
        let values: Vec<Node> = match node.kind() {
            "argument_list" => {
                let Some(call) = node.parent().filter(|p| p.kind() == "call_expression")
                else {
                    return;
                };
                let callee = call
                    .child_by_field_name("function")
                    .map(|f| self.text(f).to_string())
                    .unwrap_or_default();
                if super::registrar::admits_in(&self.ctx, &callee, self.source) {
                    return;
                }
                let mut c = node.walk();
                node.named_children(&mut c).collect()
            }
            "literal_value" => {
                let mut c = node.walk();
                node.named_children(&mut c)
                    .filter_map(|e| match e.kind() {
                        "literal_element" => Some(e),
                        "keyed_element" => e.child_by_field_name("value"),
                        _ => None,
                    })
                    .filter_map(|e| e.named_child(0))
                    .collect()
            }
            "assignment_statement" | "short_var_declaration" => {
                let Some(right) = node.child_by_field_name("right") else {
                    return;
                };
                let mut c = right.walk();
                right.named_children(&mut c).collect()
            }
            "var_spec" => {
                let Some(v) = node.child_by_field_name("value") else {
                    return;
                };
                let mut c = v.walk();
                v.named_children(&mut c).collect()
            }
            "return_statement" => {
                let Some(list) = node.named_child(0) else {
                    return;
                };
                if list.kind() == "expression_list" {
                    let mut c = list.walk();
                    list.named_children(&mut c).collect()
                } else {
                    vec![list]
                }
            }
            _ => return,
        };
        for v in values {
            self.value_ref_in(v, 0);
        }
    }

    /// The names written into struct fields, in
    /// `FileFacts::field_values`: `RunE: run` of a `cobra.Command{…}`
    /// literal, for a type of another package, and `cmd.RunE = run`. In a
    /// field a framework calls, also what is written in place or handed to
    /// a wrapper there (`RunE: wrap(run)`).
    fn record_field_values(&mut self, node: Node) {
        match node.kind() {
            "literal_value" => {
                let Some(owner) = literal_type(node)
                    .and_then(|t| self.declared_var_type(t))
                    .filter(|t| t.contains('.'))
                else {
                    return;
                };
                let mut c = node.walk();
                for e in node.named_children(&mut c) {
                    let part = |f| e.child_by_field_name(f)?.named_child(0);
                    if e.kind() == "keyed_element"
                        && let (Some(key), Some(value)) = (part("key"), part("value"))
                        && key.kind() == "identifier"
                    {
                        let calls = self.is_handler_field(&owner, key);
                        self.push_field_value(&owner, false, key, value, calls, 0);
                    }
                }
            }
            "assignment_statement" => {
                let (Some(left), Some(right)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) else {
                    return;
                };
                if left.named_child_count() != right.named_child_count() {
                    return;
                }
                let (mut l, mut r) = (left.walk(), right.walk());
                let pairs = left
                    .named_children(&mut l)
                    .zip(right.named_children(&mut r));
                for (to, value) in pairs {
                    if to.kind() == "selector_expression"
                        && let (Some(owner), Some(field)) = (
                            to.child_by_field_name("operand"),
                            to.child_by_field_name("field"),
                        )
                    {
                        let calls =
                            matches!(value.kind(), "func_literal" | "call_expression")
                                && cgg_core::frameworks::rules::names_go_handler_field(
                                    self.text(field),
                                )
                                && self
                                    .made_nearby(owner)
                                    .is_some_and(|ty| self.is_handler_field(&ty, field));
                        let owner = self.text(owner).to_string();
                        self.push_field_value(&owner, true, field, value, calls, 0);
                    }
                }
            }
            _ => {}
        }
    }

    /// Whether a framework calls what is written into `field` of `owner`,
    /// a type (`cobra.Command`) or what makes a value (`echo.New()`).
    fn is_handler_field(&self, owner: &str, field: Node) -> bool {
        let Some((package, ty)) = owner.split_once('.') else {
            return false;
        };
        let ty = (!ty.ends_with(')')).then_some(ty);
        self.import_of(package).is_some_and(|path| {
            cgg_core::frameworks::rules::is_go_handler_field(path, ty, self.text(field))
        })
    }

    /// What a variable is, as its declaration earlier in the same function
    /// writes it: `cobra.Command` of `cmd := &cobra.Command{…}` or of a
    /// parameter, `echo.New()` of `e := echo.New()`.
    fn made_nearby(&self, v: Node) -> Option<String> {
        if v.kind() != "identifier" {
            return None;
        }
        let name = self.text(v);
        let mut at = v;
        while let Some(p) = at.parent() {
            let mut c = p.walk();
            let before = p
                .named_children(&mut c)
                .filter(|n| n.end_byte() <= at.start_byte())
                .filter(|n| n.kind() == "short_var_declaration")
                .filter_map(|n| {
                    let left = n.child_by_field_name("left")?;
                    let first = Self::first_assigned(left)?;
                    (self.text(first) == name).then_some(n)
                });
            if let Some(n) = before.last() {
                let value = Self::first_value(n.child_by_field_name("right")?)?;
                return self.package_made_type(value);
            }
            if let Some(params) = p.child_by_field_name("parameters") {
                let mut c = params.walk();
                for d in params.named_children(&mut c) {
                    let mut nc = d.walk();
                    if d.children_by_field_name("name", &mut nc)
                        .any(|n| self.text(n) == name)
                    {
                        return self.declared_var_type(d.child_by_field_name("type")?);
                    }
                }
            }
            at = p;
        }
        None
    }

    /// `calls`: the framework calls this field.
    fn push_field_value(
        &mut self,
        owner: &str,
        assigned: bool,
        field: Node,
        v: Node,
        calls: bool,
        depth: u8,
    ) {
        let (name, through) = match v.kind() {
            "func_literal" if calls => {
                let name = self.mint_handler(v);
                self.push_handed(owner, assigned, field, v, name, String::new());
                return;
            }
            // `RunE: wrap(run)`: the functions handed to the wrapper.
            "call_expression" if calls && depth < 3 => {
                if let Some(args) = v.child_by_field_name("arguments") {
                    let mut c = args.walk();
                    for a in args.named_children(&mut c) {
                        self.push_field_value(owner, assigned, field, a, true, depth + 1);
                    }
                }
                return;
            }
            "identifier" => (v, ""),
            "selector_expression" => {
                let (Some(operand), Some(name)) = (
                    v.child_by_field_name("operand"),
                    v.child_by_field_name("field"),
                ) else {
                    return;
                };
                (name, self.text(operand))
            }
            _ => return,
        };
        let (name, through) = (self.text(name).to_string(), through.to_string());
        self.push_handed(owner, assigned, field, v, name, through);
    }

    fn push_handed(
        &mut self,
        owner: &str,
        assigned: bool,
        field: Node,
        v: Node,
        name: String,
        through: String,
    ) {
        // The line the name is on.
        let line = if v.kind() == "selector_expression" {
            v.end_position().row
        } else {
            v.start_position().row
        };
        let value = cgg_core::FieldValue {
            owner: owner.to_string(),
            assigned,
            field: self.text(field).to_string(),
            name,
            through,
            site_line: line as u32 + 1,
            site_byte: v.start_byte() as u32,
            targets: Vec::new(),
        };
        self.facts.field_values.push(value);
    }

    fn value_ref_in(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        match v.kind() {
            "identifier" => {
                self.push_value_ref(v, String::new());
            }
            "selector_expression" => {
                let (Some(operand), Some(field)) = (
                    v.child_by_field_name("operand"),
                    v.child_by_field_name("field"),
                ) else {
                    return;
                };
                if operand.kind() != "identifier" {
                    return;
                }
                let recv = self.text(operand).to_string();
                self.push_value_ref(field, recv);
            }
            "parenthesized_expression" => {
                if let Some(inner) = v.named_child(0) {
                    self.value_ref_in(inner, depth + 1);
                }
            }
            _ => {}
        }
    }

    /// Record `name_node` as a value reference through `recv`, on the
    /// name's own token.
    fn push_value_ref(&mut self, name_node: Node, recv: String) {
        let name = self.text(name_node).to_string();
        if name.is_empty() || name == "_" {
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

    /// Names a declaration's left side binds: one identifier, or each
    /// identifier of an `expression_list` / `identifier_list`.
    fn bound_names(&self, left: Node) -> Vec<String> {
        if left.kind() == "identifier" {
            return vec![self.text(left).to_string()];
        }
        let mut c = left.walk();
        left.named_children(&mut c)
            .filter(|n| n.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .collect()
    }

    /// A declaration that binds a name an enclosing function's receiver or
    /// parameter carries hides that parameter from `at` to the end of
    /// `scope` (its block, or the `if`/`for`/`switch` it heads): recorded
    /// as a `<local>` there, so the parameter's declared type does not type
    /// the receiver inside it (WS23). A `:=` directly in the function's
    /// own body redeclares nothing — Go reuses the parameter there — and
    /// `inner` says whether `scope` is past the frame's body already.
    fn shadow_params(&mut self, names: &[String], at: u32, scope: Node, inner: bool) {
        let own_body = self.param_frames.last().map(|(_, b)| *b);
        let scope_start = scope.start_byte() as u32;
        let hidden: Vec<String> = names
            .iter()
            .filter(|n| n.as_str() != "_")
            .filter(|n| {
                self.param_frames.iter().enumerate().any(|(i, (ps, _))| {
                    let own = i + 1 == self.param_frames.len();
                    ps.contains(n) && (!own || inner || own_body != Some(scope_start))
                })
            })
            .cloned()
            .collect();
        for name in hidden {
            self.push_scoped_local(
                name,
                LOCAL_SHADOW.to_string(),
                at,
                scope.end_byte() as u32,
            );
        }
    }

    fn walk_children(&mut self, node: Node) {
        let mut cursor = node.walk();
        if cursor.goto_first_child() {
            loop {
                self.walk(cursor.node());
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn record_function(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        let qn = format!("{pkg}.{simple}", pkg = self.pkg, simple = simple);
        let (sl, el) = line_range(node);
        let (vis, test_role) = (go_vis(&simple), go_test_role(&simple));
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis,
            test_role,
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    fn record_method(&mut self, node: Node) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let simple = self.text(name_node).to_string();
        if simple.is_empty() {
            return;
        }
        // Receiver type extraction: parameter_list ->
        // parameter_declaration -> type_identifier (or pointer_type ->
        // type_identifier).
        let recv_type = {
            let mut out = String::new();
            if let Some(recv) = node.child_by_field_name("receiver") {
                let mut c = recv.walk();
                for p in recv.children(&mut c) {
                    if p.kind() != "parameter_declaration" {
                        continue;
                    }
                    if let Some(t) = p.child_by_field_name("type") {
                        out = self.receiver_type_name(t).unwrap_or_default();
                    }
                    break;
                }
            }
            out
        };
        let qn = if recv_type.is_empty() {
            format!("{pkg}.{simple}", pkg = self.pkg)
        } else {
            format!("{pkg}.{recv_type}.{simple}", pkg = self.pkg)
        };
        let (sl, el) = line_range(node);
        let (vis, test_role) = (go_vis(&simple), go_test_role(&simple));
        self.facts.definitions.push(DefRecord {
            simple_name: simple,
            qualified_name: qn,
            variant: DefVariant::InherentMethod,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            vis,
            test_role,
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    fn record_imports(&mut self, node: Node) {
        // import_declaration has either a single import_spec or an
        // import_spec_list wrapping many specs.
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            match child.kind() {
                "import_spec" => self.record_import_spec(child),
                "import_spec_list" => {
                    for s in child.children(&mut child.walk()) {
                        if s.kind() == "import_spec" {
                            self.record_import_spec(s);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn record_import_spec(&mut self, spec: Node) {
        let path_node = spec.child_by_field_name("path");
        let Some(path_node) = path_node else { return };
        // Extract the string content (strip quotes).
        let raw = self.text(path_node);
        let path = raw.trim_matches('"').to_string();

        let alias_node = spec.child_by_field_name("name");
        let alias = alias_node
            .map(|n| self.text(n).to_string())
            .unwrap_or_default();

        let site_line = (spec.start_position().row as u32) + 1;
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: "import".into(),
            path,
            alias,
            site_line,
            site_byte: spec.start_byte() as u32,
        });
    }

    fn extract_interface_methods(&mut self, node: Node) {
        // type_declaration -> type_spec -> type_identifier + interface_type -> method_spec_list
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "type_spec" {
                continue;
            }
            let type_name = child
                .child_by_field_name("name")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            let type_node = child.child_by_field_name("type");
            let Some(type_node) = type_node else { continue };
            if type_node.kind() != "interface_type" {
                continue;
            }
            // Walk method specs inside the interface
            let mut ic = type_node.walk();
            for spec in type_node.children(&mut ic) {
                if spec.kind() != "method_elem" && spec.kind() != "method_spec" {
                    continue;
                }
                let method_name = spec
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if method_name.is_empty() {
                    continue;
                }
                let qn = format!("{}.{method_name}", self.package_prefix(&type_name));
                let (sl, el) = (
                    (spec.start_position().row as u32) + 1,
                    (spec.end_position().row as u32) + 1,
                );
                let vis = go_vis(&method_name);
                self.facts.definitions.push(cgg_core::DefRecord {
                    simple_name: method_name,
                    qualified_name: qn,
                    variant: cgg_core::DefVariant::InherentMethod,
                    start_line: sl,
                    end_line: el,
                    start_byte: spec.start_byte() as u32,
                    end_byte: spec.end_byte() as u32,
                    signature_hint: self.text(spec).trim().to_string(),
                    visibility: String::new(),
                    vis,
                    // A method spec is a declaration its implementations
                    // satisfy, never a body a call runs.
                    attributes: vec![super::attrs::ABSTRACT_MARKER.to_string()],
                    ..Default::default()
                });
            }
        }
    }

    /// A struct's embedded fields (`type Server struct { *Base; log.Logger
    /// }`) and an interface's embedded interfaces promote their methods
    /// to the type: recorded as its bases, so `s.Hello()` on a `Server`
    /// reaches `Base.Hello` through the base chain (WS23).
    fn record_embedded_types(&mut self, node: Node) {
        let mut cursor = node.walk();
        for spec in node.children(&mut cursor) {
            if spec.kind() != "type_spec" {
                continue;
            }
            let (Some(name), Some(ty)) = (
                spec.child_by_field_name("name"),
                spec.child_by_field_name("type"),
            ) else {
                continue;
            };
            let mut bases: Vec<String> = Vec::new();
            let mut tc = ty.walk();
            match ty.kind() {
                "struct_type" => {
                    for list in ty.named_children(&mut tc) {
                        if list.kind() != "field_declaration_list" {
                            continue;
                        }
                        let mut lc = list.walk();
                        for field in list.named_children(&mut lc) {
                            if field.kind() != "field_declaration"
                                || field.child_by_field_name("name").is_some()
                            {
                                continue;
                            }
                            if let Some(t) = field
                                .child_by_field_name("type")
                                .and_then(|t| self.embedded_type_name(t))
                            {
                                bases.push(t);
                            }
                        }
                    }
                }
                "interface_type" => {
                    for elem in ty.named_children(&mut tc) {
                        if elem.kind() != "type_elem" || elem.named_child_count() != 1 {
                            continue;
                        }
                        if let Some(t) =
                            elem.named_child(0).and_then(|t| self.embedded_type_name(t))
                        {
                            bases.push(t);
                        }
                    }
                }
                _ => {}
            }
            if !bases.is_empty() {
                let type_name = self.text(name).to_string();
                self.facts.classes.push(cgg_core::ClassDecl {
                    class_qn: self.package_prefix(&type_name),
                    base_types: bases,
                    line: (spec.start_position().row as u32) + 1,
                });
            }
        }
    }

    /// The fields of the package-level struct types, in
    /// `FileFacts::field_types`: `d, e *store.DB` → `(Server, d,
    /// store.DB)`. A field whose type names no one type with methods (a
    /// map, a slice, a function, `int`, a type parameter) is recorded
    /// with an empty type: the field exists, and hides a promoted one. An
    /// embedded field is named after its type. `type A = pkg.B` goes to
    /// `FileFacts::type_aliases`.
    fn record_struct_fields(&mut self, node: Node) {
        if node.parent().is_none_or(|p| p.kind() != "source_file") {
            return;
        }
        let mut cursor = node.walk();
        for spec in node.named_children(&mut cursor) {
            let (Some(name), Some(ty)) = (
                spec.child_by_field_name("name"),
                spec.child_by_field_name("type"),
            ) else {
                continue;
            };
            let owner = self.text(name).to_string();
            if spec.kind() == "type_alias" {
                if let Some(t) = self.embedded_type_name(ty) {
                    self.facts.type_aliases.push(cgg_core::MacroAlias {
                        name: owner,
                        replacement: t,
                        scope: String::new(),
                    });
                }
                continue;
            }
            if ty.kind() != "struct_type" {
                continue;
            }
            let mut type_params: Vec<String> = Vec::new();
            if let Some(tp) = spec.child_by_field_name("type_parameters") {
                let mut c = tp.walk();
                for d in tp.named_children(&mut c) {
                    let mut dc = d.walk();
                    for n in d.children_by_field_name("name", &mut dc) {
                        type_params.push(self.text(n).to_string());
                    }
                }
            }
            let Some(list) = ty.named_child(0) else {
                continue;
            };
            let mut lc = list.walk();
            for field in list.named_children(&mut lc) {
                if field.kind() != "field_declaration" {
                    continue;
                }
                let type_name = field
                    .child_by_field_name("type")
                    .and_then(|t| self.embedded_type_name(t))
                    .filter(|t| {
                        !cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&t.as_str())
                            && !type_params.contains(t)
                    })
                    .unwrap_or_default();
                let mut nc = field.walk();
                let mut names: Vec<String> = field
                    .children_by_field_name("name", &mut nc)
                    .map(|n| self.text(n).to_string())
                    .collect();
                if names.is_empty()
                    && let Some(last) = type_name.rsplit('.').next()
                {
                    names.push(last.to_string());
                }
                for f in names {
                    if f.is_empty() || f == "_" {
                        continue;
                    }
                    self.facts.field_types.push(cgg_core::FieldType {
                        owner: owner.clone(),
                        field: f,
                        type_name: type_name.clone(),
                    });
                }
            }
        }
    }

    /// An embedded field's type as written, pointer and type arguments
    /// dropped: `*Base` → `Base`, `*web.Controller` → `web.Controller`.
    fn embedded_type_name(&self, t: Node) -> Option<String> {
        match t.kind() {
            "qualified_type" => Some(self.text(t).to_string()),
            "generic_type" => t
                .child_by_field_name("type")
                .and_then(|n| self.embedded_type_name(n)),
            "type_identifier" => self.receiver_type_name(t),
            "pointer_type" => {
                let mut c = t.walk();
                let inner = t.named_children(&mut c).next()?;
                self.embedded_type_name(inner)
            }
            _ => None,
        }
    }

    /// The named type of a method receiver: `T`, `*T`, and a generic
    /// `Map[K, V]` / `*Map[K, V]` (its type parameters are not part of
    /// the owner's name).
    fn receiver_type_name(&self, t: Node) -> Option<String> {
        match t.kind() {
            "type_identifier" => Some(self.text(t).to_string()),
            "pointer_type" | "parenthesized_type" => {
                let mut c = t.walk();
                let inner = t.named_children(&mut c).next()?;
                self.receiver_type_name(inner)
            }
            "generic_type" => t
                .child_by_field_name("type")
                .and_then(|n| self.receiver_type_name(n)),
            _ => None,
        }
    }

    fn package_prefix(&self, type_name: &str) -> String {
        format!("{}.{type_name}", self.pkg)
    }

    fn record_var_type(&mut self, node: Node) {
        self.record_var_values(node);
        if let Some(scope) = Self::decl_scope(node)
            && scope.kind() != "source_file"
        {
            let mut names = Vec::new();
            let mut c = node.walk();
            for spec in node.named_children(&mut c) {
                let mut sc = spec.walk();
                let specs: Vec<Node> = if spec.kind() == "var_spec_list" {
                    spec.named_children(&mut sc).collect()
                } else {
                    vec![spec]
                };
                for spec in specs {
                    let mut nc = spec.walk();
                    for n in spec.children_by_field_name("name", &mut nc) {
                        names.push(self.text(n).to_string());
                    }
                }
            }
            self.shadow_params(&names, node.end_byte() as u32, scope, false);
        }
        // var_declaration -> var_spec -> name + type
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            if child.kind() != "var_spec" {
                continue;
            }
            let var_name = child
                .child_by_field_name("name")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            let type_name = child
                .child_by_field_name("type")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default();
            if var_name.is_empty() || type_name.is_empty() {
                return;
            }
            let type_name = type_name.trim_start_matches('*').to_string();
            if !type_name.starts_with(char::is_uppercase) {
                return;
            }
            self.facts.local_types.push(cgg_core::LocalType {
                var_name,
                type_name,
                scope_byte: node.start_byte() as u32,
                type_module: String::new(),
            });
        }
    }

    /// `var c *pkg.Client`, `var c = pkg.NewClient()`, `var c = &pkg.T{}`,
    /// `var s = load()`: a `var` typed the way a `:=` local is — its
    /// package-qualified declared type, or what made its value through a
    /// package or by a bare call of this package (see
    /// [`Self::package_made_type`], [`Self::same_package_call`]).
    ///
    /// Inside a function, recorded as `:=` records its local (from the
    /// statement's end, ended where its block ends). At package level the
    /// variable is the package's: recorded in `FileFacts::module_types`
    /// over the whole file, its own in-package declared type (`var s
    /// *store`) too. A Go variable's type never changes, so it is no
    /// guess that the variable is assigned elsewhere.
    fn record_var_values(&mut self, node: Node) {
        let Some(scope) = Self::decl_scope(node) else {
            return;
        };
        let package_level = scope.kind() == "source_file";
        let mut specs: Vec<Node> = Vec::new();
        let mut c = node.walk();
        for spec in node.named_children(&mut c) {
            if spec.kind() == "var_spec_list" {
                let mut sc = spec.walk();
                specs.extend(
                    spec.named_children(&mut sc)
                        .filter(|n| n.kind() == "var_spec"),
                );
            } else if spec.kind() == "var_spec" {
                specs.push(spec);
            }
        }
        for spec in specs {
            let mut nc = spec.walk();
            let names: Vec<Node> = spec.children_by_field_name("name", &mut nc).collect();
            let values: Vec<Node> = spec
                .child_by_field_name("value")
                .map(|v| {
                    if v.kind() == "expression_list" {
                        let mut vc = v.walk();
                        v.named_children(&mut vc).collect()
                    } else {
                        vec![v]
                    }
                })
                .unwrap_or_default();
            let declared = spec
                .child_by_field_name("type")
                .and_then(|t| self.declared_var_type(t));
            for (k, name) in names.iter().enumerate() {
                let var_name = self.text(*name).to_string();
                if var_name.is_empty() || var_name == "_" {
                    continue;
                }
                // A typed `var` of several names shares the type; values
                // pair by position (`var a, b = f(), g()`), and a single
                // call of several results (`var a, err = f()`) types the
                // first name only.
                let value = if values.len() == names.len() {
                    values.get(k).copied()
                } else if k == 0 {
                    values.first().copied()
                } else {
                    None
                };
                let made = value.and_then(|v| {
                    self.package_made_type(v)
                        .or_else(|| self.same_package_call(v))
                });
                // `var x Shape = &square{}` in a function: what is built
                // here says more than the interface it is held as.
                let ty = match (&declared, made) {
                    (Some(d), Some(m))
                        if !package_level && !d.contains('.') && !m.ends_with(')') =>
                    {
                        Some(m)
                    }
                    (Some(d), _) => Some(d.clone()),
                    (None, made) => made,
                };
                let Some(ty) = ty else {
                    continue;
                };
                if package_level {
                    if crate::longest_line_bytes(self.source) > crate::MINIFIED_LINE_BYTES
                    {
                        continue;
                    }
                    self.facts.module_types.push(cgg_core::ModuleType {
                        var_name,
                        type_name: ty,
                        decl_byte: node.start_byte() as u32,
                        start_byte: scope.start_byte() as u32,
                        end_byte: scope.end_byte() as u32,
                        mutable: false,
                    });
                } else if !ty.contains('.') && !ty.ends_with(')') {
                    // `var x = T{}`, `var x *T = f()`: as `:=`.
                    if let Some(block) = node.parent() {
                        self.facts.scoped_types.push(cgg_core::ScopedType {
                            name: var_name,
                            type_name: ty,
                            start_byte: node.end_byte() as u32,
                            end_byte: block.end_byte() as u32,
                        });
                    }
                } else if ty.contains('.') || ty.ends_with(')') {
                    // As `:=` records a package-made value: from the
                    // statement's end to its block's.
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name: var_name.clone(),
                        type_name: ty,
                        scope_byte: node.end_byte() as u32,
                        type_module: String::new(),
                    });
                    if let Some(block) = node.parent() {
                        self.facts.local_types.push(cgg_core::LocalType {
                            var_name,
                            type_name: String::new(),
                            scope_byte: block.end_byte() as u32,
                            type_module: String::new(),
                        });
                    }
                }
            }
        }
    }

    /// A `var`'s declared type as a receiver type: `pkg.T` / `*pkg.T` /
    /// `pkg.T[X]` through a package this file imports, or a type of this
    /// package (`*store`, `Client`), never a predeclared one. A slice, map,
    /// channel, function or interface literal type names no receiver type.
    fn declared_var_type(&self, t: Node) -> Option<String> {
        match t.kind() {
            "pointer_type" | "parenthesized_type" => {
                let mut c = t.walk();
                let inner = t.named_children(&mut c).next()?;
                self.declared_var_type(inner)
            }
            "generic_type" => t
                .child_by_field_name("type")
                .and_then(|n| self.declared_var_type(n)),
            "qualified_type" => {
                let text = self.text(t).trim();
                let pkg = text.split('.').next().unwrap_or("");
                self.imports_bind(pkg).then(|| text.to_string())
            }
            "type_identifier" => {
                let text = self.text(t).trim();
                (!text.is_empty()
                    && text != "_"
                    && !cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&text))
                .then(|| text.to_string())
            }
            _ => None,
        }
    }

    /// The block (or `if`/`for`/`switch` header) a declaration statement
    /// is in scope over: its parent, seen through a `statement_list`.
    fn decl_scope(node: Node) -> Option<Node> {
        let p = node.parent()?;
        if p.kind() == "statement_list" {
            return p.parent().or(Some(p));
        }
        Some(p)
    }

    fn record_short_var_type(&mut self, node: Node) {
        // short_var_declaration: `helper := NewHelper()` or `add := func() {}`
        if let (Some(left), Some(scope)) =
            (node.child_by_field_name("left"), Self::decl_scope(node))
            && scope.kind() != "source_file"
        {
            let names = self.bound_names(left);
            self.shadow_params(&names, node.end_byte() as u32, scope, false);
        }
        let left = node.child_by_field_name("left");
        let right = node.child_by_field_name("right");
        let (Some(left), Some(right)) = (left, right) else {
            return;
        };
        let var_name = self.text(left).to_string();
        if var_name.is_empty() {
            return;
        }
        // `r := jobs.NewRunner()` / `r, err := jobs.Open(p)` /
        // `r := &jobs.Runner{}`: a value made through an imported
        // package. Its type is recorded as written — the call itself
        // (`jobs.NewRunner()`) or the package-qualified type — and the
        // resolver reads the callee's declared result type inside that
        // package. Naming conventions are not consulted.
        // The variable is in scope only after its declaration (Go spec):
        // in `x, err := x.Open()` the right side's `x` is the package, so
        // the type takes effect from the statement's end.
        if let Some(first) = Self::first_assigned(left)
            && let Some(rhs) = Self::first_value(right)
            && let Some(ty) = self
                .package_made_type(rhs)
                .or_else(|| self.same_package_call(rhs))
        {
            let var_name = self.text(first).to_string();
            // `x := &T{}` of a type of this package: Go's types are
            // static, so the name holds a `T` over its whole block. A
            // scoped type, never a file-wide reading of the name.
            if !ty.contains('.') && !ty.ends_with(')') {
                if let Some(scope) = node.parent().filter(|p| p.kind() != "source_file") {
                    self.facts.scoped_types.push(cgg_core::ScopedType {
                        name: var_name,
                        type_name: ty,
                        start_byte: node.end_byte() as u32,
                        end_byte: scope.end_byte() as u32,
                    });
                }
                return;
            }
            self.facts.local_types.push(cgg_core::LocalType {
                var_name: var_name.clone(),
                type_name: ty,
                scope_byte: node.end_byte() as u32,
                type_module: String::new(),
            });
            // ...and out of scope where its block ends (an `if`/`for`
            // body, a `case` clause): an untyped entry there ends it, so a
            // sibling block's `pp.New()` is the package again.
            if let Some(scope) = node.parent().filter(|p| p.kind() != "source_file") {
                self.facts.local_types.push(cgg_core::LocalType {
                    var_name,
                    type_name: String::new(),
                    scope_byte: scope.end_byte() as u32,
                    type_module: String::new(),
                });
            }
            return;
        }

        // A local named like an import binding shadows the package from
        // here to the end of its block.
        if let Some(scope) = node.parent().filter(|p| p.kind() != "source_file") {
            let mut c = left.walk();
            let names: Vec<String> = if left.kind() == "expression_list" {
                left.named_children(&mut c)
                    .filter(|n| n.kind() == "identifier")
                    .map(|n| self.text(n).to_string())
                    .collect()
            } else {
                vec![var_name.clone()]
            };
            let shadowing: Vec<String> =
                names.into_iter().filter(|n| self.imports_bind(n)).collect();
            for name in shadowing {
                self.push_scoped_local(
                    name,
                    LOCAL_SHADOW.to_string(),
                    node.end_byte() as u32,
                    scope.end_byte() as u32,
                );
            }
        }
        // Check if RHS is a func_literal — emit as a callable
        let rhs = if right.kind() == "expression_list" {
            right.child(0)
        } else {
            Some(right)
        };
        if let Some(rhs) = rhs
            && rhs.kind() == "func_literal"
        {
            let qn = format!("{}.{var_name}", self.pkg);
            let (sl, el) = (
                (node.start_position().row as u32) + 1,
                (node.end_position().row as u32) + 1,
            );
            let vis = go_vis(&var_name);
            self.facts.definitions.push(cgg_core::DefRecord {
                simple_name: var_name.clone(),
                qualified_name: qn,
                variant: cgg_core::DefVariant::FreeFunction,
                start_line: sl,
                end_line: el,
                start_byte: node.start_byte() as u32,
                end_byte: node.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(node)),
                visibility: String::new(),
                vis,
                attributes: Vec::new(),
                ..Default::default()
            });
            return;
        }

        // Heuristic: if RHS is a call to NewFoo(), type is Foo.
        let call = if right.kind() == "expression_list" {
            right.child(0).filter(|c| c.kind() == "call_expression")
        } else if right.kind() == "call_expression" {
            Some(right)
        } else {
            None
        };
        let Some(call) = call else { return };
        let func = call.child_by_field_name("function");
        let Some(func) = func else { return };
        let func_name = self.text(func);
        let type_name = if func_name.starts_with("New") && func_name.len() > 3 {
            func_name[3..].to_string()
        } else if func_name.starts_with("new") && func_name.len() > 3 {
            let rest = &func_name[3..];
            if rest.starts_with(char::is_uppercase) {
                rest.to_string()
            } else {
                return;
            }
        } else {
            return;
        };
        if !type_name.starts_with(char::is_uppercase) {
            return;
        }
        self.facts.local_types.push(cgg_core::LocalType {
            var_name,
            type_name,
            scope_byte: node.start_byte() as u32,
            type_module: String::new(),
        });
    }

    /// A parameter named like an import binding (`c *app.RequestContext`
    /// in a file importing `c ".../client"`) shadows the package for the
    /// function's body: recorded as a local from the body's start — its
    /// package-qualified type when it has one, else `<local>` — ended at
    /// the body's end by an untyped entry.
    fn record_param_shadows(&mut self, node: Node) {
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let lists = [
            node.child_by_field_name("receiver"),
            node.child_by_field_name("parameters"),
        ];
        // `func F[T any](url T)` and `func (b *Box[T]) M(url T)`: a type
        // parameter names no type.
        let mut type_params: Vec<String> = node
            .child_by_field_name("type_parameters")
            .map(|tp| {
                let mut c = tp.walk();
                tp.named_children(&mut c)
                    .flat_map(|d| {
                        let mut dc = d.walk();
                        d.children_by_field_name("name", &mut dc)
                            .map(|n| self.text(n).to_string())
                            .collect::<Vec<_>>()
                    })
                    .collect()
            })
            .unwrap_or_default();
        if let Some(recv) = node.child_by_field_name("receiver") {
            let text = self.text(recv);
            if let (Some(open), Some(close)) = (text.find('['), text.rfind(']')) {
                type_params.extend(
                    text[open + 1..close]
                        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                        .filter(|w| !w.is_empty())
                        .map(str::to_string),
                );
            }
        }
        let mut shadows: Vec<(String, String)> = Vec::new();
        for list in lists.into_iter().flatten() {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let ty = p
                    .child_by_field_name("type")
                    .map(|t| {
                        let t = self.text(t).trim_start_matches('*');
                        t.split('[').next().unwrap_or(t).trim().to_string()
                    })
                    .unwrap_or_default();
                // `url *app.URL` through an import, or `url *Q` of the
                // calling package: a named type, never a predeclared one
                // (`int`, `error`), a type parameter or a composite
                // (`[]T`, `map[K]V`, `func(…)`, `chan T`).
                let qualified = ty.split_once('.').is_some_and(|(pkg, t)| {
                    self.imports_bind(pkg) && t.starts_with(char::is_uppercase)
                });
                // The calling package's own type, written bare: a span
                // type of the body (`scoped_types`), so the file-wide
                // reading of the name, which other functions' sites fall
                // back to, never learns it.
                let own = !ty.contains('.')
                    && !ty.is_empty()
                    && ty.chars().all(|c| c.is_alphanumeric() || c == '_')
                    && !ty.starts_with(|c: char| c.is_ascii_digit())
                    && !matches!(
                        ty.as_str(),
                        "map" | "func" | "chan" | "struct" | "interface"
                    )
                    && !cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&ty.as_str())
                    && !type_params.contains(&ty)
                    && !self.imports_bind(&ty);
                let mut nc = p.walk();
                for n in p.children_by_field_name("name", &mut nc) {
                    let name = self.text(n).to_string();
                    if self.imports_bind(&name) {
                        if own {
                            self.facts.scoped_types.push(cgg_core::ScopedType {
                                name: name.clone(),
                                type_name: ty.clone(),
                                start_byte: body.start_byte() as u32,
                                end_byte: body.end_byte() as u32,
                            });
                        }
                        let ty = if qualified {
                            ty.clone()
                        } else {
                            LOCAL_SHADOW.to_string()
                        };
                        shadows.push((name, ty));
                    }
                }
            }
        }
        for (name, ty) in shadows {
            self.push_scoped_local(
                name,
                ty,
                body.start_byte() as u32,
                body.end_byte() as u32,
            );
        }
    }

    /// A local typed `ty` from `start` to `end` (its block's end, where an
    /// untyped entry ends it).
    fn push_scoped_local(
        &mut self,
        var_name: String,
        type_name: String,
        start: u32,
        end: u32,
    ) {
        self.facts.local_types.push(cgg_core::LocalType {
            var_name: var_name.clone(),
            type_name,
            scope_byte: start,
            type_module: String::new(),
        });
        self.facts.local_types.push(cgg_core::LocalType {
            var_name,
            type_name: String::new(),
            scope_byte: end,
            type_module: String::new(),
        });
    }

    /// The first identifier an assignment's left side binds (`r` in `r,
    /// err := …`), when it is a plain identifier.
    fn first_assigned(left: Node) -> Option<Node> {
        let first = if left.kind() == "expression_list" {
            left.named_child(0)?
        } else {
            left
        };
        (first.kind() == "identifier").then_some(first)
    }

    /// The first value of an assignment's right side.
    fn first_value(right: Node) -> Option<Node> {
        if right.kind() == "expression_list" {
            right.named_child(0)
        } else {
            Some(right)
        }
    }

    /// `f(…)` → `f()`: a value made by a bare call, which in Go names a
    /// function of the calling package. The resolver reads that
    /// function's declared result (WS27). Not a predeclared function
    /// (`make`, `new`), nor a parameter of an enclosing function (a
    /// function value; the resolver drops other locals the same way). A
    /// `v := NewFoo()` reads `NewFoo`'s declared result too, and `Foo`
    /// only when it declares none (`drop_go_calls_through_locals`).
    fn same_package_call(&self, rhs: Node) -> Option<String> {
        if rhs.kind() != "call_expression" {
            return None;
        }
        let func = rhs.child_by_field_name("function")?;
        if func.kind() != "identifier" {
            return None;
        }
        let name = self.text(func);
        if name.is_empty()
            || name == "_"
            || cgg_core::stdlib::GO_BUILTIN_FUNCS.contains(&name)
            || self
                .param_frames
                .iter()
                .any(|(ps, _)| ps.iter().any(|p| p == name))
        {
            return None;
        }
        Some(format!("{name}()"))
    }

    /// `pkg.F(…)` → `pkg.F()`, `pkg.T{…}` / `&pkg.T{…}` → `pkg.T`, where
    /// `pkg` is a name this file's imports bind (a method call on a
    /// variable, `r.Clone()`, is not a package's doing).
    fn package_made_type(&self, rhs: Node) -> Option<String> {
        match rhs.kind() {
            "call_expression" => {
                let func = rhs.child_by_field_name("function")?;
                if func.kind() != "selector_expression" {
                    return None;
                }
                let operand = func.child_by_field_name("operand")?;
                let field = func.child_by_field_name("field")?;
                if operand.kind() != "identifier"
                    || !self.imports_bind(self.text(operand))
                {
                    return None;
                }
                Some(format!("{}.{}()", self.text(operand), self.text(field)))
            }
            "unary_expression" => {
                let operand = rhs.child_by_field_name("operand")?;
                if rhs.child(0).map(|c| c.kind()) != Some("&") {
                    return None;
                }
                (operand.kind() == "composite_literal")
                    .then(|| self.package_made_type(operand))
                    .flatten()
            }
            "composite_literal" => {
                let ty = rhs.child_by_field_name("type")?;
                // `&T{}` / `T{}` / `T[X]{}` of the calling package: the
                // type itself (a slice, map or array literal names none).
                let own = match ty.kind() {
                    "type_identifier" => Some(ty),
                    "generic_type" => ty
                        .child_by_field_name("type")
                        .filter(|t| t.kind() == "type_identifier"),
                    _ => None,
                };
                if let Some(own) = own {
                    let t = self.text(own).trim();
                    return (!t.is_empty()
                        && t != "_"
                        && !cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&t))
                    .then(|| t.to_string());
                }
                if ty.kind() != "qualified_type" {
                    return None;
                }
                let t = self.text(ty);
                let t = t.split('[').next().unwrap_or(t).trim();
                let pkg = t.split('.').next().unwrap_or("");
                self.imports_bind(pkg).then(|| t.to_string())
            }
            _ => None,
        }
    }

    /// Whether an `import` of this file binds `name`: its alias, or the
    /// package name the path implies (last element, a `.vN`/`/vN` major
    /// version and a `go-` prefix dropped).
    fn imports_bind(&self, name: &str) -> bool {
        self.import_of(name).is_some()
    }

    /// The path of the import that binds `name` ([`Self::imports_bind`]).
    fn import_of(&self, name: &str) -> Option<&str> {
        self.facts
            .imports
            .iter()
            .filter(|i| i.kind == "import")
            .find(|i| {
                let alias = i.alias.trim();
                if !alias.is_empty() {
                    return alias == name;
                }
                let path = i.path.trim();
                let mut segs = path.rsplit('/');
                let mut last = segs.next().unwrap_or(path);
                let is_major = |s: &str| {
                    s.len() >= 2
                        && s.starts_with('v')
                        && s[1..].chars().all(|c| c.is_ascii_digit())
                };
                if is_major(last) {
                    last = segs.next().unwrap_or(last);
                }
                if let Some((stem, v)) = last.rsplit_once('.')
                    && is_major(v)
                {
                    last = stem;
                }
                last == name || last.strip_prefix("go-") == Some(name)
            })
            .map(|i| i.path.trim())
    }

    fn ref_from_call(&mut self, node: Node) -> Option<RefRecord> {
        let func = node.child_by_field_name("function")?;
        let mut typed_receiver = false;
        let (name, recv) = match func.kind() {
            "identifier" => (self.text(func).to_string(), String::new()),
            "selector_expression" => {
                let operand = func.child_by_field_name("operand")?;
                let field = func.child_by_field_name("field")?;
                // `(f).M()`, `(*p).M()`, `(&T{}).M()`, `T{A: 1}.M()`,
                // `v.(T).M()`: the value or the type the receiver's shape
                // stands for (`crate::receiver`).
                let p = crate::receiver::peel("go", operand, self.source);
                let recv = match p.type_name() {
                    Some(t) => {
                        typed_receiver = true;
                        t
                    }
                    None => self.text(p.node).to_string(),
                };
                (self.text(field).to_string(), recv)
            }
            // `F[int](a, b)`: an instantiation with more than one argument
            // parses as a call through an index expression.
            "index_expression" => self.instantiated_function(func)?,
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        let site_line = (node.start_position().row as u32) + 1;
        Some(RefRecord {
            name,
            receiver_hint: recv,
            site_line,
            site_byte: node.start_byte() as u32,
            typed_receiver,
            ..Default::default()
        })
    }
}

impl Walker<'_> {
    /// `F[int](x)` / `pkg.F[*T](err)` parsed as a conversion to the
    /// generic type `F[int]`: the call of `F` it is when `F` is a
    /// function. Only a generic head qualifies; `T(x)` is an ordinary
    /// call expression already.
    fn ref_from_generic_conversion(&self, node: Node) -> Option<RefRecord> {
        let ty = node.child_by_field_name("type")?;
        if ty.kind() != "generic_type" {
            return None;
        }
        let head = ty.child_by_field_name("type")?;
        let (name, recv) = match head.kind() {
            "type_identifier" => (self.text(head).to_string(), String::new()),
            // `x.f[k](v)` reads the same way when `x` is a value; Go
            // methods take no type parameters, so only a package qualifies.
            "qualified_type" => {
                let pkg = self.text(head.child_by_field_name("package")?);
                if !self.imports_bind(pkg) {
                    return None;
                }
                (
                    self.text(head.child_by_field_name("name")?).to_string(),
                    pkg.to_string(),
                )
            }
            _ => return None,
        };
        if name.is_empty() {
            return None;
        }
        Some(RefRecord {
            name,
            receiver_hint: recv,
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            ..Default::default()
        })
    }

    /// The function an index-expression callee instantiates, as
    /// `(name, receiver)`: `F[int]` → `F`, `pkg.F[int]` → `F` through
    /// `pkg`. Go methods take no type parameters, so a selector head is
    /// an instantiation only through an imported package; an index that
    /// is a literal, call or operator expression is an element read
    /// (`handlers[0](x)`), never type arguments.
    fn instantiated_function(&self, func: Node) -> Option<(String, String)> {
        let index = func.child_by_field_name("index")?;
        let type_like = match index.kind() {
            "identifier" | "type_identifier" | "generic_type" | "qualified_type" => true,
            "selector_expression" => index
                .child_by_field_name("operand")
                .is_some_and(|o| o.kind() == "identifier"),
            "unary_expression" => {
                index.child(0).is_some_and(|op| op.kind() == "*")
                    && index.child_by_field_name("operand").is_some_and(|o| {
                        matches!(o.kind(), "identifier" | "selector_expression")
                    })
            }
            _ => false,
        };
        if !type_like {
            return None;
        }
        let operand = func.child_by_field_name("operand")?;
        match operand.kind() {
            "identifier" => Some((self.text(operand).to_string(), String::new())),
            "selector_expression" => {
                let pkg = operand.child_by_field_name("operand")?;
                let field = operand.child_by_field_name("field")?;
                (pkg.kind() == "identifier" && self.imports_bind(self.text(pkg)))
                    .then(|| (self.text(field).to_string(), self.text(pkg).to_string()))
            }
            _ => None,
        }
    }
}

/// The type a Go plugin records for a local whose type is unknown but
/// which shadows an imported package's name (not an identifier, so it
/// never names a type).
pub(crate) const LOCAL_SHADOW: &str = "<local>";

fn line_range(n: Node) -> (u32, u32) {
    let s = (n.start_position().row as u32) + 1;
    let e = (n.end_position().row as u32) + 1;
    (s, e)
}

/// Go's visibility rule *is* the identifier's first letter — this is
/// exact, not a heuristic.
fn go_vis(simple: &str) -> cgg_core::Vis {
    match simple.chars().next() {
        Some(c) if c.is_uppercase() => cgg_core::Vis::Public,
        _ => cgg_core::Vis::Internal,
    }
}

/// `TestXxx`/`BenchmarkXxx`/`FuzzXxx`/`ExampleXxx` — the harness
/// conventions. Requires more than the bare prefix so `Test` itself and
/// `Testing` do not qualify.
fn go_test_role(simple: &str) -> Option<cgg_core::TestRole> {
    if simple == "TestMain" {
        return Some(cgg_core::TestRole::Fixture);
    }
    for pfx in ["Test", "Benchmark", "Fuzz", "Example"] {
        if let Some(rest) = simple.strip_prefix(pfx)
            && rest.chars().next().is_some_and(|c| c.is_uppercase())
        {
            return Some(cgg_core::TestRole::Case);
        }
    }
    None
}

/// The type of a composite literal's braces: its own, or for elided ones
/// (`[]*cobra.Command{{…}}`) the element type of the literal around them.
fn literal_type(braces: Node) -> Option<Node> {
    let mut parent = braces.parent()?;
    if parent.kind() == "composite_literal" {
        return parent.child_by_field_name("type");
    }
    while matches!(parent.kind(), "literal_element" | "keyed_element") {
        parent = parent.parent()?;
    }
    if parent.kind() != "literal_value" {
        return None;
    }
    let container = literal_type(parent)?;
    container
        .child_by_field_name("element")
        .or_else(|| container.child_by_field_name("value"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_go::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        GoPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.go"),
            &tree,
            src.as_bytes(),
        )
    }

    /// R7: a generic type's methods keep their owner — `func (m *Map[K,
    /// V]) ReplaceKey` is `pkg.Map.ReplaceKey`, not `pkg.ReplaceKey`.
    #[test]
    fn generic_receiver_keeps_its_type() {
        let f = extract(
            "package ordered\n\ntype Map[K comparable, V any] struct{}\n\n\
             func (m *Map[K, V]) ReplaceKey(a, b K) bool { return true }\n\
             func (m Map[K, V]) Len() int { return 0 }\n",
        );
        let qns: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(qns, vec!["ordered.Map.ReplaceKey", "ordered.Map.Len"]);
    }

    /// FINDINGS R9: a parameter named like an import binding shadows the
    /// package over the function's body — typed when its type is another
    /// package's, else `<local>` — and an untyped entry ends it there.
    #[test]
    fn a_parameter_shadowing_an_import_is_scoped_to_the_body() {
        let src = "package main\n\nimport (\n\tc \"example.com/pkg/client\"\n\t\"example.com/pkg/app\"\n)\n\n\
                   func h(c *app.RequestContext) { c.JSON(200) }\n\
                   func k(c int) { _ = c }\n\
                   func u(app int) {}\n";
        let f = extract(src);
        let body = |name: &str| {
            let at = src.find(name).unwrap();
            let open = at + src[at..].find('{').unwrap();
            let close = at + src[at..].find('}').unwrap() + 1;
            (open as u32, close as u32)
        };
        let entries: Vec<(&str, &str, u32)> = f
            .local_types
            .iter()
            .map(|t| (t.var_name.as_str(), t.type_name.as_str(), t.scope_byte))
            .collect();
        let (h0, h1) = body("func h");
        let (k0, k1) = body("func k");
        let (u0, u1) = body("func u");
        assert_eq!(
            entries,
            vec![
                ("c", "app.RequestContext", h0),
                ("c", "", h1),
                ("c", LOCAL_SHADOW, k0),
                ("c", "", k1),
                ("app", LOCAL_SHADOW, u0),
                ("app", "", u1),
            ]
        );
    }

    /// R1: `x, err := x.Open()` types `x` from the end of the statement —
    /// the right side's `x` is the package.
    #[test]
    fn package_made_local_starts_after_its_statement() {
        let src = "package main\n\nimport \"example.com/x\"\n\nfunc main() {\n\tx, err := x.Open()\n\t_ = err\n}\n";
        let f = extract(src);
        let lt = f
            .local_types
            .iter()
            .find(|t| t.type_name == "x.Open()")
            .expect("typed");
        let stmt_end = src.find("x.Open()").unwrap() + "x.Open()".len();
        assert_eq!(lt.scope_byte as usize, stmt_end);
    }

    /// FINDINGS A5: a value made through an imported package is typed as
    /// written — the call, or the package-qualified type — for the
    /// resolver to follow into that package. A bare `NewFoo()` keeps the
    /// older reading; a value a variable's method returned is untyped.
    #[test]
    fn values_made_through_a_package_are_typed_as_written() {
        let f = extract(
            "package main\n\nimport \"example.com/app/jobs\"\n\n\
             func main() {\n\
             \tr := jobs.NewRunner()\n\
             \tq, err := jobs.Open(\"x\")\n\
             \tw := &jobs.Runner{}\n\
             \tz := jobs.Runner{X: 1}\n\
             \tv := NewThing()\n\
             \tm := r.Clone()\n\
             \t_, _, _, _ = q, err, w, m\n\
             }\n",
        );
        let got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|t| !t.type_name.is_empty())
            .map(|t| (t.var_name.as_str(), t.type_name.as_str()))
            .collect();
        // Each package-made value is also closed where its block ends.
        assert!(
            f.local_types
                .iter()
                .any(|t| t.var_name == "r" && t.type_name.is_empty())
        );
        assert_eq!(
            got,
            vec![
                ("r", "jobs.NewRunner()"),
                ("q", "jobs.Open()"),
                ("w", "jobs.Runner"),
                ("z", "jobs.Runner"),
                ("v", "NewThing()"),
            ]
        );
    }

    /// WS27: a value made by a bare call is typed as the call (`f()`), for
    /// the resolver to read the calling package's function (a `NewFoo()`
    /// too: its declared result, else `Foo`); a predeclared function and a
    /// parameter called as a function are not.
    #[test]
    fn values_made_by_a_bare_call_are_typed_as_the_call() {
        let f = extract(
            "package main\n\n\
             func use(fn func() int) {\n\
             \tc, err := getCronMap(\"x\")\n\
             \tm := make(map[string]int)\n\
             \tv := fn()\n\
             \tt := NewThing()\n\
             \t_, _, _, _, _ = c, err, m, v, t\n\
             }\n",
        );
        let got: Vec<(&str, &str)> = f
            .local_types
            .iter()
            .filter(|t| !t.type_name.is_empty())
            .map(|t| (t.var_name.as_str(), t.type_name.as_str()))
            .collect();
        assert_eq!(got, vec![("c", "getCronMap()"), ("t", "NewThing()")]);
    }

    /// `x := &T{}` / `y := T{}` of the calling package: a scoped type
    /// over the declaring block; slice and map literals name no type.
    #[test]
    fn own_package_composite_literals_are_scoped_types() {
        let f = extract(
            "package main\n\n\
             func use() {\n\
             \tx := &T{}\n\
             \ty := T{A: 1}\n\
             \ts := []int{1}\n\
             \tm := map[string]int{}\n\
             \t_, _, _, _ = x, y, s, m\n\
             }\n",
        );
        let got: Vec<(&str, &str)> = f
            .scoped_types
            .iter()
            .map(|t| (t.name.as_str(), t.type_name.as_str()))
            .collect();
        assert_eq!(got, vec![("x", "T"), ("y", "T")]);
        assert!(f.scoped_types.iter().all(|t| t.end_byte as usize <= 150));
    }

    #[test]
    fn inline_route_handler_gets_a_node() {
        let f = extract(
            "package main\n\nfunc main() {\n\tm := martini.Classic()\n\tm.Get(\"/\", func() string {\n\t\treturn render()\n\t})\n\tsort.Slice(xs, func(i, j int) bool { return xs[i] < xs[j] })\n}\n",
        );
        let synth: Vec<_> = f
            .definitions
            .iter()
            .filter(|d| d.attributes.iter().any(|a| a == "synthetic"))
            .collect();
        assert_eq!(synth.len(), 1, "{:?}", f.definitions);
        assert_eq!(synth[0].qualified_name, "main.handler_at_5");
        let r = f
            .references
            .iter()
            .find(|r| r.name == "handler_at_5")
            .expect("value ref to the handler");
        assert_eq!(r.context, "m.Get");
        assert_eq!(r.route, "/");
    }

    #[test]
    fn free_function() {
        let f = extract("package pkg\n\nfunc Plain() {}\n");
        assert!(
            f.definitions
                .iter()
                .any(|d| d.qualified_name == "pkg.Plain")
        );
    }

    #[test]
    fn method_qualified_name_has_receiver_type() {
        let src = r#"
package pkg

type T struct {}
func (t *T) Do() {}
func (t T) Helper() {}
"#;
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"pkg.T.Do"), "got: {names:?}");
        assert!(names.contains(&"pkg.T.Helper"), "got: {names:?}");
    }

    #[test]
    fn imports_captured() {
        let src = r#"
package pkg
import (
    "fmt"
    al "other/lib"
    _ "blanked"
)
"#;
        let f = extract(src);
        let imports: Vec<(String, String)> = f
            .imports
            .iter()
            .filter(|i| i.kind == "import")
            .map(|i| (i.path.clone(), i.alias.clone()))
            .collect();
        assert!(imports.contains(&("fmt".into(), "".into())));
        assert!(imports.contains(&("other/lib".into(), "al".into())));
        assert!(imports.contains(&("blanked".into(), "_".into())));
    }

    #[test]
    fn call_expressions_captured() {
        let src = r#"
package pkg
import "fmt"
func Do() {
    Helper()
    fmt.Println("hi")
}
func Helper() {}
"#;
        let f = extract(src);
        let ref_names: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(ref_names.contains(&"Helper"));
        assert!(ref_names.contains(&"Println"));
        let fmt_ref = f.references.iter().find(|r| r.name == "Println").unwrap();
        assert_eq!(fmt_ref.receiver_hint, "fmt");
    }

    #[test]
    fn package_root_marker_emitted() {
        let f = extract("package alpha\n\nfunc X() {}\n");
        let pkg = f.imports.iter().find(|i| i.kind == "package-root").unwrap();
        assert_eq!(pkg.path, "alpha");
    }

    fn calls_of(f: &FileFacts) -> Vec<(String, String)> {
        f.references
            .iter()
            .map(|r| (r.name.clone(), r.receiver_hint.clone()))
            .collect()
    }

    /// C1: an explicitly instantiated generic call is a call, whichever
    /// way the grammar reads it: one argument parses as a conversion to
    /// a generic type, several as a call through an index expression.
    #[test]
    fn explicit_instantiation_calls_are_recorded() {
        let f = extract(
            "package p\n\nimport \"example.com/m/errs\"\n\nfunc caller(err error) {\n\tF[int](1)\n\terrs.IsA[*T](err)\n\tG[int](1, 2)\n\terrs.As[*T](err, 1)\n\tH[int, string]()\n}\n",
        );
        let calls = calls_of(&f);
        for want in [
            ("F", ""),
            ("IsA", "errs"),
            ("G", ""),
            ("As", "errs"),
            ("H", ""),
        ] {
            assert!(
                calls.contains(&(want.0.to_string(), want.1.to_string())),
                "{want:?} missing from {calls:?}"
            );
        }
    }

    /// Near-miss: element reads called as functions are not
    /// instantiations — a literal index, a value receiver's field (Go
    /// methods take no type parameters), a non-generic conversion.
    #[test]
    fn indexed_function_values_are_not_instantiations() {
        let f = extract(
            "package p\n\nfunc caller(t *T, k int) {\n\tfns[0]()\n\tt.fns[k](1)\n\tm[\"x\"](2)\n\t_ = []byte(\"s\")\n}\n",
        );
        let calls = calls_of(&f);
        assert!(calls.is_empty(), "{calls:?}");
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: an interface method spec is a declaration; a method
    // with a body is not.
    #[test]
    fn interface_method_specs_are_tagged_abstract() {
        let f = extract(
            "package a\ntype S interface { Area() float64 }\ntype Q struct{}\nfunc (q Q) Area() float64 { return 1 }\n",
        );
        assert_eq!(abstract_tags(&f, "a.S.Area"), vec![true]);
        assert_eq!(abstract_tags(&f, "a.Q.Area"), vec![false]);
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_go::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        GoPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.go"),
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

    /// WS26 (gap 25): a function or method named as a value — an
    /// argument, a composite literal's element or value, an assignment,
    /// a `var`, a return — is a reference site, recorded only when the
    /// run asks for reference sites.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "package p\n\
                   import \"example.com/m/util\"\n\
                   var table = map[string]func(){\"a\": inMap}\n\
                   func make() func() { return made }\n\
                   func (s *S) routes() { pass(s.handle) }\n\
                   func main() {\n\
                     sort.Slice(xs, less)\n\
                     _ = []func(){inSlice}\n\
                     _ = H{Fn: inStruct}\n\
                     var f func() = declared\n\
                     f = assigned\n\
                     g := aliased\n\
                     pass(util.Format, (paren))\n\
                   }\n";
        let got = value_refs(&extract_with_refs(src, true));
        let want = [
            ("", "inMap"),
            ("", "made"),
            ("s", "handle"),
            ("", "less"),
            ("", "inSlice"),
            ("", "inStruct"),
            ("", "declared"),
            ("", "assigned"),
            ("", "aliased"),
            ("util", "Format"),
            ("", "paren"),
        ];
        for (recv, name) in want {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        assert!(value_refs(&extract_with_refs(src, false)).is_empty());
    }

    /// The near misses: a string, a struct literal's field key and a
    /// composite literal's type are not references. A parameter or local
    /// named as a value is recorded here and dropped by
    /// `value_refs::prune`, because `crate::locals` binds it at the site
    /// (WS27: the plugin's own whole-function filter is gone).
    #[test]
    fn locals_strings_and_field_keys_are_not_reference_sites() {
        let src = "package p\n\
                   func use(param func()) {\n\
                     pass(param)\n\
                     loc := 1\n\
                     pass(loc)\n\
                     for _, it := range xs { pass(it) }\n\
                     pass(\"inString\")\n\
                     _ = T{Key: 1}\n\
                   }\n";
        let got = value_refs(&extract_with_refs(src, true));
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        for n in ["inString", "Key", "T"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
        let mut p = Parser::new();
        p.set_language(&tree_sitter_go::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let locals = crate::locals::collect("go", &tree, src.as_bytes());
        let facts = extract_with_refs(src, true);
        for n in ["param", "loc", "it"] {
            let site = facts
                .references
                .iter()
                .find(|r| r.value_ref && r.name == n)
                .unwrap_or_else(|| panic!("{n} not recorded"))
                .site_byte;
            assert!(
                locals
                    .iter()
                    .any(|b| b.name == n && b.start_byte <= site && site < b.end_byte),
                "{n} at {site} not bound: {locals:?}"
            );
        }
    }
}
