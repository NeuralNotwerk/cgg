//! OCaml plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, OcamlArg, OcamlBinding, OcamlBound,
    OcamlFill, OcamlFillTo, OcamlInterface, OcamlLibrary, OcamlModuleExpr, OcamlRead,
    OcamlSlot, OcamlUnit, RefRecord, ids::FileId,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct OcamlPlugin;

impl LanguagePlugin for OcamlPlugin {
    fn id(&self) -> &'static str {
        "ocaml"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".ml", ".mli"]
    }
    fn shebangs(&self) -> &'static [&'static str] {
        &[]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_ocaml::LANGUAGE_OCAML.into()
    }
    /// An interface (`.mli`) has a grammar of its own.
    fn ts_language_for(&self, path: &Path) -> tree_sitter::Language {
        if is_interface(path) {
            tree_sitter_ocaml::LANGUAGE_OCAML_INTERFACE.into()
        } else {
            self.ts_language()
        }
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "ocaml");
        let mut w = OcamlWalker {
            source,
            facts: &mut facts,
            module: String::new(),
            lets: Vec::new(),
            reference_sites: ctx.reference_sites,
            dead_code: ctx.deadcode_signals,
            place: Place {
                structure: None,
                end: tree.root_node().end_byte() as u32,
                local: false,
            },
            in_signature: false,
        };
        w.walk(tree.root_node());
        if is_interface(path) {
            facts.ocaml_interface = Some(read_interface(tree.root_node(), source));
        }
        facts
    }
}

struct OcamlWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    module: String,
    /// Enclosing `let` bindings, innermost last: name, start byte, and
    /// whether the name is in scope in its own body (`let rec`).
    lets: Vec<(String, u32, bool)>,
    /// Record functions used as values (`value_ref`):
    /// `crate::ExtractCtx::reference_sites`.
    reference_sites: bool,
    /// Record what only `--dead-code` reads.
    dead_code: bool,
    /// Where a binding met now belongs.
    place: Place,
    /// Inside a `sig … end`, which binds nothing.
    in_signature: bool,
}

/// The scope a binding is written in.
#[derive(Clone, Copy)]
struct Place {
    /// The start byte of the `struct … end` around it.
    structure: Option<u32>,
    /// Where the names bound there go out of scope.
    end: u32,
    /// A `let … in`, not an item of the structure.
    local: bool,
}

impl<'a> OcamlWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }
    fn qn(&self, simple: &str) -> String {
        if self.module.is_empty() {
            simple.to_string()
        } else {
            format!("{}::{simple}", self.module)
        }
    }

    fn walk(&mut self, node: Node) {
        // A `let`'s own value is read inside the binding (below).
        if self.reference_sites && node.kind() != "let_binding" {
            self.capture_value_positions(node);
        }
        match node.kind() {
            "module_binding" => {
                let name = named_child_of(node, "module_name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                let rec = node.parent().is_some_and(|p| has_token(p, "rec"));
                let what = OcamlBound::Module(
                    self.module_expr(node.child_by_field_name("body")),
                );
                self.bind(name.clone(), what, declared_from(node, rec));
                self.bind_module_parameters(node);
                let outer = self.module.len();
                if outer > 0 {
                    self.module.push_str("::");
                }
                self.module.push_str(&name);
                self.walk_children(node);
                self.module.truncate(outer);
            }
            "functor" => {
                self.bind_module_parameters(node);
                self.walk_children(node);
            }
            "structure" => {
                let outer = std::mem::replace(
                    &mut self.place,
                    Place {
                        structure: Some(node.start_byte() as u32),
                        end: node.end_byte() as u32,
                        local: false,
                    },
                );
                self.walk_children(node);
                self.place = outer;
            }
            "let_expression" => {
                let outer = self.place;
                self.place.end = node.end_byte() as u32;
                self.place.local = true;
                self.walk_children(node);
                self.place = outer;
            }
            "signature" => {
                let outer = std::mem::replace(&mut self.in_signature, true);
                self.walk_children(node);
                self.in_signature = outer;
            }
            "include_module" => {
                let what = OcamlBound::Include(
                    self.module_expr(node.child_by_field_name("module")),
                );
                self.bind(String::new(), what, node.end_byte() as u32);
                self.walk_children(node);
            }
            "external" => {
                if let Some(n) = named_child_of(node, "value_name") {
                    let name = self.text(n).to_string();
                    self.bind(name, OcamlBound::Value(None), node.end_byte() as u32);
                }
                self.walk_children(node);
            }
            // Only an `.mli` has one outside a signature.
            "include_module_type" => {
                let what = OcamlBound::Include(OcamlModuleExpr::Opaque);
                self.bind(String::new(), what, node.end_byte() as u32);
            }
            "package_pattern" => self.bind_package(node),
            "packed_module" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.fill_with_values(node.start_byte() as u32, v);
                }
                self.walk_children(node);
            }
            "module_application" => {
                self.record_application(node);
                self.walk_children(node);
            }
            "package_expression" => {
                if self.dead_code {
                    let module = self.module_expr(node.child_by_field_name("module"));
                    self.fill(OcamlFillTo::Value, module, node);
                }
                self.walk_children(node);
            }
            "infix_expression" => {
                if let Some(f) = applied_operand(node, self.source) {
                    let name = self.text(f).to_string();
                    self.push_call(name, f);
                }
                self.walk_children(node);
            }
            "labeled_argument" | "field_expression" => {
                self.record_punned_read(node);
                self.walk_children(node);
            }
            // `Alcotest.run`, `Dream.get`, `Cmdliner.Cmd.v`: OCaml reaches a
            // library through a qualified name, no `open` needed, so the
            // top module of every qualified path is recorded (once per file)
            // as a `module-use` import. It is what framework detection keys
            // on; the resolver ignores the kind.
            "value_path"
            | "constructor_path"
            | "field_path"
            | "type_constructor_path"
            | "module_path" => {
                self.record_module_use(node);
                if node.kind() == "value_path" {
                    self.push_read(node);
                }
                self.walk_children(node);
            }
            "open_statement" | "open_module" => {
                self.extract_import(node);
                let what = OcamlBound::Open(
                    self.module_expr(node.child_by_field_name("module")),
                );
                self.bind(String::new(), what, node.end_byte() as u32);
                // The opened module's path is the `open` record, scoped
                // like it: walking it would also file it as a file-wide
                // `module-use`, opening a `let open M in e`'s `M` beyond
                // `e`.
                self.walk_children_except(node, |c| {
                    matches!(c.kind(), "module_path" | "module_name")
                });
            }
            // `M.(e)`, `M.[e]`, `M.{e}`: `M` is open in `e` only.
            "local_open_expression" => {
                if let (Some(m), Some(e)) = (
                    node.named_child(0).filter(|c| c.kind() == "module_path"),
                    node.child_by_field_name("expression"),
                ) {
                    let module_name = self.text(m).to_string();
                    if !module_name.is_empty() {
                        let outer = self.place;
                        self.place.end = e.end_byte() as u32;
                        self.place.local = true;
                        let what = OcamlBound::Open(self.module_expr(Some(m)));
                        self.bind(String::new(), what, e.start_byte() as u32);
                        self.place = outer;
                        self.facts.imports.push(ImportRecord {
                            scope: Some((e.start_byte() as u32, e.end_byte() as u32)),
                            kind: "open".to_string(),
                            path: module_name,
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                        // `M` is the scoped `open` record, not a
                        // file-wide `module-use`.
                        let skip = m.id();
                        self.walk_children_except(node, |c| c.id() == skip);
                        return;
                    }
                }
                self.walk_children(node);
            }
            "let_binding" => {
                let defined = self.facts.definitions.len();
                let test = test_extension(node, self.source);
                match test {
                    Some(kind) => self.extract_test(node, kind),
                    None => self.extract_function(node),
                }
                let rec = node.parent().is_some_and(|p| has_token(p, "rec"));
                if test.is_none() {
                    self.bind_values(
                        node,
                        self.facts.definitions.len() > defined,
                        declared_from(node, rec),
                    );
                }
                let name = node
                    .child_by_field_name("pattern")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                self.lets.push((name, node.start_byte() as u32, rec));
                if self.reference_sites {
                    self.capture_value_positions(node);
                }
                self.walk_children(node);
                self.lets.pop();
            }
            "value_definition" => {
                self.extract_function(node);
                self.walk_children(node);
            }
            "application_expression" => {
                self.record_call(node);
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

    /// [`Self::walk_children`], passing over the children `skip` names.
    fn walk_children_except(&mut self, node: Node, skip: impl Fn(Node) -> bool) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                if !skip(c.node()) {
                    self.walk(c.node());
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn bind(&mut self, name: String, what: OcamlBound, from: u32) {
        if !self.in_signature {
            self.facts.ocaml_bindings.push(OcamlBinding {
                name,
                what,
                from,
                to: self.place.end,
                structure: self.place.structure,
                local: self.place.local,
            });
        }
    }

    /// The names a `let`'s pattern binds; `callable` when it is one name,
    /// recorded as a definition.
    fn bind_values(&mut self, binding: Node, callable: bool, from: u32) {
        let Some(pattern) = binding.child_by_field_name("pattern") else {
            return;
        };
        if callable {
            let name = self.text(pattern).to_string();
            let def = OcamlBound::Value(Some(binding.start_byte() as u32));
            self.bind(name, def, from);
            return;
        }
        let mut left = vec![pattern];
        while let Some(n) = left.pop() {
            match n.kind() {
                "value_name" | "value_pattern" | "field_name" => {
                    let name = self.text(n).to_string();
                    self.bind(name, OcamlBound::Value(None), from);
                }
                "package_pattern" => {
                    if let Some(m) = named_child_of(n, "module_name") {
                        let name = self.text(m).to_string();
                        let hole = n.start_byte() as u32;
                        let what = OcamlBound::Module(OcamlModuleExpr::Hole(hole));
                        self.bind(name, what, from);
                        if let Some(v) = binding.child_by_field_name("body") {
                            self.fill_with_values(hole, v);
                        }
                    }
                }
                _ => {
                    let mut c = n.walk();
                    left.extend(n.named_children(&mut c));
                }
            }
        }
    }

    /// `(module M : S)` as a parameter or in a `match` case: `M` holds a
    /// module only the caller knows. A `let`'s own is [`Self::bind_values`]'s.
    fn bind_package(&mut self, node: Node) {
        let mut inner = node;
        let hole = node.start_byte() as u32;
        let holder = loop {
            let Some(p) = inner.parent() else { return };
            match p.kind() {
                "let_binding"
                    if p.child_by_field_name("pattern").map(|n| n.id())
                        == Some(inner.id()) =>
                {
                    return;
                }
                "let_binding"
                | "match_case"
                | "fun_expression"
                | "function_expression"
                | "method_definition" => break p,
                _ => inner = p,
            }
        };
        if let Some(m) = named_child_of(node, "module_name") {
            let name = self.text(m).to_string();
            self.bind_within(holder, name, hole, node.end_byte() as u32);
            if inner.kind() == "parameter"
                && let Some(arg) = argument_of(holder, inner, self.source)
            {
                let owner = holder.start_byte() as u32;
                self.facts.ocaml_slots.push(OcamlSlot { owner, arg, hole });
            }
        }
    }

    /// The parameters of a functor, in scope in the rest of it.
    fn bind_module_parameters(&mut self, functor: Node) {
        let mut c = functor.walk();
        let params: Vec<Node> = functor
            .named_children(&mut c)
            .filter(|p| p.kind() == "module_parameter")
            .collect();
        if params.is_empty() {
            return;
        }
        // `module F (A : S) = functor (B : S) -> struct … end`.
        let mut first = 0;
        let mut around = functor;
        while around.kind() == "functor"
            && let Some(p) = around.parent()
        {
            let mut c = p.walk();
            first += p
                .named_children(&mut c)
                .filter(|p| p.kind() == "module_parameter")
                .count();
            around = p;
        }
        let owner = match self.module_expr(functor.child_by_field_name("body")) {
            OcamlModuleExpr::Structure(at) | OcamlModuleExpr::Applied(_, at) => Some(at),
            _ => None,
        };
        for (i, p) in params.into_iter().enumerate() {
            if let Some(m) = named_child_of(p, "module_name") {
                let name = self.text(m).to_string();
                let hole = p.start_byte() as u32;
                self.bind_within(functor, name, hole, p.end_byte() as u32);
                if let Some(owner) = owner {
                    let arg = OcamlArg::At((first + i) as u32);
                    self.facts.ocaml_slots.push(OcamlSlot { owner, arg, hole });
                }
            }
        }
    }

    fn bind_within(&mut self, holder: Node, name: String, hole: u32, from: u32) {
        let outer = self.place;
        self.place.end = holder.end_byte() as u32;
        self.place.local = true;
        self.bind(name, OcamlBound::Module(OcamlModuleExpr::Hole(hole)), from);
        self.place = outer;
    }

    fn module_expr(&self, node: Option<Node>) -> OcamlModuleExpr {
        let mut at = node;
        // A functor's parameters are those of the body written out only.
        let mut application = None;
        let mut applied = node.and_then(|n| n.parent()).is_some_and(|p| {
            p.kind() == "module_binding"
                && named_child_of(p, "module_parameter").is_some()
        });
        while let Some(n) = at {
            if application.is_none() && n.kind() == "module_application" {
                application = Some(n.start_byte() as u32);
            }
            applied |= n.kind() == "functor";
            at = match n.kind() {
                "module_path" | "module_name" => {
                    let text: String = self.text(n).split_whitespace().collect();
                    let applied =
                        application.or(applied.then_some(n.start_byte() as u32));
                    return match applied {
                        Some(at) => OcamlModuleExpr::Applied(text, at),
                        None => OcamlModuleExpr::Path(text),
                    };
                }
                "packed_module" => {
                    return OcamlModuleExpr::Hole(n.start_byte() as u32);
                }
                "structure" => {
                    return OcamlModuleExpr::Structure(n.start_byte() as u32);
                }
                "functor" => n.child_by_field_name("body"),
                "module_application" => n.child_by_field_name("functor"),
                "typed_module_expression" => n.child_by_field_name("module"),
                "parenthesized_module_expression" => n.named_child(0),
                _ => None,
            };
        }
        OcamlModuleExpr::Opaque
    }

    fn record_module_use(&mut self, node: Node) {
        let mut n = node;
        // Descend to the outermost module_name: `A.B.c` -> `A`.
        loop {
            let mut next = None;
            for i in 0..n.child_count() {
                if let Some(child) = n.child(i as u32)
                    && matches!(
                        child.kind(),
                        "module_path" | "extended_module_path" | "module_name"
                    )
                {
                    next = Some(child);
                    break;
                }
            }
            match next {
                Some(c) if c.kind() == "module_name" => {
                    let m = self.text(c).to_string();
                    if !m.is_empty()
                        && !self
                            .facts
                            .imports
                            .iter()
                            .any(|i| i.kind == "module-use" && i.path == m)
                    {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "module-use".to_string(),
                            path: m,
                            alias: String::new(),
                            site_line: (c.start_position().row as u32) + 1,
                            site_byte: c.start_byte() as u32,
                        });
                    }
                    return;
                }
                Some(c) => n = c,
                None => return,
            }
        }
    }

    fn extract_import(&mut self, node: Node) {
        // open Module
        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && (child.kind() == "module_path" || child.kind() == "module_name")
            {
                let module_name = self.text(child).to_string();
                if !module_name.is_empty() {
                    // `let open M in e` opens `M` in `e` only, and an
                    // `open` inside `struct … end` in that structure.
                    let scope =
                        super::import_scope(node, &["let_expression", "structure"]);
                    self.facts.imports.push(ImportRecord {
                        scope,
                        kind: "open".to_string(),
                        path: module_name,
                        alias: String::new(),
                        site_line: (node.start_position().row as u32) + 1,
                        site_byte: node.start_byte() as u32,
                    });
                }
                break;
            }
        }
    }

    fn extract_function(&mut self, node: Node) {
        // let name args = expr or let name : type = expr
        let mut name = String::new();

        for i in 0..node.child_count() {
            if let Some(child) = node.child(i as u32)
                && (child.kind() == "value_name" || child.kind() == "identifier")
            {
                name = self.text(child).to_string();
                break;
            }
        }

        if name.is_empty() {
            return;
        }

        // A binding with no parameter whose value is not a `fun` or
        // `function` is data (`let name = …`): a value naming it reads it,
        // never passes a function (`value_refs::prune`). A local one (`let
        // doc = "…" in`) is no callable either: what its value calls runs
        // in the function holding it, and a bare call of its name
        // elsewhere is not it. A module-level one stays a callable: it may
        // be a function written point-free (`let parse = Arg.conv p`).
        if node.kind() == "let_binding" && !self.binds_function(node) {
            self.facts.data_members.push(name.clone());
            if is_local_let(node) {
                return;
            }
            if self.dead_code {
                self.facts.run_at_load.push(node.start_byte() as u32);
            }
        }
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant: DefVariant::FreeFunction,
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

    fn record_call(&mut self, node: Node) {
        // application: function applied to arguments
        if let Some(func_node) = node.child(0)
            && (func_node.kind() == "value_name"
                || func_node.kind() == "value_path"
                || func_node.kind() == "identifier")
        {
            let name = self.text(func_node).to_string();
            self.record_modules_passed(&name, node);
            self.push_call(name, node);
        }
    }

    /// Records a call of `name`, written at `at`.
    fn push_call(&mut self, name: String, at: Node) {
        if name.is_empty() {
            return;
        }
        let not_def = self.outer_of(&name);
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line: (at.start_position().row as u32) + 1,
            site_byte: at.start_byte() as u32,
            not_def,
            ..Default::default()
        });
    }

    /// `let f x = f (x + 1)` without `rec`: the innermost binding of that
    /// name around the site does not see itself (WS14b).
    fn outer_of(&self, name: &str) -> Option<u32> {
        self.lets
            .iter()
            .rev()
            .find(|(n, _, _)| *n == name)
            .filter(|(_, _, rec)| !rec)
            .map(|(_, b, _)| *b)
    }

    /// `let%test "name" = …`: a callable named by its line, since the name
    /// is a string or `_`.
    fn extract_test(&mut self, node: Node, kind: &str) {
        let line = (node.start_position().row as u32) + 1;
        let name = format!("{kind}_at_{line}");
        self.facts.definitions.push(DefRecord {
            qualified_name: self.qn(&name),
            simple_name: name,
            variant: DefVariant::FreeFunction,
            start_line: line,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            attributes: vec!["test".to_string()],
            ..Default::default()
        });
    }

    fn fill(&mut self, to: OcamlFillTo, module: OcamlModuleExpr, at: Node) {
        if !self.in_signature {
            self.facts.ocaml_fills.push(OcamlFill {
                to,
                module,
                site_line: (at.start_position().row as u32) + 1,
                site_byte: at.start_byte() as u32,
            });
        }
    }

    /// `F (A) (B)`, once for the whole chain.
    fn record_application(&mut self, node: Node) {
        if node.parent().is_some_and(|p| {
            p.kind() == "module_application"
                && p.child_by_field_name("functor").map(|f| f.id()) == Some(node.id())
        }) {
            return;
        }
        let mut arguments = Vec::new();
        let mut functor = node;
        while functor.kind() == "module_application" {
            arguments.push(functor.child_by_field_name("argument"));
            let Some(f) = functor.child_by_field_name("functor") else {
                return;
            };
            functor = f;
        }
        let OcamlModuleExpr::Path(path) = self.module_expr(Some(functor)) else {
            return;
        };
        for (i, a) in arguments.into_iter().rev().enumerate() {
            if let Some(a) = a {
                let to = OcamlFillTo::Functor(path.clone(), OcamlArg::At(i as u32));
                self.fill(to, self.module_expr(Some(a)), node);
            }
        }
    }

    /// The `(module A)` arguments of a call.
    fn record_modules_passed(&mut self, function: &str, call: Node) {
        let mut c = call.walk();
        let mut at = 0;
        let mut passed = Vec::new();
        for a in call.children_by_field_name("argument", &mut c) {
            let (arg, value) = if a.kind() == "labeled_argument" {
                let label = named_child_of(a, "label_name").map(|l| self.text(l));
                let label = label.unwrap_or_default().to_string();
                (
                    OcamlArg::Labeled(label),
                    a.child_by_field_name("expression"),
                )
            } else {
                at += 1;
                (OcamlArg::At(at - 1), Some(a))
            };
            if let Some(v) = value.filter(|v| v.kind() == "package_expression") {
                passed.push((arg, self.module_expr(v.child_by_field_name("module"))));
            }
        }
        for (arg, module) in passed {
            let to = OcamlFillTo::Function(function.to_string(), arg);
            self.fill(to, module, call);
        }
    }

    /// The modules the value `v`, unpacked at `hole`, may be.
    fn fill_with_values(&mut self, hole: u32, v: Node) {
        let mut left = vec![v];
        while let Some(n) = left.pop() {
            let inner = match n.kind() {
                "parenthesized_expression" => n.child_by_field_name("expression"),
                "typed_expression" => n.named_child(0),
                "let_expression" => n.child_by_field_name("body"),
                "if_expression" => {
                    let mut c = n.walk();
                    for k in n.named_children(&mut c) {
                        if matches!(k.kind(), "then_clause" | "else_clause") {
                            left.extend(k.child_by_field_name("expression"));
                        }
                    }
                    continue;
                }
                "match_expression" => {
                    let mut c = n.walk();
                    for k in n.named_children(&mut c) {
                        if k.kind() == "match_case" {
                            left.extend(k.child_by_field_name("body"));
                        }
                    }
                    continue;
                }
                "package_expression" => {
                    let module = self.module_expr(n.child_by_field_name("module"));
                    self.fill(OcamlFillTo::Hole(hole), module, n);
                    continue;
                }
                "value_path" => {
                    if let Some((owner, arg)) = parameter_named(n, self.source) {
                        self.facts.ocaml_slots.push(OcamlSlot { owner, arg, hole });
                    }
                    None
                }
                _ => None,
            };
            match inner {
                Some(i) => left.push(i),
                None => self.fill(OcamlFillTo::Hole(hole), OcamlModuleExpr::Opaque, n),
            }
        }
    }

    fn push_read(&mut self, at: Node) {
        if self.dead_code && !self.in_signature {
            let read = OcamlRead {
                name: self.text(at).to_string(),
                site_line: (at.start_position().row as u32) + 1,
                site_byte: at.start_byte() as u32,
                defs: Vec::new(),
            };
            self.facts.ocaml_reads.push(read);
        }
    }

    /// `~routes` and `{ routes }` read the value `routes`.
    fn record_punned_read(&mut self, node: Node) {
        let name = if node.kind() == "labeled_argument" {
            if node.child_by_field_name("expression").is_some() {
                return;
            }
            named_child_of(node, "label_name")
        } else {
            if node.child_by_field_name("body").is_some() {
                return;
            }
            named_child_of(node, "field_path")
                .and_then(|p| named_child_of(p, "field_name"))
        };
        if let Some(n) = name {
            self.push_read(n);
        }
    }
}

impl OcamlWalker<'_> {
    /// Whether a `let` binds a function: it has a parameter, or its value
    /// is a `fun` or `function` (through a type annotation too).
    fn binds_function(&self, node: Node) -> bool {
        let mut c = node.walk();
        if node.children(&mut c).any(|k| k.kind() == "parameter") {
            return true;
        }
        let mut body = node.child_by_field_name("body");
        while let Some(b) = body {
            match b.kind() {
                "fun_expression" | "function_expression" => return true,
                "parenthesized_expression" | "typed_expression" => {
                    body = b.named_child(0);
                }
                _ => return false,
            }
        }
        false
    }

    /// Functions used as values, when the run records reference sites: an
    /// application's arguments, labeled ones included (`List.map f xs`,
    /// `~f:g`), an operator's operands (`xs |> f`, `f @@ x`), a record
    /// field's value, list, array and tuple elements, and the value a
    /// `let` binds or returns (`let handler = f`, `let get () = f`). Never
    /// the head of an application. Recorded the way the call would be —
    /// the value path as written (`f`, `M.f`) — marked `value_ref`. Names
    /// a parameter or local binds are dropped through the OCaml locals
    /// (`value_refs::prune`).
    fn capture_value_positions(&mut self, node: Node) {
        let mut values: Vec<Node> = Vec::new();
        let mut c = node.walk();
        match node.kind() {
            "application_expression" => {
                values.extend(node.children_by_field_name("argument", &mut c));
            }
            "infix_expression" => {
                // `x |> f` calls `f` (`walk`); it hands it to nothing.
                let called = applied_operand(node, self.source).map(|n| n.id());
                let operands = [
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ];
                let passed = |n: &Node| inside_parentheses(*n).id();
                values.extend(
                    operands
                        .into_iter()
                        .flatten()
                        .filter(|n| Some(passed(n)) != called),
                );
            }
            "field_expression" | "let_binding" => {
                match node.child_by_field_name("body") {
                    Some(b) => values.push(b),
                    // A punned field (`{ M.encode; decode }`) is the value of
                    // the same-named binding in scope.
                    None if node.kind() == "field_expression" => {
                        if let Some(name) = node
                            .named_child(0)
                            .filter(|p| p.kind() == "field_path")
                            .and_then(|p| {
                                p.named_child(
                                    p.named_child_count().saturating_sub(1) as u32
                                )
                            })
                            .filter(|n| n.kind() == "field_name")
                        {
                            self.push_value(self.text(name).to_string(), name);
                        }
                    }
                    None => {}
                }
            }
            "list_expression" | "array_expression" | "tuple_expression" => {
                values.extend(node.named_children(&mut c));
            }
            _ => return,
        }
        for v in values {
            self.value_ref_in(v, 0);
        }
    }

    fn value_ref_in(&mut self, v: Node, depth: u8) {
        if depth > 4 {
            return;
        }
        match v.kind() {
            "labeled_argument" => {
                if let Some(e) = v.child_by_field_name("expression") {
                    self.value_ref_in(e, depth + 1);
                }
            }
            "parenthesized_expression" => {
                if let Some(e) = v.child_by_field_name("expression") {
                    self.value_ref_in(e, depth + 1);
                }
            }
            "value_path" => {
                let name = self.text(v).to_string();
                self.push_value(name, v);
            }
            _ => {}
        }
    }

    /// Record `name` (as written at `at`) as a function value.
    fn push_value(&mut self, name: String, at: Node) {
        // A parenthesized operator (`( + )`) is no function of the tree.
        if name.is_empty() || name.contains(['(', ' ']) {
            return;
        }
        let not_def = self.outer_of(&name);
        self.facts.references.push(RefRecord {
            name,
            receiver_hint: String::new(),
            site_line: (at.start_position().row as u32) + 1,
            site_byte: at.start_byte() as u32,
            not_def,
            value_ref: true,
            ..Default::default()
        });
    }
}

/// `x` of `((x))`.
fn inside_parentheses(mut n: Node) -> Node {
    while n.kind() == "parenthesized_expression"
        && let Some(e) = n.child_by_field_name("expression")
    {
        n = e;
    }
    n
}

/// The function `x |> f` and `f @@ x` call by its name. One with arguments
/// of its own (`x |> f a`) is an application already.
fn applied_operand<'t>(infix: Node<'t>, source: &[u8]) -> Option<Node<'t>> {
    let operator = infix.child_by_field_name("operator")?;
    let function = match operator.utf8_text(source).ok()? {
        "|>" => infix.child_by_field_name("right")?,
        "@@" => infix.child_by_field_name("left")?,
        _ => return None,
    };
    let name = inside_parentheses(function);
    // `( + )` is no function of the tree.
    (name.kind() == "value_path"
        && named_child_of(name, "parenthesized_operator").is_none())
    .then_some(name)
}

/// `test` of `let%test "name" = …`, for the bindings of ppx_inline_test and
/// ppx_expect that are a test.
fn test_extension(binding: Node, source: &[u8]) -> Option<&'static str> {
    let id = named_child_of(binding.parent()?, "attribute_id")?;
    let written = id.utf8_text(source).ok()?;
    ["test", "test_unit", "expect_test"]
        .into_iter()
        .find(|k| *k == written)
}

/// Which argument the `parameter` of a function takes.
fn argument_of(function: Node, parameter: Node, source: &[u8]) -> Option<OcamlArg> {
    let label = |p: Node| {
        let labeled = p.child(0).is_some_and(|c| matches!(c.kind(), "~" | "?"));
        labeled.then(|| {
            let name = named_child_of(p, "label_name")
                .or_else(|| p.child_by_field_name("pattern"));
            name.and_then(|n| n.utf8_text(source).ok())
                .unwrap_or_default()
                .to_string()
        })
    };
    let mut c = function.walk();
    let mut at = 0;
    for p in function.named_children(&mut c) {
        if p.kind() != "parameter" {
            continue;
        }
        let label = label(p);
        if p.id() == parameter.id() {
            return Some(label.map_or(OcamlArg::At(at), OcamlArg::Labeled));
        }
        at += u32::from(label.is_none());
    }
    None
}

/// The parameter a bare name is, of the innermost `let` around it, and where
/// that `let` starts. `None` when something between them may bind the name.
fn parameter_named(name: Node, source: &[u8]) -> Option<(u32, OcamlArg)> {
    let wanted = name.utf8_text(source).ok()?;
    let binds = |n: Node| {
        let mut left = vec![n];
        while let Some(n) = left.pop() {
            if matches!(n.kind(), "value_name" | "value_pattern" | "field_name")
                && n.utf8_text(source).is_ok_and(|t| t == wanted)
            {
                return true;
            }
            let mut c = n.walk();
            left.extend(n.named_children(&mut c));
        }
        false
    };
    let mut at = name;
    while let Some(p) = at.parent() {
        let mut c = p.walk();
        match p.kind() {
            "match_case" if p.child_by_field_name("pattern").is_some_and(binds) => {
                return None;
            }
            "let_expression" => {
                let hidden = p
                    .named_children(&mut c)
                    .filter(|k| k.kind() == "value_definition")
                    .flat_map(|d| {
                        let mut c = d.walk();
                        d.named_children(&mut c).collect::<Vec<_>>()
                    })
                    .filter_map(|b| b.child_by_field_name("pattern"))
                    .any(binds);
                if hidden {
                    return None;
                }
            }
            "let_binding" | "fun_expression" | "method_definition" => {
                let found = p
                    .named_children(&mut c)
                    .filter(|k| k.kind() == "parameter")
                    .find(|k| binds(*k));
                if let Some(found) = found {
                    let own = p.kind() == "let_binding";
                    let arg = own.then(|| argument_of(p, found, source)).flatten()?;
                    return Some((p.start_byte() as u32, arg));
                }
            }
            _ => {}
        }
        at = p;
    }
    None
}

fn is_interface(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "mli")
}

fn read_interface(root: Node, source: &[u8]) -> OcamlInterface {
    let mut out = OcamlInterface::default();
    let mut left = vec![(root, true)];
    while let Some((n, top)) = left.pop() {
        let mut name = |kind: &str| {
            if let Some(n) = named_child_of(n, kind) {
                let text = n.utf8_text(source).unwrap_or("").to_string();
                out.names.push((text, top));
            }
        };
        let mut below = top;
        match n.kind() {
            "value_specification" | "external" => {
                name("value_name");
                continue;
            }
            "module_type_definition" | "type_definition" => continue,
            "include_module_type" => {
                out.nested_open = true;
                out.open |= top;
                continue;
            }
            "module_binding" => {
                name("module_name");
                out.nested_open |= n
                    .child_by_field_name("module_type")
                    .is_some_and(|t| t.kind() != "signature");
                below = false;
            }
            _ => {}
        }
        let mut c = n.walk();
        left.extend(n.named_children(&mut c).map(|k| (k, below)));
    }
    out
}

fn named_child_of<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c).find(|n| n.kind() == kind)
}

fn has_token(node: Node, token: &str) -> bool {
    let mut c = node.walk();
    node.children(&mut c).any(|n| n.kind() == token)
}

/// Where the names of a `let` or `module` binding come into scope: after
/// the whole definition, or from its start with `rec`.
fn declared_from(binding: Node, rec: bool) -> u32 {
    let whole = binding.parent().unwrap_or(binding);
    if rec {
        whole.start_byte() as u32
    } else {
        whole.end_byte() as u32
    }
}

/// A `dune` file larger than this is not read.
const MAX_DUNE_BYTES: u64 = 1 << 20;

/// Records how `dune` builds each file ([`OcamlUnit`]): the files of a
/// directory (with `include_subdirs`, those below it too) are modules that
/// see each other, and the modules of the libraries its stanzas name.
pub fn settle_units(facts: &mut [&mut FileFacts], tree: &crate::TreeFiles) {
    let mut read: HashMap<PathBuf, Option<DuneFile>> = HashMap::new();
    for f in facts.iter_mut() {
        let path = f.path.clone();
        let Some(dir) = path.parent() else { continue };
        let mut unit = OcamlUnit {
            group: dir.to_string_lossy().into_owned(),
            ..OcamlUnit::default()
        };
        for at in dir.ancestors() {
            let dune = read.entry(at.to_path_buf()).or_insert_with(|| {
                let file = at.join("dune");
                tree.contains(&file)
                    .then(|| tree.read_text(&file, MAX_DUNE_BYTES))
                    .flatten()
                    .map(|t| read_dune(&t))
                    .filter(|d| !d.stanzas.is_empty())
            });
            let Some(dune) = dune else { continue };
            if at == dir || dune.include_subdirs {
                unit.group = at.to_string_lossy().into_owned();
                let mut libraries: Vec<String> = Vec::new();
                for l in dune.stanzas.iter().flat_map(|s| &s.libraries) {
                    if !libraries.contains(l) {
                        libraries.push(l.clone());
                    }
                }
                unit.libraries = Some(libraries);
                let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                unit.library = dune.library_of(name);
            }
            break;
        }
        f.ocaml_unit = Some(unit);
    }
}

#[derive(Debug, Default)]
struct DuneFile {
    include_subdirs: bool,
    stanzas: Vec<DuneStanza>,
}

/// A `library`, `executable(s)` or `test(s)` of a `dune` file.
#[derive(Debug, Default)]
struct DuneStanza {
    library: Option<OcamlLibrary>,
    libraries: Vec<String>,
    /// The `modules` field: whether it starts from all of them, those it
    /// adds and those it takes out. `None` when not written.
    modules: Option<(bool, Vec<String>, Vec<String>)>,
}

impl DuneFile {
    /// The library that holds the module of a file `name.ml`.
    fn library_of(&self, name: &str) -> Option<OcamlLibrary> {
        let is = |m: &String| {
            let mut c = m.chars();
            let mut n = name.chars();
            c.next().map(|a| a.to_ascii_lowercase())
                == n.next().map(|b| b.to_ascii_lowercase())
                && c.as_str() == n.as_str()
        };
        let holds = |s: &&DuneStanza| match &s.modules {
            Some((all, with, without)) => {
                with.iter().any(is) || *all && !without.iter().any(is)
            }
            None => true,
        };
        // One that names the module, before one that takes the rest.
        self.stanzas
            .iter()
            .find(|s| {
                s.modules
                    .as_ref()
                    .is_some_and(|(_, with, _)| with.iter().any(is))
            })
            .or_else(|| {
                self.stanzas
                    .iter()
                    .filter(|s| s.library.is_some())
                    .find(holds)
            })
            .and_then(|s| s.library.clone())
    }
}

#[derive(Debug)]
enum Sexp {
    Atom(String),
    List(Vec<Sexp>),
}

impl Sexp {
    /// `(head item …)`.
    fn call(&self) -> Option<(&str, &[Sexp])> {
        match self {
            Sexp::List(l) => match l.split_first()? {
                (Sexp::Atom(head), rest) => Some((head, rest)),
                _ => None,
            },
            Sexp::Atom(_) => None,
        }
    }

    fn atom(&self) -> Option<&str> {
        match self {
            Sexp::Atom(a) => Some(a),
            Sexp::List(_) => None,
        }
    }
}

/// The lists and atoms of a `dune` file; what follows an unbalanced
/// parenthesis is dropped.
fn read_sexps(text: &str) -> Vec<Sexp> {
    let mut open: Vec<Vec<Sexp>> = vec![Vec::new()];
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        match c {
            '(' => open.push(Vec::new()),
            ')' => {
                let Some(done) = open.pop() else { break };
                let Some(outer) = open.last_mut() else {
                    return done;
                };
                outer.push(Sexp::List(done));
            }
            ';' => {
                for c in rest.by_ref() {
                    if c == '\n' {
                        break;
                    }
                }
            }
            '"' => {
                let mut atom = String::new();
                while let Some(c) = rest.next() {
                    match c {
                        '"' => break,
                        '\\' => atom.extend(rest.next()),
                        c => atom.push(c),
                    }
                }
                if let Some(l) = open.last_mut() {
                    l.push(Sexp::Atom(atom));
                }
            }
            c if c.is_whitespace() => {}
            c => {
                let mut atom = String::from(c);
                while let Some(&c) = rest.peek() {
                    if c.is_whitespace() || matches!(c, '(' | ')' | '"' | ';') {
                        break;
                    }
                    atom.push(c);
                    rest.next();
                }
                if let Some(l) = open.last_mut() {
                    l.push(Sexp::Atom(atom));
                }
            }
        }
    }
    open.into_iter().next().unwrap_or_default()
}

fn read_dune(text: &str) -> DuneFile {
    let mut out = DuneFile::default();
    // `(* -*- tuareg -*- *)`: an OCaml program that prints the file.
    if text.trim_start().starts_with("(*") {
        return out;
    }
    for item in read_sexps(text) {
        let Some((head, fields)) = item.call() else {
            continue;
        };
        match head {
            "include_subdirs" => {
                out.include_subdirs = fields
                    .first()
                    .and_then(Sexp::atom)
                    .is_some_and(|a| a != "no");
            }
            "library" | "executable" | "executables" | "test" | "tests" => {
                out.stanzas.push(read_stanza(head == "library", fields));
            }
            _ => {}
        }
    }
    out
}

fn read_stanza(library: bool, fields: &[Sexp]) -> DuneStanza {
    let mut s = DuneStanza::default();
    let mut names: [Option<String>; 2] = [None, None];
    let mut wrapped = true;
    for (field, values) in fields.iter().filter_map(Sexp::call) {
        let first = values.first().and_then(Sexp::atom);
        match field {
            "name" => names[0] = first.map(str::to_string),
            "public_name" => names[1] = first.map(str::to_string),
            "wrapped" => wrapped = first != Some("false"),
            "libraries" => {
                for v in values {
                    match v {
                        Sexp::Atom(a) => s.libraries.push(a.clone()),
                        Sexp::List(_) => {
                            if let Some(("re_export", l)) = v.call() {
                                s.libraries.extend(
                                    l.iter().filter_map(Sexp::atom).map(str::to_string),
                                );
                            }
                        }
                    }
                }
            }
            "modules" => {
                let (mut all, mut with, mut without) = (false, Vec::new(), Vec::new());
                let mut taking_out = false;
                let mut left: Vec<&Sexp> = values.iter().rev().collect();
                while let Some(v) = left.pop() {
                    match v {
                        Sexp::List(l) => left.extend(l.iter().rev()),
                        Sexp::Atom(a) => match a.as_str() {
                            ":standard" => all = true,
                            "\\" => taking_out = true,
                            m if taking_out => without.push(m.to_string()),
                            m => with.push(m.to_string()),
                        },
                    }
                }
                s.modules = Some((all, with, without));
            }
            _ => {}
        }
    }
    if library {
        // `(public_name a-b)` alone names the module `a_b`.
        let [name, public] = names;
        let own = name.or_else(|| public.as_ref().map(|p| p.replace(['-', '.'], "_")));
        s.library = own.map(|own| OcamlLibrary {
            names: std::iter::once(own).chain(public).collect(),
            wrapped,
        });
    }
    s
}

/// Whether a `let_binding` is a `let … in` local (its definition sits in
/// an expression), not a module-level or class-level `let`.
fn is_local_let(binding: Node) -> bool {
    binding.parent().is_some_and(|p| {
        p.kind() == "let_expression"
            || p.parent().is_some_and(|g| g.kind() == "let_expression")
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
        p.set_language(&tree_sitter_ocaml::LANGUAGE_OCAML.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        OcamlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ml"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn submodules_qualify_their_functions() {
        let f = extract(
            "let f x = x\nmodule A = struct\n  let f x = x\n  \
             module B = struct let f x = x end\n  let g x = x\nend\n\
             module F (X : S) = struct let f x = x end\nlet h x = x\n",
        );
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["f", "A::f", "A::B::f", "A::g", "F::f", "h"]);
    }

    #[test]
    fn a_dune_file_names_the_modules_of_its_libraries() {
        let d = read_dune(
            "; a comment\n(include_subdirs unqualified)\n\
             (library (public_name my.lib) (name mylib) (wrapped false)\n\
              (modules :standard \\ main) (libraries a (re_export b) (select x from)))\n\
             (executable (name main) (modules main) (libraries mylib))\n",
        );
        assert!(d.include_subdirs);
        let l = d.library_of("util").unwrap();
        assert_eq!(l.names, ["mylib", "my.lib"]);
        assert!(!l.wrapped);
        assert_eq!(d.library_of("main"), None);
        assert_eq!(d.stanzas[0].libraries, ["a", "b"]);
        assert!(
            read_dune("(* -*- tuareg -*- *)\n(library (name x))")
                .stanzas
                .is_empty()
        );
        assert!(read_dune("(library (name x)").stanzas.is_empty());
    }

    #[test]
    fn plugin_loads() {
        let plugin = OcamlPlugin;
        assert_eq!(plugin.id(), "ocaml");
        assert!(plugin.extensions().contains(&".ml"));
        assert!(plugin.extensions().contains(&".mli"));
    }

    #[test]
    fn let_bindings_and_call() {
        // No enclosing `module M = struct ... end`, so `OcamlWalker::module`
        // stays empty and qualified names are the bare simple names.
        let src = "let helper x = x + 1\n\nlet main () = helper 41\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert!(names.contains(&"helper"), "got: {names:?}");
        assert!(names.contains(&"main"), "got: {names:?}");
        let refs: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert!(refs.contains(&"helper"), "got: {refs:?}");
    }

    /// A local `let` binding no function (`let doc = "…" in`) is data, never
    /// a callable: a bare call of the name elsewhere is not it. A
    /// module-level one may be a function written point-free and stays.
    #[test]
    fn local_data_bindings_are_not_callables() {
        let src = "let count =\n  let doc = \"n\" in\n  Arg.opt doc\nlet cmd =\n  let info = Cmd.info \"x\" in\n  Cmd.v info\nlet run () = let local x = x in local 1\nlet k = fun x -> x\n";
        let f = extract(src);
        let names: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(names, ["count", "cmd", "run", "local", "k"], "{names:?}");
        for d in ["count", "doc", "cmd", "info"] {
            assert!(
                f.data_members.iter().any(|m| m == d),
                "{d}: {:?}",
                f.data_members
            );
        }
    }

    #[test]
    fn open_is_recorded() {
        let f = extract("open Printf\n\nlet go () = ()\n");
        let paths: Vec<&str> = f.imports.iter().map(|i| i.path.as_str()).collect();
        assert!(paths.contains(&"Printf"), "got: {paths:?}");
    }

    #[test]
    fn qualified_names_record_their_top_module_once() {
        let f = extract(
            "let t = Alcotest.run \"x\" [] ;; let u = Alcotest.check ;; let v = Cmdliner.Cmd.v i t\n",
        );
        let uses: Vec<_> = f
            .imports
            .iter()
            .filter(|i| i.kind == "module-use")
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(uses, ["Alcotest", "Cmdliner"], "{:?}", f.imports);
    }

    #[test]
    fn an_opened_module_is_not_also_a_file_wide_module_use() {
        // `let open M in e` and `M.(e)` open `M` in `e` only: the module
        // is the scoped `open` record and nothing file-wide.
        let f = extract(
            "let a () = let open Lwt in return ()\nlet b () = Async.(upon ())\nopen Core\nlet c () = Fmt.pr \"x\"\n",
        );
        let uses: Vec<_> = f
            .imports
            .iter()
            .filter(|i| i.kind == "module-use")
            .map(|i| i.path.as_str())
            .collect();
        assert_eq!(uses, ["Fmt"], "{:?}", f.imports);
        let opens: Vec<_> = f
            .imports
            .iter()
            .filter(|i| i.kind == "open")
            .map(|i| (i.path.as_str(), i.scope.is_some()))
            .collect();
        assert_eq!(
            opens,
            [("Lwt", true), ("Async", true), ("Core", false)],
            "{:?}",
            f.imports
        );
    }

    /// WS14b: a call to the name of the non-recursive `let` it sits in
    /// names that binding as one it cannot reach; under `let rec` it can.
    #[test]
    fn a_non_recursive_let_does_not_see_itself() {
        let f = extract(
            "let helper x = x + 1\nlet helper x = helper (x * 2)\n\
             let rec loop n = loop (n - 1)\n",
        );
        let second = f
            .definitions
            .iter()
            .filter(|d| d.simple_name == "helper")
            .nth(1)
            .map(|d| d.start_byte);
        let calls: Vec<(&str, Option<u32>)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.not_def))
            .collect();
        assert!(second.is_some(), "{:?}", f.definitions);
        assert_eq!(calls, vec![("helper", second), ("loop", None)], "{calls:?}");
    }

    fn extract_with_refs(src: &str, refs: bool) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_ocaml::LANGUAGE_OCAML.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        OcamlPlugin.extract(
            &crate::ExtractCtx::plain().with_reference_sites(refs),
            FileId::new(0),
            &PathBuf::from("/tmp/__cgg_test__/x.ml"),
            &tree,
            src.as_bytes(),
        )
    }

    /// WS26b: a function used as a value is a reference site only when the
    /// run asks for them; an application's head is a call, never a value.
    #[test]
    fn function_values_are_reference_sites() {
        let src = "let h = List.map g1 [1]\nlet k = [1] |> List.map g2 |> g3\nlet c = g4 @@ 1\nlet r = { handler = g5; other = M.g6; M.g14; g15 }\nlet l = [g7; g8]\nlet a = [| g9 |]\nlet t = (g10, 1)\nlet v = g11\nlet ret () = g12\nlet lab = run ~f:g13\nlet ap = head 1\n";
        let f = extract_with_refs(src, true);
        let got: Vec<(String, String)> = f
            .references
            .iter()
            .filter(|r| r.value_ref)
            .map(|r| (r.receiver_hint.clone(), r.name.clone()))
            .collect();
        for (recv, name) in [
            ("", "g1"),
            ("", "g2"),
            ("", "g5"),
            ("", "M.g6"),
            ("", "g7"),
            ("", "g8"),
            ("", "g9"),
            ("", "g10"),
            ("", "g11"),
            ("", "g12"),
            ("", "g13"),
            ("", "g14"),
            ("", "g15"),
        ] {
            assert!(
                got.contains(&(recv.to_string(), name.to_string())),
                "missing {recv}.{name} in {got:?}"
            );
        }
        let names: Vec<&str> = got.iter().map(|(_, n)| n.as_str()).collect();
        // `x |> g3` and `g4 @@ x` are calls.
        for n in ["head", "run", "List.map", "Some", "g3", "g4"] {
            assert!(!names.contains(&n), "{n} recorded: {got:?}");
        }
        for n in ["g3", "g4"] {
            let calls = |r: &&RefRecord| r.name == n && !r.value_ref;
            assert_eq!(f.references.iter().filter(calls).count(), 1, "{n}");
        }
        assert!(
            !extract_with_refs(src, false)
                .references
                .iter()
                .any(|r| r.value_ref)
        );
    }
}
