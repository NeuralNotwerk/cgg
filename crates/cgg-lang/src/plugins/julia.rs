//! Julia plugin — callable extraction for Julia.

use crate::LanguagePlugin;
use cgg_core::{DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct JuliaPlugin;

impl LanguagePlugin for JuliaPlugin {
    fn id(&self) -> &'static str {
        "julia"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".jl"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &["julia"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            value_refs: true,
            ..Default::default()
        }
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_julia::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "julia");
        let mut w = JuliaWalker {
            ctx,
            source,
            facts: &mut facts,
            scope: Vec::new(),
            in_signature: false,
            modules: Vec::new(),
            scopes: cgg_core::JuliaScopes::default(),
            frames: Vec::new(),
            guesses: Vec::new(),
            in_struct: false,
            struct_macro: None,
        };
        w.walk(tree.root_node());
        let scopes = std::mem::take(&mut w.scopes);
        // A module of a file declaring several has its own `using`s: one
        // beside it does not see them. A file's only module is the file.
        let modules = std::mem::take(&mut w.modules);
        if modules.len() > 1 {
            for imp in &mut facts.imports {
                imp.scope = modules
                    .iter()
                    .filter(|(s, e)| *s <= imp.site_byte && imp.site_byte < *e)
                    .min_by_key(|(s, e)| e - s)
                    .copied();
            }
        }
        if scopes != cgg_core::JuliaScopes::default() {
            facts.julia_scopes = Some(Box::new(scopes));
        }
        facts
    }
}

struct JuliaWalker<'a> {
    ctx: &'a crate::ExtractCtx<'a>,
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Inside a function signature: its parameters are no values.
    in_signature: bool,
    /// The span of every module declared in the file.
    modules: Vec<(u32, u32)>,
    scopes: cgg_core::JuliaScopes,
    /// The functions around the node walked, the innermost last.
    frames: Vec<Frame>,
    /// Types taken from a variable, until its function is read whole.
    guesses: Vec<Guess>,
    /// Inside a `struct`, where `new` is no function.
    in_struct: bool,
    /// The macro the next `struct` is written under: whether it is `@kwdef`.
    struct_macro: Option<bool>,
}

/// A function being read: the type of each variable it binds, empty for one
/// that is not known.
#[derive(Default)]
struct Frame {
    types: HashMap<String, String>,
    /// How many guesses were open where it begins.
    first_guess: usize,
}

/// A call whose callee (`arg` is `None`) or argument got its type from the
/// variable `name` of the frame at `depth`.
struct Guess {
    call: usize,
    arg: Option<usize>,
    name: String,
    depth: usize,
}

/// What the head of a definition says.
struct Head {
    name: String,
    braces: bool,
    called_type: String,
}

impl<'a> JuliaWalker<'a> {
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
        if self.ctx.reference_sites
            && (!self.in_signature || node.kind() == "named_argument")
        {
            self.capture_value_positions(node);
        }
        match node.kind() {
            "module_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_string();
                    if !name.is_empty() {
                        self.modules
                            .push((node.start_byte() as u32, node.end_byte() as u32));
                        self.scopes.modules.push(cgg_core::JuliaModule {
                            name: name.clone(),
                            start_byte: node.start_byte() as u32,
                            end_byte: node.end_byte() as u32,
                        });
                        self.scope.push(name);
                        self.walk_children(node);
                        self.scope.pop();
                        return;
                    }
                }
                self.walk_children(node);
                return;
            }
            // `struct Circle … end`: a type, whose default constructor is
            // no callable of the file (`Circle(r::Int) = Circle(Float64(r))`
            // calls it, not itself).
            "struct_definition" => {
                if let Some(head) = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "type_head")
                {
                    let name: String = self
                        .text(head)
                        .trim_start()
                        .chars()
                        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '!')
                        .collect();
                    if !name.is_empty() {
                        self.record_type(node, head, &name);
                        if !self.facts.type_names.contains(&name) {
                            self.facts.type_names.push(name);
                        }
                    }
                }
                let outer = std::mem::replace(&mut self.in_struct, true);
                self.walk_children(node);
                self.in_struct = outer;
                return;
            }
            "abstract_definition" => {
                if let Some(head) = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "type_head")
                {
                    let name = base_name(self.text(head)).to_string();
                    if !name.is_empty() {
                        self.record_type(node, head, &name);
                    }
                }
                return;
            }
            "function_definition" => {
                let sig = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "signature");
                if let Some(sig) = sig {
                    let head = sig
                        .named_child(0)
                        .map(short_form_head)
                        .filter(|h| h.kind() == "call_expression");
                    if let Some(n) =
                        sig.named_child(0).filter(|n| n.kind() == "identifier")
                    {
                        let name = self.text(n).to_string();
                        self.scopes.generics.push((name, node.start_byte() as u32));
                    }
                    match head.and_then(|h| self.head(h)) {
                        Some(h) => self.record_method(node, sig, h),
                        // A name computed by a macro (`function $f(x)`).
                        None => {
                            let text = self.text(sig);
                            let name = text.split_once('(').map_or("", |(n, _)| n);
                            let name = name.trim().to_string();
                            if !name.is_empty() {
                                self.record_def(node, &name, DefVariant::FreeFunction);
                            }
                        }
                    }
                }
                // The signature `foo(x)` parses as a call to `foo`: walking
                // it as one recorded every function as calling itself.
                // Only its arguments (default values) are walked.
                self.enter(node);
                let mut c = node.walk();
                for child in node.children(&mut c) {
                    if child.kind() == "signature" {
                        self.walk_signature(child);
                    } else {
                        self.walk(child);
                    }
                }
                self.leave();
                return;
            }
            "short_function_definition" => {
                if let Some(name_node) = node.child_by_field_name("name") {
                    let name = self.text(name_node).to_string();
                    if !name.is_empty() {
                        self.record_def(node, &name, DefVariant::FreeFunction);
                    }
                }
                self.walk_children(node);
                return;
            }
            // `macro m(ex) … end` defines `@m`.
            "macro_definition" => {
                let sig = node
                    .children(&mut node.walk())
                    .find(|c| c.kind() == "signature");
                if let Some(head) = sig
                    .and_then(|s| s.named_child(0))
                    .filter(|h| h.kind() == "call_expression")
                    && let Some(name) =
                        head.named_child(0).filter(|n| n.kind() == "identifier")
                {
                    let name = format!("@{}", self.text(name));
                    self.record_def(node, &name, DefVariant::FreeFunction);
                }
                self.enter(node);
                let mut c = node.walk();
                for child in node.children(&mut c) {
                    if child.kind() == "signature" {
                        self.walk_signature(child);
                    } else {
                        self.walk(child);
                    }
                }
                self.leave();
                return;
            }
            "export_statement" => {
                let mut c = node.walk();
                for n in node.named_children(&mut c) {
                    if matches!(n.kind(), "identifier" | "macro_identifier" | "operator")
                    {
                        let name = self.text(n).to_string();
                        self.scopes.exports.push((name, n.start_byte() as u32));
                    } else if n.kind() == "interpolation_expression" {
                        self.scopes
                            .exports
                            .push((String::new(), n.start_byte() as u32));
                    }
                }
                return;
            }
            "using_statement" | "import_statement" => {
                self.record_import(node);
                return;
            }
            // `f(x) = 2x` — the short form, and the idiomatic way to
            // write a dispatch method. The grammar produces a plain
            // `assignment` whose left side is a `call_expression`, not
            // the `short_function_definition` the arm above looks for,
            // so every one-line method was invisible: absent as a
            // definition, and its head counted as a call to itself.
            "assignment" => {
                if let Some(lhs) = node.named_child(0)
                    && let call = short_form_head(lhs)
                    && call.kind() == "call_expression"
                    && let Some(head) = self.head(call)
                {
                    self.record_method(node, lhs, head);
                    self.enter(node);
                    // The left is the signature: only the default values in
                    // it are walked, never the head.
                    self.walk_signature(lhs);
                    for i in 1..node.named_child_count() {
                        if let Some(rhs) = node.named_child(i as u32) {
                            self.walk(rhs);
                        }
                    }
                    self.leave();
                    return;
                }
                // `a ⊗ b = …` defines the operator.
                if let Some(lhs) = node.named_child(0).map(short_form_head)
                    && let Some(op) = self.operator(lhs).map(str::to_string)
                {
                    self.record_def(node, &op, DefVariant::FreeFunction);
                    self.enter(node);
                    if let Some(rhs) = node.named_child(2) {
                        self.walk(rhs);
                    }
                    self.leave();
                    return;
                }
                self.record_named_closure(node);
                self.walk_children(node);
                self.assigned(node);
                return;
            }
            "compound_assignment_expression" | "for_binding" | "let_binding" => {
                self.walk_children(node);
                if let Some(t) = node.named_child(0) {
                    self.forget(t);
                }
                return;
            }
            "catch_clause" => {
                self.walk_children(node);
                if let Some(e) = node.named_child(0) {
                    self.forget(e);
                }
                return;
            }
            "arrow_function_expression" | "do_clause" => {
                self.enter(node);
                self.walk_children(node);
                self.leave();
                return;
            }
            // `path"a/b"` runs the macro `@path_str`.
            "prefixed_string_literal" => {
                if let Some(prefix) = node.named_child(0) {
                    self.scopes.deferred.push(RefRecord {
                        name: format!("@{}_str", self.text(prefix)),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                }
                self.walk_children(node);
                return;
            }
            "broadcast_call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            "binary_expression" => {
                self.record_applied(node);
                self.walk_children(node);
                return;
            }
            "call_expression" => {
                self.record_include(node);
                self.record_call(node);
                self.record_invoke(node);
                if let Some(callee) = node.named_child(0) {
                    let context = self.text(callee).to_string();
                    self.capture_registrar(node, &context);
                }
                self.walk_children(node);
                return;
            }
            // `@get "/x" function(req) … end`, `@get("/y", handler)`: a
            // macro registering a handler (Oxygen's routes, `@cron`).
            "macrocall_expression" => {
                let written = node
                    .named_children(&mut node.walk())
                    .take(2)
                    .find(|m| m.kind() == "macro_identifier");
                if let Some(m) = written {
                    let name = self.source[node.start_byte()..m.end_byte()].to_vec();
                    let name = String::from_utf8(name).unwrap_or_default();
                    self.scopes.deferred.push(RefRecord {
                        name,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                    self.struct_macro = Some(self.text(m) == "@kwdef");
                }
                if let Some(m) = node
                    .named_child(0)
                    .filter(|m| m.kind() == "macro_identifier")
                {
                    let context = self.text(m).trim_start_matches('@').to_string();
                    self.capture_registrar(node, &context);
                }
                if node.named_children(&mut node.walk()).take(2).any(|m| {
                    m.kind() == "macro_identifier" && self.text(m) == "@reexport"
                }) {
                    self.scopes
                        .reexports
                        .push((node.start_byte() as u32, node.end_byte() as u32));
                }
                self.walk_children(node);
                self.struct_macro = None;
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Functions used as values, when the run records reference sites: a
    /// call's or macro's argument (positional or keyword: `ODEProblem(f!,
    /// u0)`, `solve(p; callback = cb)`), the right side of `=`, a
    /// `return`'s value, vector and tuple elements and a pair's value
    /// (`"a" => f`). Recorded as the call would be — `f` bare, `M.f`
    /// whole — marked `value_ref`. Names a local or parameter binds are
    /// dropped through the Julia locals (`value_refs::prune`).
    fn capture_value_positions(&mut self, node: Node) {
        let mut values: Vec<Node> = Vec::new();
        match node.kind() {
            "argument_list" | "macro_argument_list" => {
                // A do-block's or an anonymous function's parameter list
                // binds names; it holds no values.
                if node.parent().is_some_and(|p| {
                    matches!(
                        p.kind(),
                        "do_clause" | "signature" | "arrow_function_expression"
                    )
                }) {
                    return;
                }
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "named_argument" {
                        let n = ch.named_child_count();
                        if n >= 2
                            && let Some(v) = ch.named_child(n as u32 - 1)
                        {
                            values.push(v);
                        }
                    } else {
                        values.push(ch);
                    }
                }
            }
            // A parameter's default (`hook = move_vars`).
            "named_argument" if self.in_signature => {
                values.extend(node.named_child(node.named_child_count() as u32 - 1));
            }
            "assignment" => {
                // `f(x) = …` defines; only a plain binding's value counts.
                if node
                    .named_child(0)
                    .map(short_form_head)
                    .is_some_and(|l| l.kind() == "call_expression")
                {
                    return;
                }
                let n = node.named_child_count();
                if n >= 2
                    && let Some(v) = node.named_child(n as u32 - 1)
                {
                    values.push(v);
                }
            }
            "return_statement" | "vector_expression" | "tuple_expression" => {
                let mut c = node.walk();
                values.extend(node.named_children(&mut c));
            }
            "binary_expression" => {
                if node
                    .child_by_field_name("operator")
                    .or_else(|| node.child(1))
                    .is_some_and(|o| self.text(o) == "=>")
                    && let Some(v) = node.named_child(node.named_child_count() as u32 - 1)
                {
                    values.push(v);
                }
            }
            _ => return,
        }
        for v in values {
            if let Some(name) = self.value_name(v) {
                self.facts.references.push(RefRecord {
                    name,
                    receiver_hint: String::new(),
                    site_line: (v.start_position().row as u32) + 1,
                    site_byte: v.start_byte() as u32,
                    value_ref: true,
                    ..Default::default()
                });
            }
        }
    }

    /// The function a value position names: a bare identifier or a dotted
    /// path (`M.f`), written as a call to it would be.
    fn value_name(&self, v: Node) -> Option<String> {
        let ok = match v.kind() {
            "identifier" => true,
            "field_expression" => is_dotted_name(v),
            _ => false,
        };
        if !ok {
            return None;
        }
        let t = self.text(v).trim();
        // `nothing`, `true`, `missing` and friends are no functions.
        if t.is_empty() || matches!(t, "nothing" | "missing" | "true" | "false" | "end") {
            return None;
        }
        Some(t.to_string())
    }

    /// Capture the argument slots of a registration-shaped call or macro —
    /// shapes B and C of the framework design: `route("/p", handler)`,
    /// `HTTP.register!(r, "GET", "/p", handler)`, `@get "/x" function(req)
    /// … end`, `route("/w") do … end`. Gated on the registrar verb; the
    /// rule engine gates every record on detected imports.
    fn capture_registrar(&mut self, node: Node, context: &str) {
        let verb = super::registrar::last_segment(context);
        if !self.ctx.is_registrar_verb(verb) {
            return;
        }
        let mut items: Vec<Node> = Vec::new();
        let mut do_clause: Option<Node> = None;
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            match ch.kind() {
                "argument_list" | "macro_argument_list" => {
                    let mut c2 = ch.walk();
                    for a in ch.named_children(&mut c2) {
                        if a.kind() == "named_argument" {
                            let n = a.named_child_count();
                            if n >= 2
                                && let Some(v) = a.named_child(n as u32 - 1)
                            {
                                items.push(v);
                            }
                        } else {
                            items.push(a);
                        }
                    }
                }
                "do_clause" => do_clause = Some(ch),
                _ => {}
            }
        }
        // The route: the leading literals, joined (`GET /p`), else the
        // first number (`@repeat 5 …`).
        let strings: Vec<String> = items
            .iter()
            .filter(|n| n.kind() == "string_literal")
            .map(|n| super::registrar::unquote(self.text(*n)))
            .filter(|s| !s.is_empty())
            .take(2)
            .collect();
        let route = if strings.is_empty() {
            items
                .iter()
                .find(|n| matches!(n.kind(), "integer_literal" | "float_literal"))
                .map(|n| self.text(*n).to_string())
                .unwrap_or_default()
        } else {
            strings.join(" ")
        };
        let mut out: Vec<RefRecord> = Vec::new();
        for arg in &items {
            // A call written as the handler (`route("/x", make_handler(db))`)
            // may build it: recorded for the framework pass, which enters
            // the callee only when it returns a function written inside it
            // (`cgg_resolve::factories`).
            if !route.is_empty()
                && arg.kind() == "call_expression"
                && let Some(callee) = arg.named_child(0)
                && matches!(callee.kind(), "identifier" | "field_expression")
            {
                let name = super::registrar::last_segment(self.text(callee)).to_string();
                if !name.is_empty() {
                    self.facts.handler_factories.push(cgg_core::HandlerFactory {
                        record: RefRecord {
                            name,
                            receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                            site_line: (arg.start_position().row as u32) + 1,
                            site_byte: arg.start_byte() as u32,
                            context: context.to_string(),
                            route: route.clone(),
                            ..Default::default()
                        },
                        end_byte: arg.end_byte() as u32,
                    });
                }
            }
            if let Some(name) = self.value_name(*arg) {
                out.push(RefRecord {
                    name,
                    receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                    site_line: (arg.start_position().row as u32) + 1,
                    site_byte: arg.start_byte() as u32,
                    context: context.to_string(),
                    route: route.clone(),
                    ..Default::default()
                });
            }
        }
        self.facts.references.extend(out);
        if route.is_empty() {
            return;
        }
        let closures = items
            .iter()
            .copied()
            .filter(|n| is_anonymous_function(*n))
            .chain(do_clause);
        for arg in closures.collect::<Vec<_>>() {
            let line = (arg.start_position().row as u32) + 1;
            let simple = format!("handler_at_{line}");
            let qn = self.qn(&simple);
            self.facts.definitions.push(DefRecord {
                simple_name: simple.clone(),
                qualified_name: qn,
                variant: DefVariant::NamedClosure,
                start_line: line,
                end_line: (arg.end_position().row as u32) + 1,
                start_byte: arg.start_byte() as u32,
                end_byte: arg.end_byte() as u32,
                signature_hint: super::extract_signature(self.text(arg)),
                visibility: String::new(),
                attributes: vec!["synthetic".to_string()],
                ..Default::default()
            });
            self.facts.references.push(RefRecord {
                name: simple,
                receiver_hint: cgg_core::VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: arg.start_byte() as u32,
                context: context.to_string(),
                route: route.clone(),
                ..Default::default()
            });
        }
    }

    /// Walk a function signature without its head: the outermost call
    /// (`foo(x = g())`) contributes its arguments, never itself.
    fn walk_signature(&mut self, node: Node) {
        let outer = self.in_signature;
        self.in_signature = true;
        self.walk_signature_inner(node);
        self.in_signature = outer;
    }

    fn walk_signature_inner(&mut self, node: Node) {
        if node.kind() == "call_expression" {
            for i in 1..node.child_count() {
                if let Some(ch) = node.child(i as u32) {
                    self.walk(ch);
                }
            }
            return;
        }
        let mut c = node.walk();
        for child in node.children(&mut c) {
            self.walk_signature_inner(child);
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
            attributes: Vec::new(),
            ..Default::default()
        });
    }

    /// `using M`, `using .M`, `import A.B`, `import M as N`, `using M: f,
    /// g as h`. A module path is recorded as written (a relative one keeps
    /// its leading dots) under the statement's kind, its last segment the
    /// alias; each name a `M: …` list selects is an `import-name` record,
    /// path `M.f`, alias the local name.
    fn record_import(&mut self, node: Node) {
        let kind = if node.kind() == "using_statement" {
            "using"
        } else {
            "import"
        };
        let site_line = (node.start_position().row as u32) + 1;
        let site_byte = node.start_byte() as u32;
        let mut c = node.walk();
        for child in node.named_children(&mut c) {
            match child.kind() {
                "identifier" | "dotted_identifier" | "scoped_identifier"
                | "import_path" => {
                    let path = self.text(child).trim().to_string();
                    self.push_import(kind, path, None, site_line, site_byte);
                }
                // `import A.B as C`.
                "import_alias" => {
                    if let Some((path, alias)) = self.import_alias(child) {
                        self.push_import(
                            "import",
                            path,
                            Some(alias),
                            site_line,
                            site_byte,
                        );
                    }
                }
                // `using M: f, g as h` / `import M: f`: only the names
                // listed come into scope (`using M: …` does not bind `M`).
                "selected_import" => {
                    let mut sc = child.walk();
                    let mut parts = child.named_children(&mut sc);
                    let Some(module) = parts.next() else {
                        continue;
                    };
                    let module = self.text(module).trim().to_string();
                    if module.is_empty() {
                        continue;
                    }
                    for name in parts {
                        let (orig, local) = match name.kind() {
                            "identifier" | "macro_identifier" | "operator" => {
                                let t = self.text(name).trim().to_string();
                                (t.clone(), t)
                            }
                            "import_alias" => match self.import_alias(name) {
                                Some(pair) => pair,
                                None => continue,
                            },
                            _ => continue,
                        };
                        if orig.is_empty() || local.is_empty() {
                            continue;
                        }
                        self.push_import(
                            "import-name",
                            format!("{module}.{orig}"),
                            Some(local),
                            site_line,
                            site_byte,
                        );
                    }
                }
                _ => {}
            }
        }
    }

    /// `X as Y` → (X as written, Y).
    fn import_alias(&self, node: Node) -> Option<(String, String)> {
        let mut c = node.walk();
        let parts: Vec<Node> = node.named_children(&mut c).collect();
        let (first, last) = (parts.first()?, parts.last()?);
        if parts.len() < 2 {
            return None;
        }
        let path = self.text(*first).trim().to_string();
        let alias = self.text(*last).trim().to_string();
        (!path.is_empty() && !alias.is_empty()).then_some((path, alias))
    }

    fn push_import(
        &mut self,
        kind: &str,
        path: String,
        alias: Option<String>,
        site_line: u32,
        site_byte: u32,
    ) {
        if path.is_empty() {
            return;
        }
        let alias = alias.unwrap_or_else(|| {
            path.trim_start_matches('.')
                .rsplit('.')
                .next()
                .unwrap_or("")
                .to_string()
        });
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: kind.into(),
            path,
            alias,
            site_line,
            site_byte,
        });
    }

    /// `include("a.jl")`, `include(joinpath(@__DIR__, "d", "a.jl"))`: a
    /// path written out whole, below the file's own directory; an empty one
    /// for `include(path)`.
    fn record_include(&mut self, node: Node) {
        if node
            .named_child(0)
            .is_none_or(|f| self.text(f) != "include")
        {
            return;
        }
        let path = node
            .named_child(1)
            .filter(|a| a.kind() == "argument_list" && a.named_child_count() == 1)
            .and_then(|a| a.named_child(0))
            .and_then(|p| self.literal_path(p))
            .unwrap_or_default();
        self.scopes.includes.push((path, node.start_byte() as u32));
    }

    fn literal_path(&self, n: Node) -> Option<String> {
        match n.kind() {
            "string_literal" => {
                let text = n.named_child(0).filter(|_| n.named_child_count() == 1)?;
                (text.kind() == "content").then(|| self.text(text).to_string())
            }
            "call_expression" if self.text(n.named_child(0)?) == "joinpath" => {
                let args = n.named_child(1)?;
                let mut parts = Vec::new();
                let mut c = args.walk();
                for (i, a) in args.named_children(&mut c).enumerate() {
                    if i == 0 && self.text(a) == "@__DIR__" {
                        continue;
                    }
                    parts.push(self.literal_path(a)?);
                }
                (!parts.is_empty()).then(|| parts.join("/"))
            }
            _ => None,
        }
    }

    fn record_call(&mut self, node: Node) {
        let Some(mut func_node) = node.child(0) else {
            return;
        };
        // `Foo{Int}(x)`: the callee without its type parameters.
        let braces = func_node.kind() == "parametrized_type_expression";
        if braces && let Some(head) = func_node.named_child(0) {
            func_node = head;
        }
        // `(f ∘ g)(x)`: the composition's own operands are what runs.
        if func_node.kind() == "parenthesized_expression"
            && func_node
                .named_child(0)
                .is_some_and(|b| self.operator(b) == Some("∘"))
        {
            return;
        }
        // `+(a, b)`: one of Base's functions, whatever methods the tree adds.
        if func_node.kind() == "operator"
            && (self.text(func_node).is_ascii()
                || BASE_OPERATORS.contains(self.text(func_node)))
        {
            return;
        }
        let name = self.text(func_node).to_string();
        if name.is_empty() || self.in_struct && name == "new" {
            return;
        }
        let site_byte = node.start_byte() as u32;
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte,
            ..Default::default()
        });
        let computed = func_node.kind() == "call_expression";
        if !computed && !matches!(func_node.kind(), "identifier" | "field_expression") {
            return;
        }
        let mut call = cgg_core::JuliaCall {
            site_byte,
            computed,
            args: 0,
            open: false,
            braces,
            types: Vec::new(),
            callee_type: String::new(),
        };
        let index = self.scopes.calls.len();
        if computed {
            // `Model(1)(x)` calls the value `Model(1)` is.
            call.callee_type = self.built_type(func_node);
            if call.callee_type.is_empty() {
                return;
            }
        } else if func_node.kind() == "identifier"
            && let Some((t, depth)) = self.variable(self.text(func_node))
        {
            call.callee_type = t;
            self.guesses.push(Guess {
                call: index,
                arg: None,
                name: self.text(func_node).to_string(),
                depth,
            });
        }
        self.read_arguments(node, &mut call, index);
        self.scopes.calls.push(call);
    }

    /// Counts the positional arguments of a call and reads the types that
    /// are certain. A broadcast (`f.(xs)`) hands over elements.
    fn read_arguments(
        &mut self,
        node: Node,
        call: &mut cgg_core::JuliaCall,
        index: usize,
    ) {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).skip(1).collect();
        let Some(list) = children
            .iter()
            .find(|n| n.kind() == "argument_list")
            .copied()
        else {
            // `sum(f(x) for x in xs)` and forms not read.
            call.open = true;
            return;
        };
        if children.iter().any(|n| n.kind() == "do_clause") {
            call.args += 1;
            call.types.push(String::new());
        }
        let broadcast = node.kind() == "broadcast_call_expression";
        let mut c = list.walk();
        for a in list.children(&mut c) {
            match a.kind() {
                // Keyword arguments follow.
                ";" => break,
                "named_argument" | "line_comment" | "block_comment" => continue,
                "splat_expression" | "ERROR" => {
                    call.open = true;
                    // What follows is at no known position.
                    break;
                }
                _ if !a.is_named() => continue,
                _ => {}
            }
            let mut t = String::new();
            if !broadcast {
                if a.kind() == "identifier"
                    && let Some((of, depth)) = self.variable(self.text(a))
                {
                    t = of;
                    self.guesses.push(Guess {
                        call: index,
                        arg: Some(call.args as usize),
                        name: self.text(a).to_string(),
                        depth,
                    });
                } else {
                    t = self.literal_type(a);
                }
            }
            call.args += 1;
            call.types.push(t);
        }
        if call.types.iter().all(String::is_empty) {
            call.types = Vec::new();
        }
    }

    /// The type of a value written out: a literal, `Val(401)`, `T(…)`.
    fn literal_type(&self, n: Node) -> String {
        let t = match n.kind() {
            "string_literal" => "String",
            "boolean_literal" => "Bool",
            "character_literal" => "Char",
            "identifier" if self.text(n) == "nothing" => "Nothing",
            // A hexadecimal literal is unsigned, a long one wider.
            "integer_literal"
                if self.text(n).len() < 19
                    && self.text(n).chars().all(|c| c.is_ascii_digit() || c == '_') =>
            {
                "Int"
            }
            "float_literal" if !self.text(n).contains(['f', 'p', 'x']) => "Float64",
            "quote_expression"
                if n.named_child(0).is_some_and(|q| q.kind() == "identifier") =>
            {
                "Symbol"
            }
            // `MIME"text/html"` names a type.
            "prefixed_string_literal" if self.text(n).starts_with("MIME\"") => {
                return format!("Type{{{}}}", self.text(n));
            }
            "call_expression" => {
                let built = self.built_type(n);
                if built != "Val" {
                    return built;
                }
                let args = n.named_child(1).filter(|a| a.named_child_count() == 1);
                return match args.and_then(|a| a.named_child(0)) {
                    Some(v) if !self.literal_type(v).is_empty() => {
                        format!("Val{{{}}}", self.text(v))
                    }
                    _ => built,
                };
            }
            _ => "",
        };
        t.to_string()
    }

    /// `T` of `T(…)` and `T{X}(…)`. Whether it is a type at all is for
    /// the resolver, which sees every file, to say.
    fn built_type(&self, call: Node) -> String {
        let Some(mut f) = call.named_child(0) else {
            return String::new();
        };
        if f.kind() == "parametrized_type_expression"
            && let Some(head) = f.named_child(0)
        {
            f = head;
        }
        if call.kind() == "call_expression" && is_dotted_name(f) {
            self.text(f).to_string()
        } else {
            String::new()
        }
    }

    /// The type of the variable `name` where the walk is, when known, and
    /// the function that binds it.
    fn variable(&self, name: &str) -> Option<(String, usize)> {
        let (depth, t) = self
            .frames
            .iter()
            .enumerate()
            .rev()
            .find_map(|(i, f)| Some((i, f.types.get(name)?)))?;
        (!t.is_empty()).then(|| (t.clone(), depth))
    }

    /// Enters a function: its parameters, with the types they declare.
    fn enter(&mut self, node: Node) {
        let mut frame = Frame {
            types: HashMap::new(),
            first_guess: self.guesses.len(),
        };
        if let Some(params) = crate::locals::julia_params(node) {
            let bound: Vec<String> = where_names(node)
                .iter()
                .map(|n| self.text(*n).to_string())
                .collect();
            for (n, _) in crate::locals::julia_param_names(params) {
                let t = n
                    .parent()
                    .filter(|p| p.kind() == "typed_expression")
                    // `xs::T...` holds a tuple of them.
                    .filter(|p| p.parent().is_none_or(|g| g.kind() != "splat_expression"))
                    .and_then(|p| p.named_child(1))
                    .map(|t| self.text(t).to_string())
                    .filter(|t| !bound.iter().any(|b| b == base_name(t)))
                    .unwrap_or_default();
                frame.types.insert(self.text(n).to_string(), t);
            }
        }
        if let Some(m) = crate::locals::julia_called_value(node)
            && let Some(t) = m.parent().and_then(|p| p.named_child(1))
        {
            frame
                .types
                .insert(self.text(m).to_string(), self.text(t).to_string());
        }
        self.frames.push(frame);
    }

    /// Leaves a function: a type read from a variable that was assigned
    /// again is not known.
    fn leave(&mut self) {
        let Some(frame) = self.frames.pop() else {
            return;
        };
        let depth = self.frames.len();
        for g in self.guesses.split_off(frame.first_guess) {
            if g.depth < depth {
                self.guesses.push(g);
                continue;
            }
            if frame.types.get(&g.name).is_some_and(|t| !t.is_empty()) {
                continue;
            }
            let call = &mut self.scopes.calls[g.call];
            match g.arg {
                None => call.callee_type.clear(),
                Some(i) => {
                    if let Some(t) = call.types.get_mut(i) {
                        t.clear();
                    }
                }
            }
        }
    }

    /// `m = T(…)` types a variable its function binds nowhere else; any
    /// other assignment to a variable makes its type unknown.
    fn assigned(&mut self, node: Node) {
        let (Some(lhs), Some(rhs)) = (
            node.named_child(0),
            node.named_child(node.named_child_count().saturating_sub(1) as u32),
        ) else {
            return;
        };
        if lhs.kind() == "identifier"
            && !self.frames.is_empty()
            && node
                .parent()
                .is_none_or(|p| !matches!(p.kind(), "global_statement"))
        {
            let name = self.text(lhs);
            if !self.frames.iter().any(|f| f.types.contains_key(name)) {
                let (name, t) = (name.to_string(), self.built_type(rhs));
                if let Some(f) = self.frames.last_mut() {
                    f.types.insert(name, t);
                }
                return;
            }
        }
        self.forget(lhs);
    }

    fn forget(&mut self, target: Node) {
        for n in crate::locals::julia_targets(target) {
            let name = self.text(n).to_string();
            let at = self
                .frames
                .iter()
                .rposition(|f| f.types.contains_key(&name))
                .or(self.frames.len().checked_sub(1));
            if let Some(i) = at {
                self.frames[i].types.insert(name, String::new());
            }
        }
    }

    fn operator<'n>(&'n self, n: Node<'n>) -> Option<&'n str> {
        let mut c = n.walk();
        let op = (n.kind() == "binary_expression")
            .then(|| n.named_children(&mut c).find(|k| k.kind() == "operator"))
            .flatten()?;
        Some(op.utf8_text(self.source).unwrap_or(""))
    }

    /// `x |> f`, `xs .|> f` and `f ∘ g` call the functions they name, as
    /// does `a ⊕ b` the tree's `⊕`.
    fn record_applied(&mut self, node: Node) {
        let Some(op) = self.operator(node).map(str::to_string) else {
            return;
        };
        let operands: Vec<Node> = match op.as_str() {
            "|>" | ".|>" => node.named_child(2).into_iter().collect(),
            "∘" => node
                .named_child(0)
                .into_iter()
                .chain(node.named_child(2))
                .collect(),
            _ => {
                if !op.is_ascii()
                    && op.chars().count() == 1
                    && !BASE_OPERATORS.contains(&op)
                {
                    self.scopes.deferred.push(RefRecord {
                        name: op,
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                        ..Default::default()
                    });
                }
                return;
            }
        };
        // What is composed takes what the caller passes: any number.
        let args = if op == "∘" { None } else { Some(1) };
        for f in operands {
            self.record_named_call(f, args);
        }
    }

    /// `invoke(f, Tuple{T}, x)` and `Base.invokelatest(f, x)` call `f`.
    fn record_invoke(&mut self, node: Node) {
        let callee = node.named_child(0).map_or("", |f| self.text(f));
        if !matches!(
            callee,
            "invoke" | "Core.invoke" | "invokelatest" | "Base.invokelatest"
        ) {
            return;
        }
        if let Some(f) = node
            .named_child(1)
            .filter(|a| a.kind() == "argument_list")
            .and_then(|a| a.named_child(0))
        {
            self.record_named_call(f, None);
        }
    }

    /// A call of the function the node `f` names, with `args` arguments.
    fn record_named_call(&mut self, f: Node, args: Option<u32>) {
        let Some(name) = self.value_name(f) else {
            return;
        };
        let site_byte = f.start_byte() as u32;
        let (callee_type, depth) = match self.variable(&name) {
            Some((t, depth)) => (t, Some(depth)),
            None => (String::new(), None),
        };
        if let Some(depth) = depth {
            self.guesses.push(Guess {
                call: self.scopes.calls.len(),
                arg: None,
                name: name.clone(),
                depth,
            });
        }
        self.scopes.calls.push(cgg_core::JuliaCall {
            site_byte,
            computed: false,
            args: args.unwrap_or(0),
            open: args.is_none(),
            braces: false,
            types: Vec::new(),
            callee_type,
        });
        self.facts.references.push(RefRecord {
            name,
            site_line: (f.start_position().row as u32) + 1,
            site_byte,
            ..Default::default()
        });
    }

    /// What a definition's head (the callee of its signature) names: `f`,
    /// `M.f`, `Base.:(==)`, `+`, `T{X}`, `(m::T)`, `(f)`.
    fn head(&self, call: Node) -> Option<Head> {
        let n = call.named_child(0)?;
        let named = |name: &str| {
            (!name.is_empty()).then(|| Head {
                name: name.to_string(),
                braces: false,
                called_type: String::new(),
            })
        };
        match n.kind() {
            "identifier" | "operator" => named(self.text(n)),
            "field_expression" if is_dotted_name(n) => named(self.text(n)),
            "field_expression" => {
                let of = n.named_child(0).filter(|v| is_dotted_name(*v))?;
                let mut q = n.named_child(1)?;
                if q.kind() != "quote_expression" {
                    return None;
                }
                while matches!(q.kind(), "quote_expression" | "parenthesized_expression")
                {
                    q = q.named_child(0)?;
                }
                matches!(q.kind(), "operator" | "identifier")
                    .then(|| named(&format!("{}.{}", self.text(of), self.text(q))))
                    .flatten()
            }
            "parametrized_type_expression" => {
                let of = n.named_child(0).filter(|v| is_dotted_name(*v))?;
                let mut head = named(self.text(of))?;
                head.braces = true;
                Some(head)
            }
            "parenthesized_expression" => {
                let inner = n.named_child(0)?;
                let written = match inner.kind() {
                    "identifier" | "operator" => return named(self.text(inner)),
                    // `function (@main)(args)`.
                    "macrocall_expression" if self.text(inner) == "@main" => {
                        return named("main");
                    }
                    "typed_expression" => inner.named_child(1)?,
                    "unary_typed_expression" => inner.named_child(0)?,
                    _ => return None,
                };
                // `(::typeof(f))(x)` is a method of `f`.
                if let Some(f) = self
                    .text(written)
                    .strip_prefix("typeof(")
                    .and_then(|t| t.strip_suffix(')'))
                {
                    return named(f);
                }
                let t = base_name(self.text(written));
                let mut head = named(&format!("(::{t})")).filter(|_| !t.is_empty())?;
                head.called_type = t.to_string();
                Some(head)
            }
            _ => None,
        }
    }

    /// Records a method and what it takes. `sig` is its signature, down to
    /// the call `f(x::T)` in it.
    fn record_method(&mut self, node: Node, sig: Node, head: Head) {
        self.record_def(node, &head.name, DefVariant::FreeFunction);
        let mut method = cgg_core::JuliaMethod {
            start_byte: node.start_byte() as u32,
            required: 0,
            max: Some(0),
            types: Vec::new(),
            braces: head.braces,
            called_type: head.called_type,
        };
        let call = if sig.kind() == "signature" {
            sig.named_child(0)
        } else {
            Some(sig)
        };
        let list = call.map(short_form_head).and_then(|call| {
            let mut c = call.walk();
            call.named_children(&mut c)
                .find(|a| a.kind() == "argument_list")
        });
        let bound: Vec<&str> = where_names(node).iter().map(|n| self.text(*n)).collect();
        let mut c = node.walk();
        let params = list.map(|l| l.children(&mut c).collect::<Vec<_>>());
        for p in params.into_iter().flatten() {
            let (declared, default) = match p.kind() {
                ";" => break,
                "line_comment" | "block_comment" => continue,
                _ if !p.is_named() => continue,
                "splat_expression" | "ERROR" => {
                    method.max = None;
                    break;
                }
                "named_argument" => (p.named_child(0), true),
                _ => (Some(p), false),
            };
            let t = match declared.map(|d| (d, d.kind())) {
                Some((d, "typed_expression")) => d.named_child(1),
                Some((d, "unary_typed_expression")) => d.named_child(0),
                _ => None,
            }
            .map_or("", |t| self.text(t));
            if base_name(t) == "Vararg" {
                method.max = None;
                break;
            }
            method.required += u32::from(!default);
            method.max = method.max.map(|m| m + 1);
            let known = !bound.contains(&base_name(t));
            method
                .types
                .push(if known { t.to_string() } else { String::new() });
        }
        if method.types.iter().all(String::is_empty) {
            method.types = Vec::new();
        }
        self.scopes.methods.push(method);
    }

    /// `h = x -> …` and `const h = function (x) … end` outside every
    /// function name a function.
    fn record_named_closure(&mut self, node: Node) {
        let global = node.parent().is_some_and(|p| {
            let p = match p.kind() {
                "const_statement" => p.parent(),
                _ => Some(p),
            };
            p.is_some_and(|p| matches!(p.kind(), "source_file" | "module_definition"))
        });
        if !global || node.named_child_count() != 3 {
            return;
        }
        if let (Some(lhs), Some(op), Some(rhs)) = (
            node.named_child(0),
            node.named_child(1),
            node.named_child(2),
        ) && lhs.kind() == "identifier"
            && self.text(op) == "="
            && is_anonymous_function(rhs)
        {
            let name = self.text(lhs).to_string();
            self.record_def(node, &name, DefVariant::NamedClosure);
        }
    }

    fn record_type(&mut self, node: Node, head: Node, name: &str) {
        let under = self.struct_macro.take();
        let is_abstract = node.kind() == "abstract_definition";
        let mut fields = Some(0u32);
        let mut inner_constructor = false;
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            let signature = match ch.kind() {
                "type_head" | "line_comment" | "block_comment" | "string_literal" => {
                    continue;
                }
                "function_definition" => ch
                    .named_children(&mut ch.walk())
                    .find(|s| s.kind() == "signature")
                    .and_then(|s| s.named_child(0)),
                "assignment" => ch.named_child(0),
                "identifier" | "typed_expression" => {
                    fields = fields.map(|n| n + 1);
                    continue;
                }
                _ => {
                    fields = None;
                    continue;
                }
            };
            match signature
                .map(short_form_head)
                .filter(|s| s.kind() == "call_expression")
            {
                Some(call) => {
                    inner_constructor |= self.head(call).is_some_and(|h| h.name == name);
                }
                // `a::Int = 1` under `@kwdef`.
                None => fields = fields.map(|n| n + 1),
            }
        }
        if under == Some(false) {
            // Another macro may add fields and constructors.
            fields = None;
        }
        let parent = self
            .text(head)
            .split_once("<:")
            .map_or("", |(_, p)| base_name(p))
            .to_string();
        self.scopes.types.push(cgg_core::JuliaType {
            name: name.to_string(),
            start_byte: node.start_byte() as u32,
            is_abstract,
            parent,
            fields,
            inner_constructor: inner_constructor && under != Some(false),
            keywords: under == Some(true),
        });
    }
}

/// The type variables a definition's `where` clauses bind.
fn where_names(node: Node) -> Vec<Node> {
    let mut at = match node.kind() {
        "function_definition" => node
            .named_children(&mut node.walk())
            .find(|c| c.kind() == "signature")
            .and_then(|s| s.named_child(0)),
        "assignment" => node.named_child(0),
        _ => None,
    };
    let mut out = Vec::new();
    while let Some(n) =
        at.filter(|n| matches!(n.kind(), "where_expression" | "typed_expression"))
    {
        if n.kind() == "where_expression" {
            let mut open: Vec<Node> = n.named_children(&mut n.walk()).skip(1).collect();
            while let Some(v) = open.pop() {
                match v.kind() {
                    "identifier" => out.push(v),
                    // `{T, S}`.
                    "curly_expression" => {
                        open.extend(v.named_children(&mut v.walk()));
                    }
                    // `T <: Real`.
                    _ => open.extend(v.named_child(0)),
                }
            }
        }
        at = n.named_child(0);
    }
    out
}

/// Whether a `field_expression` is a plain dotted name (`M.f`, `A.B.f`),
/// not a field of a call result or an indexed value.
fn is_dotted_name(n: Node) -> bool {
    match n.kind() {
        "identifier" => true,
        "field_expression" => {
            let mut c = n.walk();
            n.named_children(&mut c).all(is_dotted_name)
        }
        _ => false,
    }
}

/// An anonymous function written as an argument: `function(req) … end`,
/// `req -> …`.
fn is_anonymous_function(n: Node) -> bool {
    match n.kind() {
        "arrow_function_expression" => true,
        "function_definition" => !n.named_children(&mut n.walk()).any(|c| {
            c.kind() == "signature"
                && c.named_child(0)
                    .is_some_and(|h| h.kind() != "argument_list")
        }),
        _ => false,
    }
}

/// The signature of a short-form method under its type parameters or
/// return type: `f(x::T) where {T} = …` and `f(x)::Int = …` are the
/// methods `f(x::T)` and `f(x)`. Anything else is returned unchanged.
pub(crate) fn short_form_head(lhs: Node) -> Node {
    let mut n = lhs;
    for _ in 0..4 {
        match n.kind() {
            "where_expression" | "typed_expression" => match n.named_child(0) {
                Some(inner) => n = inner,
                None => break,
            },
            _ => break,
        }
    }
    n
}

/// The last name of a type as written: `Dense` of `Flux.Dense{T} <: Layer`.
pub(crate) fn base_name(written: &str) -> &str {
    let t = written.trim();
    let end = t
        .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '!' || c == '.'))
        .unwrap_or(t.len());
    t[..end].rsplit('.').next().unwrap_or("")
}

/// The unicode operators Base defines: a use of one is no call of the tree's.
const BASE_OPERATORS: &str = "÷⊻⊼⊽∈∉∋∌⊆⊇⊈⊉⊊⊋∩∪≤≥≠≡≢≈≉∘√∛∜";

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_julia::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        JuliaPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.jl"),
            &tree,
            src.as_bytes(),
        )
    }

    fn extract_with_refs(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_julia::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        JuliaPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(true),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/X.jl"),
            &tree,
            src.as_bytes(),
        )
    }

    fn value_refs(f: &FileFacts) -> Vec<String> {
        f.references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| r.name.clone())
            .collect()
    }

    #[test]
    fn functions_passed_as_values_are_reference_sites() {
        let src = "function lorenz!(du, u, p, t) end\n\
                   prob = ODEProblem(lorenz!, u0, tspan; callback = cb, f = M.g)\n\
                   x = handler\n\
                   y = [f1, f2]\n\
                   z = (\"a\" => h, k)\n\
                   function mk(q)\n  return q2\nend\n";
        let got = value_refs(&extract_with_refs(src));
        for want in [
            "lorenz!", "cb", "M.g", "handler", "f1", "f2", "h", "k", "q2",
        ] {
            assert!(got.iter().any(|g| g == want), "{want}: {got:?}");
        }
        // Parameters are bindings, not values.
        for not in ["du", "q", "ODEProblem", "mk"] {
            assert!(!got.iter().any(|g| g == not), "{not}: {got:?}");
        }
        assert!(
            value_refs(&extract(src)).is_empty(),
            "off without reference sites"
        );
    }

    #[test]
    fn a_qualified_short_form_method_is_a_definition() {
        let f = extract("Logging.shouldlog(l::MyLogger, args...) = true\n");
        assert_eq!(defs(&f), vec!["Logging.shouldlog"]);
        assert!(refs(&f).is_empty(), "{:?}", refs(&f));
    }

    #[test]
    fn route_registrations_capture_handlers_and_inline_closures() {
        let src = "HTTP.register!(r, \"GET\", \"/p\", serve_asset)\n\
                   route(\"/z\", hz)\n\
                   route(\"/w\") do\n  1\nend\n\
                   @get \"/x\" function(req) 1 end\n\
                   @post(\"/y\", hy)\n";
        let f = extract(src);
        let reg: Vec<(String, String, String)> = f
            .references
            .iter()
            .filter(|r| r.receiver_hint == cgg_core::VALUE_REF_HINT)
            .map(|r| (r.name.clone(), r.context.clone(), r.route.clone()))
            .collect();
        let has = |n: &str, c: &str, rt: &str| {
            reg.iter()
                .any(|(a, b, d)| a.starts_with(n) && b == c && d == rt)
        };
        assert!(has("serve_asset", "HTTP.register!", "GET /p"), "{reg:?}");
        assert!(has("hz", "route", "/z"), "{reg:?}");
        assert!(has("handler_at_3", "route", "/w"), "{reg:?}");
        assert!(has("handler_at_6", "get", "/x"), "{reg:?}");
        assert!(has("hy", "post", "/y"), "{reg:?}");
        assert!(
            f.definitions
                .iter()
                .filter(|d| d.simple_name.starts_with("handler_at_"))
                .count()
                == 2,
            "{:?}",
            defs(&f)
        );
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
    fn a_function_signature_is_not_a_call_to_itself() {
        let f = extract("function foo(x = bar())\n    baz()\nend\n");
        let r = refs(&f);
        assert!(!r.contains(&"foo".to_string()), "{r:?}");
        // Default values and the body are still walked.
        assert!(r.contains(&"bar".to_string()), "{r:?}");
        assert!(r.contains(&"baz".to_string()), "{r:?}");
    }

    #[test]
    fn function_definition_captured() {
        let src = "function greet(name)\n  println(\"Hello, $name\")\nend\n";
        let f = extract(src);
        assert!(f.definitions.iter().any(|d| d.simple_name == "greet"));
    }

    #[test]
    fn short_form_assignment_definition_captured() {
        // `f(x) = ...` is the idiomatic one-liner and is a definition,
        // not a call.
        let f = extract("double(x) = 2x\n");
        assert!(
            f.definitions.iter().any(|d| d.simple_name == "double"),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn a_module_qualifies_its_definitions() {
        let f = extract("module M\nfunction greet(n)\n  n\nend\nend\n");
        assert!(
            defs(&f).iter().any(|d| d.contains("greet")),
            "defs: {:?}",
            defs(&f)
        );
    }

    #[test]
    fn modules_includes_and_exports_are_recorded() {
        let f = extract(
            "module A\nexport f, g\ninclude(\"x.jl\")\nmodule B\n\
             include(joinpath(@__DIR__, \"d\", \"y.jl\"))\nend\n\
             include(\"$p.jl\")\ninclude(m, \"z.jl\")\nend\n",
        );
        let s = f.julia_scopes.unwrap();
        let modules: Vec<&str> = s.modules.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(modules, ["A", "B"]);
        let paths: Vec<&str> = s.includes.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, ["x.jl", "d/y.jl", "", ""]);
        let names: Vec<&str> = s.exports.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["f", "g"]);
        assert!(extract("x = 1\n").julia_scopes.is_none());
    }

    #[test]
    fn using_and_import_keep_their_own_kinds() {
        // The README's language table promises both forms for Julia.
        let f = extract("using LinearAlgebra\nimport Base.show\n");
        assert!(
            f.imports
                .iter()
                .any(|i| i.kind == "using" && i.path.contains("LinearAlgebra")),
            "imports: {:?}",
            f.imports
        );
        assert!(
            f.imports.iter().any(|i| i.kind == "import"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn relative_selected_and_aliased_imports_are_recorded() {
        let f =
            extract("using .Foo\nusing Bar: f, g as h\nimport Baz as Q\nimport A.B\n");
        let got: Vec<(&str, &str, &str)> = f
            .imports
            .iter()
            .map(|i| (i.kind.as_str(), i.path.as_str(), i.alias.as_str()))
            .collect();
        for want in [
            ("using", ".Foo", "Foo"),
            ("import-name", "Bar.f", "f"),
            ("import-name", "Bar.g", "h"),
            ("import", "Baz", "Q"),
            ("import", "A.B", "B"),
        ] {
            assert!(got.contains(&want), "{want:?} not in {got:?}");
        }
        // `using Bar: …` does not bind `Bar` itself.
        assert!(!got.iter().any(|(_, p, _)| *p == "Bar"), "{got:?}");
    }

    #[test]
    fn calls_in_a_body_are_references() {
        let f = extract("function outer()\n  inner(1)\nend\n");
        assert!(
            refs(&f).iter().any(|r| r == "inner"),
            "refs: {:?}",
            refs(&f)
        );
    }

    #[test]
    fn multiple_dispatch_methods_are_separate_definitions() {
        // The README calls out multiple dispatch for Julia: two methods
        // of the same name are two definitions, not one.
        let f = extract("area(c::Circle) = 1\narea(s::Square) = 2\n");
        let n = f
            .definitions
            .iter()
            .filter(|d| d.simple_name == "area")
            .count();
        assert_eq!(
            n,
            2,
            "both dispatch methods must be captured: {:?}",
            defs(&f)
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
        let f = extract("function broken(\n");
        let _ = defs(&f);
    }

    /// C1: `Foo{Int}(x)` is a call of `Foo`; a short-form method with
    /// type parameters or a return type is a definition, and its head is
    /// not a call to itself.
    #[test]
    fn parametric_calls_and_short_form_methods() {
        let f = extract(
            "f(::Type{T}, x) where {T} = x\nh(x)::Int = x\nfunction g(x)\n    Foo{Int}(x)\n    Mod.Bar{T}(x)\n    f(Int, x)\nend\n",
        );
        let d = defs(&f);
        assert!(d.iter().any(|q| q.ends_with('f')), "{d:?}");
        assert!(d.iter().any(|q| q.ends_with('h')), "{d:?}");
        let r = refs(&f);
        assert!(r.contains(&"Foo".to_string()), "{r:?}");
        assert!(r.contains(&"Mod.Bar".to_string()), "{r:?}");
        assert_eq!(r.iter().filter(|n| *n == "f").count(), 1, "{r:?}");
        assert!(!r.iter().any(|n| n == "h" || n.contains('{')), "{r:?}");
        // Near-miss: a typed variable assignment is not a method.
        let v = extract("x::Int = g(1)\n");
        assert!(defs(&v).is_empty(), "{:?}", defs(&v));
    }

    #[test]
    fn definitions_are_named_by_their_heads() {
        let f = extract(
            "function Base.:(==)(a, b) end\nBase.:+(a, b) = 1\n-(a) = 1\n\
             (m::Model{T})(x) where T = m\nfunction (::Model)(x) end\n\
             function (h)(x) end\nT{X}(a) where X = 1\na ⊗ b = 1\n\
             macro mac(e) end\nk = x -> x\nfunction (x) x end\n",
        );
        assert_eq!(
            defs(&f),
            [
                "Base.==",
                "Base.+",
                "-",
                "(::Model)",
                "(::Model)",
                "h",
                "T",
                "⊗",
                "@mac",
                "k"
            ]
        );
        assert!(refs(&f).is_empty(), "{:?}", refs(&f));
    }

    #[test]
    fn methods_and_calls_record_what_they_take_and_pass() {
        let f = extract(
            "f(a::Int, b = 1, c...; k = 2) = 1\n\
             g(x::A, y::B) = begin y = 1; f(x, y, \"s\"; k = 1) end\n\
             h(xs) = f(1, xs...)\n",
        );
        let s = f.julia_scopes.unwrap();
        let m = &s.methods[0];
        assert_eq!((m.required, m.max), (1, None));
        assert_eq!(m.types, ["Int", ""]);
        let c = &s.calls[0];
        assert_eq!((c.args, c.open), (3, false));
        assert_eq!(c.types, ["A", "", "String"]);
        assert_eq!((s.calls[1].args, s.calls[1].open), (1, true));
    }
}
