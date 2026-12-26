//! The calls an Aura helper makes on itself.
//!
//! `<b>Helper.js` is one object literal of functions. In each of them, and
//! in the arrow functions inside, `this` is that object; in any other
//! function inside it is whatever that function is called on. A local that
//! is only ever given `this` (`var self = this;`) is the object too,
//! wherever it is in scope.

use std::collections::HashMap;
use std::path::Path;
use tree_sitter::Node;

/// Whether the path is that of a bundle's helper: `aura/<b>/<…>Helper.js`.
pub(super) fn is_helper(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with("Helper.js"))
        && path
            .parent()
            .and_then(|b| b.parent()?.file_name())
            .is_some_and(|d| d == "aura")
}

/// A name declared over a span of bytes.
struct Binding {
    start: usize,
    end: usize,
    /// It is given `this`, and nothing else.
    holds: bool,
    other: bool,
}

struct Reader<'a> {
    source: &'a [u8],
    bound: HashMap<&'a str, Vec<Binding>>,
    /// The names written, where, and whether `this` is what they get.
    written: Vec<(&'a str, usize, bool)>,
    /// Calls on a name, or on `this` (no name).
    calls: Vec<(Option<&'a str>, usize, &'a str)>,
}

/// The scopes around a node: the nearest function, and the nearest block.
#[derive(Clone, Copy)]
struct At<'t> {
    function: Node<'t>,
    block: Node<'t>,
    /// `this` is the helper.
    own: bool,
}

/// The calls on the helper of the functions of `object`, by the byte the
/// call starts at and the function called.
pub(super) fn calls(object: Node, source: &[u8]) -> Vec<(u32, String)> {
    let mut r = Reader {
        source,
        bound: HashMap::new(),
        written: Vec::new(),
        calls: Vec::new(),
    };
    let mut c = object.walk();
    for pair in object.named_children(&mut c) {
        let func = match pair.kind() {
            "pair" => pair.child_by_field_name("value"),
            "method_definition" => Some(pair),
            _ => None,
        };
        if let Some(f) = func.filter(|f| is_function(f.kind())) {
            r.function(f, f.kind() != "arrow_function");
        }
    }
    for (name, at, this) in std::mem::take(&mut r.written) {
        if let Some(b) = r.innermost(name, at) {
            b.holds |= this;
            b.other |= !this;
        }
    }
    let mut out = Vec::new();
    for (on, at, method) in std::mem::take(&mut r.calls) {
        let own = match on {
            None => true,
            Some(name) => r.innermost(name, at).is_some_and(|b| b.holds && !b.other),
        };
        if own {
            out.push((at as u32, method.to_string()));
        }
    }
    out
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "function_expression"
            | "function"
            | "arrow_function"
            | "function_declaration"
            | "generator_function"
            | "generator_function_declaration"
            | "method_definition"
    )
}

impl<'a> Reader<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn innermost(&mut self, name: &str, at: usize) -> Option<&mut Binding> {
        self.bound
            .get_mut(name)?
            .iter_mut()
            .filter(|b| b.start <= at && at < b.end)
            .min_by_key(|b| b.end - b.start)
    }

    fn bind(&mut self, name: &'a str, over: Node) {
        let (start, end) = (over.start_byte(), over.end_byte());
        let slot = self.bound.entry(name).or_default();
        if !slot.iter().any(|b| b.start == start && b.end == end) {
            slot.push(Binding {
                start,
                end,
                holds: false,
                other: false,
            });
        }
    }

    /// Every name a pattern gives a value to; a default's value is code.
    fn names<'t>(&self, pattern: Node<'t>, out: &mut Vec<Node<'t>>) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => out.push(pattern),
            "member_expression" | "subscript_expression" => {}
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(l) = pattern.child_by_field_name("left") {
                    self.names(l, out);
                }
            }
            "pair_pattern" => {
                if let Some(v) = pattern.child_by_field_name("value") {
                    self.names(v, out);
                }
            }
            _ => {
                let mut c = pattern.walk();
                for k in pattern.named_children(&mut c) {
                    self.names(k, out);
                }
            }
        }
    }

    /// Gives the names of `pattern` a value, `this` where `this` is set;
    /// `over` is where they are declared, if they are.
    fn give(&mut self, pattern: Node, over: Option<Node>, this: bool) {
        let mut names = Vec::new();
        self.names(pattern, &mut names);
        let this = this && pattern.kind() == "identifier";
        for n in names {
            let name = self.text(n);
            if let Some(over) = over {
                self.bind(name, over);
            }
            self.written.push((name, n.start_byte(), this));
        }
    }

    fn function(&mut self, f: Node, own: bool) {
        for field in ["parameters", "parameter"] {
            if let Some(p) = f.child_by_field_name(field) {
                self.give(p, Some(f), false);
            }
        }
        if f.kind() == "function_expression"
            && let Some(n) = f.child_by_field_name("name")
        {
            self.give(n, Some(f), false);
        }
        let at = At {
            function: f,
            block: f,
            own,
        };
        self.children(f, at);
    }

    fn children<'t>(&mut self, n: Node<'t>, at: At<'t>) {
        let mut c = n.walk();
        for k in n.named_children(&mut c) {
            self.visit(k, at);
        }
    }

    fn visit<'t>(&mut self, n: Node<'t>, mut at: At<'t>) {
        let is_this = |v: Option<Node>| at.own && v.is_some_and(|v| v.kind() == "this");
        match n.kind() {
            k if is_function(k) => {
                if k.ends_with("function_declaration")
                    && let Some(name) = n.child_by_field_name("name")
                {
                    self.give(name, Some(at.block), false);
                }
                self.function(n, at.own && k == "arrow_function");
                return;
            }
            "class" | "class_declaration" => {
                if n.kind() == "class_declaration"
                    && let Some(name) = n.child_by_field_name("name")
                {
                    self.give(name, Some(at.block), false);
                }
                at.own = false;
            }
            "statement_block" if n.parent() != Some(at.function) => at.block = n,
            "for_statement" | "switch_body" => at.block = n,
            "catch_clause" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    self.give(p, Some(n), false);
                }
            }
            "for_in_statement" => {
                at.block = n;
                if let Some(l) = n.child_by_field_name("left") {
                    let over = n
                        .child_by_field_name("kind")
                        .map(|k| if k.kind() == "var" { at.function } else { n });
                    self.give(l, over, false);
                }
            }
            "variable_declarator" => {
                let var = n
                    .parent()
                    .is_some_and(|p| p.kind() == "variable_declaration");
                let over = if var { at.function } else { at.block };
                let value = n.child_by_field_name("value");
                if let Some(name) = n.child_by_field_name("name") {
                    if value.is_some() {
                        self.give(name, Some(over), is_this(value));
                    } else if name.kind() == "identifier" {
                        self.bind(self.text(name), over);
                    }
                }
            }
            "assignment_expression" => {
                if let Some(l) = n.child_by_field_name("left") {
                    self.give(l, None, is_this(n.child_by_field_name("right")));
                }
            }
            "augmented_assignment_expression" | "update_expression" => {
                let to = n
                    .child_by_field_name("left")
                    .or_else(|| n.child_by_field_name("argument"));
                if let Some(to) = to {
                    self.give(to, None, false);
                }
            }
            "call_expression" => {
                if let Some(f) = n.child_by_field_name("function")
                    && f.kind() == "member_expression"
                    && let Some(on) = f.child_by_field_name("object")
                    && let Some(method) = f.child_by_field_name("property")
                {
                    let on = match on.kind() {
                        "this" if at.own => Some(None),
                        "identifier" => Some(Some(self.text(on))),
                        _ => None,
                    };
                    if let Some(on) = on {
                        self.calls.push((on, n.start_byte(), self.text(method)));
                    }
                }
            }
            _ => {}
        }
        self.children(n, at);
    }
}
