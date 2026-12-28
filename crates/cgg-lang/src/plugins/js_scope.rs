//! Which bare names a JS/TS file calls without binding them, and which it
//! makes global ([`cgg_core::JsFacts`]).
//!
//! A module sees its own declarations, its imports and the global scope. A
//! bare call of a name it binds nowhere can only reach a global: what a
//! script (a file with no `import`, `export` or CommonJS export) declares at
//! top level, or what some file writes there (`window.f = …`).

use std::collections::BTreeSet;

use cgg_core::{FileFacts, JsFacts};
use tree_sitter::Node;

/// Names of the global object.
const GLOBAL_OBJECTS: &[&str] = &["window", "global", "globalThis", "self", "root"];

/// Names bound and written, collected while the plugin walks the file.
#[derive(Debug, Default)]
pub(super) struct Scope<'a> {
    bound: BTreeSet<&'a str>,
    /// Plain names some assignment writes.
    assigned: BTreeSet<&'a str>,
    globals: BTreeSet<&'a str>,
    /// Names an ambient declaration of the file's own level declares.
    ambient: BTreeSet<&'a str>,
    /// The file has `import` or `export` statements.
    module: bool,
    /// A `with` statement: any name may be a member of its object.
    open: bool,
}

fn text<'a>(n: Node, source: &'a [u8]) -> &'a str {
    std::str::from_utf8(&source[n.byte_range()]).unwrap_or("")
}

/// The global object, `(window as any)` included.
fn is_global(n: Node, source: &[u8]) -> bool {
    GLOBAL_OBJECTS.contains(&text(super::js_objects::unwrap(n), source))
}

/// The names a binding pattern binds; its default values and types bind
/// nothing.
fn pattern<'a>(n: Node, source: &'a [u8], out: &mut BTreeSet<&'a str>) {
    match n.kind() {
        "identifier" | "shorthand_property_identifier_pattern" | "type_identifier" => {
            out.insert(text(n, source));
        }
        "assignment_pattern" | "object_assignment_pattern" => {
            if let Some(l) = n.child_by_field_name("left") {
                pattern(l, source, out);
            }
        }
        "pair_pattern" => {
            if let Some(v) = n.child_by_field_name("value") {
                pattern(v, source, out);
            }
        }
        "required_parameter" | "optional_parameter" => {
            if let Some(p) = n.child_by_field_name("pattern") {
                pattern(p, source, out);
            }
        }
        "array_pattern"
        | "object_pattern"
        | "rest_pattern"
        | "formal_parameters"
        | "parenthesized_expression" => {
            let mut c = n.walk();
            for k in n.named_children(&mut c) {
                pattern(k, source, out);
            }
        }
        _ => {}
    }
}

/// The names a declaration statement declares.
fn declared<'a>(decl: Node, source: &'a [u8], out: &mut BTreeSet<&'a str>) {
    match decl.kind() {
        "lexical_declaration" | "variable_declaration" => {
            let mut c = decl.walk();
            for d in decl.named_children(&mut c) {
                if let Some(name) = d.child_by_field_name("name") {
                    pattern(name, source, out);
                }
            }
        }
        _ => {
            if let Some(name) = decl.child_by_field_name("name") {
                pattern(name, source, out);
            }
        }
    }
}

impl<'a> Scope<'a> {
    pub(super) fn note(&mut self, n: Node, kind: &str, source: &'a [u8]) {
        match kind {
            "variable_declarator"
            | "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "function_signature"
            | "class_declaration"
            | "abstract_class_declaration"
            | "class"
            | "enum_declaration"
            | "internal_module"
            | "module" => {
                if let Some(name) = n.child_by_field_name("name") {
                    pattern(name, source, &mut self.bound);
                }
            }
            "formal_parameters" => pattern(n, source, &mut self.bound),
            "arrow_function" | "catch_clause" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    pattern(p, source, &mut self.bound);
                }
            }
            // `for (const x of xs)`; without a keyword it writes `x`.
            "for_in_statement" => {
                if let Some(l) = n.child_by_field_name("left") {
                    if n.child_by_field_name("kind").is_some() {
                        pattern(l, source, &mut self.bound);
                    } else {
                        pattern(l, source, &mut self.assigned);
                    }
                }
            }
            "import_statement" | "import_alias" => {
                self.module |= n.kind() == "import_statement";
                let mut stack = vec![n];
                while let Some(k) = stack.pop() {
                    if k.kind() == "identifier" {
                        self.bound.insert(text(k, source));
                    }
                    let mut c = k.walk();
                    stack.extend(k.named_children(&mut c));
                }
            }
            "export_statement" => self.module = true,
            "ambient_declaration" => self.ambient(n, source),
            "assignment_expression" => {
                if let Some(l) = n.child_by_field_name("left") {
                    self.written(l, source);
                }
            }
            "call_expression" => self.copied(n, source),
            "comment" => {
                // `/* global load, save:writable */`, for a linter.
                let t = text(n, source);
                if let Some(names) = t
                    .strip_prefix("/*")
                    .map(str::trim_start)
                    .and_then(|t| {
                        t.strip_prefix("globals")
                            .or_else(|| t.strip_prefix("global"))
                    })
                    .filter(|t| t.starts_with(char::is_whitespace))
                {
                    self.bound.extend(
                        names
                            .trim_end_matches("*/")
                            .split(|c: char| c == ',' || c.is_whitespace())
                            .map(|w| w.split(':').next().unwrap_or(w))
                            .filter(|w| !w.is_empty()),
                    );
                }
            }
            "with_statement" => self.open = true,
            _ => {}
        }
    }

    /// `declare function f(): void` and `declare global { function f(): void }`.
    fn ambient(&mut self, n: Node, source: &'a [u8]) {
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        let global = kids.iter().any(|k| k.kind() == "global");
        for k in kids {
            if global && k.kind() == "statement_block" {
                let mut kc = k.walk();
                for d in k.named_children(&mut kc) {
                    let d = match d.kind() {
                        "export_statement" | "ambient_declaration" => {
                            d.named_child(0).unwrap_or(d)
                        }
                        _ => d,
                    };
                    declared(d, source, &mut self.globals);
                }
            } else if k.is_named() {
                declared(k, source, &mut self.ambient);
            }
        }
    }

    /// What an assignment's left side writes.
    fn written(&mut self, left: Node, source: &'a [u8]) {
        let on_global = left
            .child_by_field_name("object")
            .is_some_and(|o| is_global(o, source));
        match left.kind() {
            "member_expression" if on_global => {
                if let Some(p) = left.child_by_field_name("property") {
                    self.globals.insert(text(p, source));
                }
            }
            "subscript_expression" if on_global => {
                let key = left.child_by_field_name("index");
                self.globals
                    .insert(match key.filter(|k| k.kind() == "string") {
                        Some(k) => text(k, source).trim_matches(['"', '\'']),
                        None => "*",
                    });
            }
            _ => pattern(left, source, &mut self.assigned),
        }
    }

    /// `Object.assign(global, { load, save })`, `Object.defineProperty(window,
    /// 'load', …)`.
    fn copied(&mut self, call: Node, source: &'a [u8]) {
        let Some(f) = call.child_by_field_name("function") else {
            return;
        };
        let assign = match text(f, source) {
            "Object.assign" => true,
            "Object.defineProperty" => false,
            _ => return,
        };
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };
        if !args.named_child(0).is_some_and(|a| is_global(a, source)) {
            return;
        }
        let mut c = args.walk();
        for a in args.named_children(&mut c).skip(1) {
            match a.kind() {
                "string" if !assign => {
                    self.globals
                        .insert(text(a, source).trim_matches(['"', '\'']));
                    return;
                }
                "object" if assign => {
                    let mut ac = a.walk();
                    for m in a.named_children(&mut ac) {
                        let key = match m.kind() {
                            "shorthand_property_identifier" => Some(m),
                            "pair" => m.child_by_field_name("key"),
                            "method_definition" => m.child_by_field_name("name"),
                            _ => None,
                        };
                        self.globals.insert(match key {
                            Some(k) if k.kind() != "computed_property_name" => {
                                text(k, source).trim_matches(['"', '\''])
                            }
                            _ => "*",
                        });
                    }
                }
                _ => {
                    self.globals.insert("*");
                }
            }
        }
    }

    /// What the walk found, once `facts` holds the file's calls.
    pub(super) fn finish(
        mut self,
        root: Node,
        source: &[u8],
        facts: &FileFacts,
    ) -> Option<Box<JsFacts>> {
        let src = std::str::from_utf8(source).unwrap_or("");
        let commonjs = ["module.exports", "exports.", "require("]
            .iter()
            .any(|w| src.contains(w))
            // `if (typeof module !== 'undefined') module.exports = …`: a
            // script that is a module too.
            && !["typeof module", "typeof exports", "typeof require"]
                .iter()
                .any(|w| src.contains(w));
        let script = !self.module && !commonjs;
        self.globals.extend(self.assigned.difference(&self.bound));
        if script {
            self.globals.append(&mut self.ambient);
        } else {
            self.bound.append(&mut self.ambient);
        }
        let unbound: BTreeSet<&str> = if self.open || root.has_error() {
            BTreeSet::new()
        } else {
            facts
                .references
                .iter()
                .filter(|r| {
                    matches!(r.receiver_hint.as_str(), "" | cgg_core::VALUE_REF_HINT)
                        && !r.dot_call
                })
                .map(|r| r.name.as_str())
                .filter(|n| !self.bound.contains(n))
                .collect()
        };
        let js = JsFacts {
            unbound: unbound.into_iter().map(str::to_string).collect(),
            script,
            global_names: self.globals.into_iter().map(str::to_string).collect(),
            ..JsFacts::default()
        };
        (js != JsFacts::default()).then(|| Box::new(js))
    }
}
