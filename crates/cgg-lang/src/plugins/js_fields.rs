//! What JS/TS objects are given when they are built, beyond what a class
//! says itself.
//!
//! [`built_by_functions`]: the fields a constructor function gives a `new
//! A()` (`function E() { this.a = new A() }`), for the functions on its
//! prototype. [`stored`]: the constructor parameters a class keeps in a
//! field (`this.check = check`), and what the file hands to constructors
//! (`new Runner(doCheck)`).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use cgg_core::{BuiltField, JsHanded, JsStoredParam};
use tree_sitter::Node;

use super::js_objects::unwrap;

fn text<'a>(n: Node, source: &'a [u8]) -> &'a str {
    std::str::from_utf8(&source[n.byte_range()]).unwrap_or("")
}

fn holds(source: &[u8], word: &str) -> bool {
    std::str::from_utf8(source).is_ok_and(|s| s.contains(word))
}

/// A function written with `this` of its own.
fn is_function(n: Node) -> bool {
    matches!(
        n.kind(),
        "function_declaration"
            | "function_expression"
            | "function"
            | "generator_function"
            | "generator_function_declaration"
    )
}

/// `E` of `E.prototype`.
fn prototype_of<'a>(n: Node, source: &'a [u8]) -> Option<&'a str> {
    let owner = n.child_by_field_name("object")?;
    (n.kind() == "member_expression"
        && owner.kind() == "identifier"
        && text(n.child_by_field_name("property")?, source) == "prototype")
        .then(|| text(owner, source))
}

/// The `this.<field>` names the function `f` reads, and those the functions
/// in it read of a `this` that is not `f`'s (`false`), each with its function.
fn fields_read<'a>(f: Node, source: &'a [u8]) -> BTreeSet<((u32, u32), bool, &'a str)> {
    let mut out = BTreeSet::new();
    let mut stack = vec![(f, f)];
    while let Some((n, of)) = stack.pop() {
        if n.kind() == "member_expression"
            && n.child_by_field_name("object")
                .is_some_and(|o| o.kind() == "this")
            && let Some(field) = n.child_by_field_name("property")
        {
            let span = (of.start_byte() as u32, of.end_byte() as u32);
            out.insert((span, of == f, text(field, source)));
        }
        let mut c = n.walk();
        stack.extend(
            n.named_children(&mut c)
                .map(|k| (k, if is_function(k) { k } else { of })),
        );
    }
    out
}

/// The fields of each constructor function, for it and each function on its
/// prototype that reads them, and where each is built; without a class for a
/// function inside one, whose `this` is another object. A name two functions of the file have
/// says nothing.
pub(super) fn built_by_functions(
    root: Node,
    source: &[u8],
) -> Vec<(BuiltField, Vec<u32>)> {
    if !holds(source, ".prototype") {
        return Vec::new();
    }
    let mut makers: BTreeMap<&str, Vec<Node>> = BTreeMap::new();
    let mut members: HashMap<&str, Vec<Node>> = HashMap::new();
    let mut c = root.walk();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "function_declaration" => {
                if let Some(name) = n.child_by_field_name("name") {
                    makers.entry(text(name, source)).or_default().push(n);
                }
            }
            "variable_declarator" => {
                if let (Some(name), Some(v)) = (
                    n.child_by_field_name("name"),
                    n.child_by_field_name("value"),
                ) && is_function(v)
                {
                    makers.entry(text(name, source)).or_default().push(v);
                }
            }
            "assignment_expression" => {
                if let (Some(l), Some(r)) = (
                    n.child_by_field_name("left"),
                    n.child_by_field_name("right"),
                ) {
                    if l.kind() == "identifier" && is_function(r) {
                        makers.entry(text(l, source)).or_default().push(r);
                    }
                    // `E.prototype.go = function () {…}`
                    if let Some(of) = l
                        .child_by_field_name("object")
                        .and_then(|o| prototype_of(o, source))
                        .filter(|_| is_function(r))
                    {
                        members.entry(of).or_default().push(r);
                    }
                    // `E.prototype = { go() {…}, stop: function () {…} }`
                    if let Some(of) =
                        prototype_of(l, source).filter(|_| r.kind() == "object")
                    {
                        let mut c = r.walk();
                        let own =
                            r.named_children(&mut c).filter_map(|m| match m.kind() {
                                "method_definition" => Some(m),
                                "pair" => m
                                    .child_by_field_name("value")
                                    .filter(|v| is_function(*v)),
                                _ => None,
                            });
                        members.entry(of).or_default().extend(own);
                    }
                }
            }
            _ => {}
        }
        c.reset(n);
        stack.extend(
            n.named_children(&mut c)
                .filter(|k| k.named_child_count() > 0),
        );
    }
    let mut out = Vec::new();
    for (name, made) in makers {
        let (Some(on), [maker]) = (members.get(name), made.as_slice()) else {
            continue;
        };
        let all = || std::iter::once(maker).chain(on);
        let bodies = all()
            .filter_map(|f| f.child_by_field_name("body"))
            .collect();
        let fields = super::javascript::constructed_fields(bodies, source);
        if fields.is_empty() {
            continue;
        }
        for ((start_byte, end_byte), own, field) in
            all().flat_map(|f| fields_read(*f, source))
        {
            if let Some((class, sites)) = fields.get(field) {
                let field = BuiltField {
                    start_byte,
                    end_byte,
                    field: field.to_string(),
                    class: if own { class.clone() } else { String::new() },
                };
                out.push((field, sites.clone()));
            }
        }
    }
    out
}

/// The names a constructor's parameters bind: by name, the place and, for a
/// destructured one, the key.
type Params<'a> = HashMap<&'a str, (u32, &'a str)>;

fn params<'a>(
    list: Node,
    source: &'a [u8],
    method: u32,
    stored: &mut Vec<JsStoredParam>,
) -> Params<'a> {
    let mut out = Params::new();
    let mut c = list.walk();
    let written = list
        .named_children(&mut c)
        .filter(|p| p.kind() != "comment" && p.kind() != "decorator");
    for (i, p) in written.enumerate() {
        let mut pc = p.walk();
        let property = p
            .children(&mut pc)
            .any(|k| matches!(k.kind(), "accessibility_modifier" | "readonly"));
        let p = p.child_by_field_name("pattern").unwrap_or(p);
        let p = p.child_by_field_name("left").unwrap_or(p);
        match p.kind() {
            "identifier" => {
                let name = text(p, source);
                out.insert(name, (i as u32, ""));
                if property {
                    stored.push(JsStoredParam {
                        method,
                        field: name.to_string(),
                        index: i as u32,
                        key: String::new(),
                    });
                }
            }
            // `constructor({ check, done: finish = noop })`
            "object_pattern" => {
                let mut kc = p.walk();
                for k in p.named_children(&mut kc) {
                    let (key, bound) = match k.kind() {
                        "pair_pattern" => {
                            (k.child_by_field_name("key"), k.child_by_field_name("value"))
                        }
                        _ => (Some(k), Some(k)),
                    };
                    let name = |n: Node| {
                        let n = n.child_by_field_name("left").unwrap_or(n);
                        matches!(
                            n.kind(),
                            "identifier"
                                | "property_identifier"
                                | "shorthand_property_identifier_pattern"
                        )
                        .then(|| text(n, source))
                    };
                    if let (Some(key), Some(bound)) =
                        (key.and_then(name), bound.and_then(name))
                    {
                        out.insert(bound, (i as u32, key));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// The function an argument may name: `f`, `this.m`, `this.m.bind(this)`.
fn named_function<'a>(n: Node, source: &'a [u8]) -> Option<&'a str> {
    let n = unwrap(n);
    match n.kind() {
        "identifier" | "shorthand_property_identifier" => Some(text(n, source)),
        "member_expression" => {
            (n.child_by_field_name("object")?.kind() == "this").then(|| text(n, source))
        }
        "call_expression" => {
            let f = n.child_by_field_name("function")?;
            let bound = f.child_by_field_name("object")?;
            (text(f.child_by_field_name("property")?, source) == "bind"
                && bound.kind() == "member_expression")
                .then(|| named_function(bound, source))
                .flatten()
        }
        _ => None,
    }
}

/// What the constructor call `call` of `class` hands over.
fn handed(
    call: Node,
    class: &str,
    method: Option<u32>,
    source: &[u8],
    out: &mut Vec<JsHanded>,
) {
    let Some(args) = call.child_by_field_name("arguments") else {
        return;
    };
    let mut add = |index: usize, key: &str, v: Node| {
        if let Some(value) = named_function(v, source) {
            out.push(JsHanded {
                class: class.to_string(),
                index: index as u32,
                key: key.to_string(),
                value: value.to_string(),
                value_byte: v.start_byte() as u32,
                method,
            });
        }
    };
    let mut c = args.walk();
    let given = args
        .named_children(&mut c)
        .filter(|a| a.kind() != "comment")
        // Past a spread no place is known.
        .take_while(|a| a.kind() != "spread_element");
    for (i, a) in given.enumerate() {
        if a.kind() != "object" {
            add(i, "", a);
            continue;
        }
        let mut kc = a.walk();
        for k in a.named_children(&mut kc) {
            match k.kind() {
                "shorthand_property_identifier" => add(i, text(k, source), k),
                "pair" => {
                    if let (Some(key), Some(v)) =
                        (k.child_by_field_name("key"), k.child_by_field_name("value"))
                    {
                        add(i, text(key, source), v);
                    }
                }
                _ => {}
            }
        }
    }
}

/// The constructor parameters the file's classes keep in a field, and the
/// functions it may hand to constructors.
pub(super) fn stored(
    root: Node,
    source: &[u8],
    grammar: &crate::Grammar,
) -> (Vec<JsStoredParam>, Vec<JsHanded>) {
    // Neither `new X(…)` nor a constructor: nothing to read.
    if !holds(source, "new ") && !holds(source, "constructor") {
        return Default::default();
    }
    let mut kept: Vec<JsStoredParam> = Vec::new();
    let mut given: Vec<JsHanded> = Vec::new();
    let mut of: HashMap<u32, Params<'_>> = HashMap::new();
    // Each node with the method whose `this` it sees, and whether it stands
    // in a class's body.
    let mut c = root.walk();
    let mut stack: Vec<(Node, Option<u32>, bool)> = vec![(root, None, false)];
    while let Some((n, mut this, in_class)) = stack.pop() {
        let kind = grammar.kind(n);
        match kind {
            "method_definition" => {
                let start = n.start_byte() as u32;
                let mut c = n.walk();
                let own = in_class && !n.children(&mut c).any(|k| k.kind() == "static");
                this = own.then_some(start);
                let constructor = n
                    .child_by_field_name("name")
                    .is_some_and(|k| text(k, source) == "constructor");
                if own
                    && constructor
                    && let Some(list) = n.child_by_field_name("parameters")
                {
                    of.insert(start, params(list, source, start, &mut kept));
                }
            }
            "class" | "class_declaration" | "abstract_class_declaration" => this = None,
            "function_declaration"
            | "function_expression"
            | "function"
            | "generator_function"
            | "generator_function_declaration" => this = None,
            // `this.check = check`, `this.check = check || noop`
            "assignment_expression" => {
                if let (Some(method), Some(l), Some(r)) = (
                    this,
                    n.child_by_field_name("left"),
                    n.child_by_field_name("right"),
                ) && let Some(field) = l
                    .child_by_field_name("property")
                    .filter(|_| l.kind() == "member_expression")
                    .filter(|_| {
                        l.child_by_field_name("object")
                            .is_some_and(|o| o.kind() == "this")
                    })
                    && let Some(params) = of.get(&method)
                {
                    let r = unwrap(r);
                    let r = r
                        .child_by_field_name("left")
                        .filter(|_| r.kind() == "binary_expression")
                        .filter(|_| {
                            r.child_by_field_name("operator")
                                .is_some_and(|o| matches!(o.kind(), "||" | "??"))
                        })
                        .unwrap_or(r);
                    if let Some((index, key)) = params.get(text(r, source)) {
                        kept.push(JsStoredParam {
                            method,
                            field: text(field, source).to_string(),
                            index: *index,
                            key: key.to_string(),
                        });
                    }
                }
            }
            "new_expression" => {
                if let Some(class) = n
                    .child_by_field_name("constructor")
                    .filter(|k| matches!(k.kind(), "identifier" | "member_expression"))
                {
                    handed(n, text(class, source), this, source, &mut given);
                }
            }
            "call_expression"
                if this.is_some()
                    && n.child_by_field_name("function")
                        .is_some_and(|f| f.kind() == "super") =>
            {
                handed(n, "super", this, source, &mut given);
            }
            _ => {}
        }
        let body = n.kind() == "class_body";
        c.reset(n);
        let kids = n
            .named_children(&mut c)
            .filter(|k| k.named_child_count() > 0);
        stack.extend(kids.map(|k| (k, this, body)));
    }
    kept.sort_by(|a, b| {
        (a.method, &a.field, a.index).cmp(&(b.method, &b.field, b.index))
    });
    kept.dedup();
    given.sort_by_key(|h| h.value_byte);
    (kept, given)
}
