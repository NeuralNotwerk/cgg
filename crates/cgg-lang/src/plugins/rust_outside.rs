//! Which Rust receivers hold a value made of types from outside the tree.
//!
//! `n.parent().unwrap().kind()` with `n: tree_sitter::Node` calls a method
//! of tree-sitter, however many types of the tree have a `kind`. The type
//! of `n.parent()` is not known here, but a method of an outside type that
//! takes no type of the tree hands out none either, so every value reached
//! from `n` is an outside one.
//!
//! The pass walks each function with the names in scope and what they are
//! made of, starting from written types only (parameters, annotated
//! `let`s, fields, this file's return types), and records the method calls
//! whose receiver is such a value ([`cgg_core::OutsideReceiver`]). Any
//! step it cannot follow makes the value unknown and records nothing. The
//! resolver decides which crates are outside the tree.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::{FileFacts, OutsideReceiver};
use tree_sitter::Node;

/// What a value is made of: the paths of the outside types (empty for
/// builtin and prelude types alone), and the methods it came through.
#[derive(Clone, Debug, Default, PartialEq)]
struct Origin {
    types: BTreeSet<String>,
    via: BTreeSet<String>,
}

impl Origin {
    fn join(mut self, other: Origin) -> Origin {
        self.types.extend(other.types);
        self.via.extend(other.via);
        self
    }
}

/// Standard types in every file's scope, whose type arguments say what
/// they hold.
const PRELUDE_TYPES: &[&str] = &["Vec", "Option", "Result", "Box", "String"];

/// Adapters of `Option`, `Result` and iterators whose closure is handed
/// what the receiver holds and decides nothing about the result's type.
const KEEPING: &[&str] = &[
    "filter",
    "find",
    "rfind",
    "any",
    "all",
    "position",
    "rposition",
    "for_each",
    "inspect",
    "skip_while",
    "take_while",
    "is_some_and",
    "is_ok_and",
    "is_none_or",
    "max_by_key",
    "min_by_key",
    "partition",
    "retain",
    "sort_by_key",
];

/// Adapters whose closure is handed what the receiver holds, the result
/// being made of what it returns.
const MAPPING: &[&str] = &["map", "and_then", "filter_map", "flat_map", "find_map"];

/// Methods whose result type the caller picks.
const CONVERTING: &[&str] = &[
    "into",
    "try_into",
    "parse",
    "collect",
    "sum",
    "product",
    "json",
    "deserialize",
    "extract",
    "downcast",
    "downcast_ref",
    "downcast_mut",
    "map_or",
    "map_or_else",
    "fold",
    "try_fold",
    "scan",
    "zip",
];

/// How much of an expression one question may look at.
const MAX_STEPS: u32 = 64;

struct Pass<'a, 't> {
    source: &'a [u8],
    /// The names a `use` brings from another crate, with their path.
    imported: HashMap<String, String>,
    /// `(struct, field)` and `(owner or "", function)`: what this file
    /// declares them to be. `None` where two declarations share the key.
    fields: HashMap<(String, String), Option<Origin>>,
    returns: HashMap<(String, String), Option<Origin>>,
    /// The names in scope, innermost last; `None` for one not known.
    env: Vec<(&'t str, Option<Origin>)>,
    /// Where the innermost function's names start in [`Self::env`].
    floor: usize,
    /// The type whose `impl` is being walked.
    owner: String,
    out: Vec<OutsideReceiver>,
}

pub(super) fn record(root: Node, source: &[u8], facts: &mut FileFacts) {
    let mut imported: HashMap<String, String> = HashMap::new();
    let mut unclear: HashSet<String> = HashSet::new();
    for i in &facts.imports {
        if !matches!(i.kind.as_str(), "use" | "pub-use") {
            continue;
        }
        let path = i.path.trim().trim_start_matches("::");
        let name = if i.alias.is_empty() {
            path.rsplit("::").next().unwrap_or(path)
        } else {
            &i.alias
        };
        let outside = path.contains("::")
            && !matches!(path.split("::").next(), Some("crate" | "self" | "super"));
        // One name, two `use`s: only one of them is in scope at a site.
        if !outside || imported.get(name).is_some_and(|p| p != path) {
            unclear.insert(name.to_string());
        }
        imported.insert(name.to_string(), path.to_string());
    }
    imported.retain(|name, _| !unclear.contains(name));
    let mut pass = Pass {
        source,
        imported,
        fields: HashMap::new(),
        returns: HashMap::new(),
        env: Vec::new(),
        floor: 0,
        owner: String::new(),
        out: Vec::new(),
    };
    pass.declarations(root, "");
    pass.walk(root);
    facts.rust_outside_receivers = pass.out;
}

fn named<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    n.named_children(&mut n.walk())
        .filter(|c| !c.is_extra())
        .collect()
}

fn is_function(kind: &str) -> bool {
    matches!(kind, "function_item" | "function_signature_item")
}

impl<'a: 't, 't> Pass<'a, 't> {
    fn text(&self, n: Node) -> &'t str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn field_text(&self, n: Node, field: &str) -> &'t str {
        n.child_by_field_name(field).map_or("", |c| self.text(c))
    }

    /// The bare name of an `impl`'s type.
    fn impl_owner(&self, n: Node) -> String {
        let ty = self.field_text(n, "type");
        let head = ty.split('<').next().unwrap_or(ty).trim();
        head.rsplit("::").next().unwrap_or(head).to_string()
    }

    /// The fields and return types the file writes down.
    fn declarations(&mut self, n: Node<'t>, owner: &str) {
        for c in named(n) {
            match c.kind() {
                "impl_item" | "trait_item" | "mod_item" => {
                    let owner = match c.kind() {
                        "impl_item" => self.impl_owner(c),
                        "trait_item" => self.field_text(c, "name").to_string(),
                        _ => String::new(),
                    };
                    if let Some(body) = c.child_by_field_name("body") {
                        self.declarations(body, &owner);
                    }
                }
                kind if is_function(kind) => {
                    let ret = c
                        .child_by_field_name("return_type")
                        .and_then(|t| self.of_type(t));
                    let key = (owner.to_string(), self.field_text(c, "name").to_string());
                    note(&mut self.returns, key, ret);
                }
                "struct_item" => {
                    let name = self.field_text(c, "name").to_string();
                    for f in c.child_by_field_name("body").map_or(vec![], named) {
                        if f.kind() == "field_declaration" {
                            let ty = f
                                .child_by_field_name("type")
                                .and_then(|t| self.of_type(t));
                            let key =
                                (name.clone(), self.field_text(f, "name").to_string());
                            note(&mut self.fields, key, ty);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// What a value of a written type is made of. `None` when any part is
    /// a type of the tree, a type parameter, a trait object or not known.
    fn of_type(&self, t: Node) -> Option<Origin> {
        match t.kind() {
            "primitive_type" | "unit_type" | "never_type" => Some(Origin::default()),
            "reference_type" | "pointer_type" => {
                self.of_type(t.child_by_field_name("type")?)
            }
            "array_type" => self.of_type(t.child_by_field_name("element")?),
            "tuple_type" => self.join_all(named(t).into_iter().map(|e| self.of_type(e))),
            "generic_type" => {
                let head = self.of_type(t.child_by_field_name("type")?)?;
                let args = t.child_by_field_name("type_arguments")?;
                named(args)
                    .into_iter()
                    .filter(|a| a.kind() != "lifetime")
                    .try_fold(head, |o, a| Some(o.join(self.of_type(a)?)))
            }
            "type_identifier" => {
                let name = self.text(t);
                if PRELUDE_TYPES.contains(&name) && !self.imported.contains_key(name) {
                    return Some(Origin::default());
                }
                self.leaf(self.imported.get(name)?.clone())
            }
            "scoped_type_identifier" => {
                let text = self.text(t);
                let (head, rest) = text.split_once("::")?;
                if head.is_empty()
                    || rest.contains(['<', ' '])
                    || matches!(head, "crate" | "self" | "super")
                    || head.starts_with(char::is_uppercase)
                {
                    return None;
                }
                self.leaf(match self.imported.get(head) {
                    Some(path) => format!("{path}::{rest}"),
                    None => text.to_string(),
                })
            }
            _ => None,
        }
    }

    fn leaf(&self, path: String) -> Option<Origin> {
        Some(Origin {
            types: BTreeSet::from([path]),
            via: BTreeSet::new(),
        })
    }

    fn join_all(
        &self,
        parts: impl IntoIterator<Item = Option<Origin>>,
    ) -> Option<Origin> {
        parts
            .into_iter()
            .try_fold(Origin::default(), |o, p| Some(o.join(p?)))
    }

    fn lookup(&self, name: &str) -> Option<&Origin> {
        self.env[self.floor..]
            .iter()
            .rev()
            .find(|(n, _)| *n == name)?
            .1
            .as_ref()
    }

    /// What the value of an expression is made of.
    fn of(&mut self, e: Node<'t>, steps: &mut u32) -> Option<Origin> {
        *steps = steps.checked_sub(1)?;
        match e.kind() {
            "integer_literal" | "float_literal" | "string_literal"
            | "raw_string_literal" | "char_literal" | "boolean_literal"
            | "unit_expression" => Some(Origin::default()),
            "identifier" => self.lookup(self.text(e)).cloned(),
            "parenthesized_expression" | "try_expression" | "await_expression" => {
                self.of(e.named_child(0)?, steps)
            }
            "reference_expression" => self.of(e.child_by_field_name("value")?, steps),
            "unary_expression" => self.of(*named(e).last()?, steps),
            "index_expression" => self.of(e.named_child(0)?, steps),
            "type_cast_expression" => self.of_type(e.child_by_field_name("type")?),
            "binary_expression" => {
                let l = self.of(e.child_by_field_name("left")?, steps)?;
                Some(l.join(self.of(e.child_by_field_name("right")?, steps)?))
            }
            "range_expression" | "tuple_expression" | "array_expression" => {
                let mut out = Origin::default();
                for c in named(e) {
                    out = out.join(self.of(c, steps)?);
                }
                Some(out)
            }
            "field_expression" => {
                let base = e.child_by_field_name("value")?;
                let field = self.field_text(e, "field");
                if base.kind() == "self" {
                    let key = (self.owner.clone(), field.to_string());
                    return self.fields.get(&key)?.clone();
                }
                self.of(base, steps)
            }
            "call_expression" => self.of_call(e, steps),
            _ => None,
        }
    }

    fn of_call(&mut self, call: Node<'t>, steps: &mut u32) -> Option<Origin> {
        let callee = call.child_by_field_name("function")?;
        let args = call.child_by_field_name("arguments").map_or(vec![], named);
        match callee.kind() {
            "identifier" => match self.text(callee) {
                "Some" | "Ok" => self.of(*args.first()?, steps),
                name if self.env[self.floor..].iter().any(|(n, _)| *n == name) => None,
                name => self.returns.get(&(String::new(), name.into()))?.clone(),
            },
            "scoped_identifier" => {
                let (head, name) = self.text(callee).rsplit_once("::")?;
                (head == "Self")
                    .then(|| self.returns.get(&(self.owner.clone(), name.into())))??
                    .clone()
            }
            "field_expression" => {
                let recv = callee.child_by_field_name("value")?;
                let method = self.field_text(callee, "field");
                if recv.kind() == "self" {
                    let key = (self.owner.clone(), method.to_string());
                    return self.returns.get(&key)?.clone();
                }
                let mut from = self.of(recv, steps)?;
                if CONVERTING.contains(&method) {
                    return None;
                }
                for a in args {
                    if a.kind() != "closure_expression" {
                        from = from.join(self.of(a, steps)?);
                    } else if MAPPING.contains(&method) {
                        let mark = self.env.len();
                        self.bind_params(a, Some(&from));
                        let body = a.child_by_field_name("body");
                        let made = body.and_then(|b| self.of(b, steps));
                        self.env.truncate(mark);
                        from = from.join(made?);
                    } else if !KEEPING.contains(&method) {
                        return None;
                    }
                }
                from.via.insert(method.to_string());
                Some(from)
            }
            _ => None,
        }
    }

    /// Put the names a pattern binds in scope, each made of `origin`.
    fn bind(&mut self, pattern: Node<'t>, origin: Option<&Origin>) {
        match pattern.kind() {
            "identifier" | "shorthand_field_identifier" => {
                let name = self.text(pattern);
                self.env.push((name, origin.cloned()));
            }
            "scoped_identifier" | "type_identifier" | "scoped_type_identifier" => {}
            // `n @ Some(_)`, `Some(x)`, `(a, b)`, `P { x, y: z }`.
            _ => {
                let ctor = pattern.child_by_field_name("type").map(|t| t.id());
                for c in named(pattern) {
                    if Some(c.id()) != ctor {
                        self.bind(c, origin);
                    }
                }
            }
        }
    }

    fn bind_params(&mut self, function: Node<'t>, handed: Option<&Origin>) {
        for p in function
            .child_by_field_name("parameters")
            .map_or(vec![], named)
        {
            if p.kind() == "parameter" {
                let ty = p.child_by_field_name("type").and_then(|t| self.of_type(t));
                if let Some(pat) = p.child_by_field_name("pattern") {
                    self.bind(pat, ty.as_ref());
                }
            } else if !matches!(p.kind(), "self_parameter" | "attribute_item") {
                self.bind(p, handed);
            }
        }
    }

    fn value(&mut self, e: Option<Node<'t>>) -> Option<Origin> {
        self.of(e?, &mut MAX_STEPS.clone())
    }

    fn walk_all(&mut self, n: Node<'t>) {
        let mut cursor = n.walk();
        if cursor.goto_first_child() {
            loop {
                if cursor.node().is_named() {
                    self.walk(cursor.node());
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn walk_field(&mut self, n: Node<'t>, field: &str) {
        if let Some(c) = n.child_by_field_name(field) {
            self.walk(c);
        }
    }

    fn walk(&mut self, n: Node<'t>) {
        match n.kind() {
            "impl_item" => {
                let owner = self.impl_owner(n);
                let outer = std::mem::replace(&mut self.owner, owner);
                self.walk_field(n, "body");
                self.owner = outer;
            }
            // A function sees none of the names around it.
            "function_item" => {
                let (mark, floor) = (self.env.len(), self.floor);
                self.floor = mark;
                self.bind_params(n, None);
                self.walk_field(n, "body");
                self.env.truncate(mark);
                self.floor = floor;
            }
            "block" | "match_arm" => {
                let mark = self.env.len();
                self.walk_all(n);
                self.env.truncate(mark);
            }
            "let_declaration" => {
                let value = n.child_by_field_name("value");
                let made = match n.child_by_field_name("type") {
                    Some(t) => self.of_type(t),
                    None => self.value(value),
                };
                self.walk_field(n, "value");
                self.walk_field(n, "alternative");
                if let Some(p) = n.child_by_field_name("pattern") {
                    self.bind(p, made.as_ref());
                }
            }
            "let_condition" => {
                let made = self.value(n.child_by_field_name("value"));
                self.walk_field(n, "value");
                if let Some(p) = n.child_by_field_name("pattern") {
                    self.bind(p, made.as_ref());
                }
            }
            // The names a condition binds are the body's, not the `else`'s.
            "if_expression" | "while_expression" => {
                let mark = self.env.len();
                self.walk_field(n, "condition");
                self.walk_field(n, "consequence");
                self.walk_field(n, "body");
                self.env.truncate(mark);
                self.walk_field(n, "alternative");
            }
            "for_expression" => {
                let mark = self.env.len();
                let made = self.value(n.child_by_field_name("value"));
                self.walk_field(n, "value");
                if let Some(p) = n.child_by_field_name("pattern") {
                    self.bind(p, made.as_ref());
                }
                self.walk_field(n, "body");
                self.env.truncate(mark);
            }
            "match_pattern" => {
                let scrutinee = n
                    .parent()
                    .and_then(|arm| arm.parent()?.parent())
                    .and_then(|m| m.child_by_field_name("value"));
                let made = self.value(scrutinee);
                let guard = n.child_by_field_name("condition");
                for c in named(n) {
                    if guard.is_none_or(|g| g.id() != c.id()) {
                        self.bind(c, made.as_ref());
                    }
                }
                self.walk_field(n, "condition");
            }
            "closure_expression" => self.walk_closure(n, None),
            "call_expression" => self.walk_call(n),
            "macro_invocation" => {
                for t in named(n) {
                    if t.kind() == "token_tree" {
                        self.walk_tokens(t);
                    }
                }
            }
            "use_declaration" | "attribute_item" | "macro_definition" | "struct_item"
            | "enum_item" => {}
            _ => self.walk_all(n),
        }
    }

    fn walk_closure(&mut self, closure: Node<'t>, handed: Option<&Origin>) {
        let mark = self.env.len();
        self.bind_params(closure, handed);
        self.walk_field(closure, "body");
        self.env.truncate(mark);
    }

    fn walk_call(&mut self, call: Node<'t>) {
        let mut callee = call.child_by_field_name("function");
        if let Some(c) = callee.filter(|c| c.kind() == "generic_function") {
            callee = c.child_by_field_name("function");
        }
        let mut handed = None;
        if let Some(c) = callee {
            if c.kind() == "field_expression"
                && let Some(recv) = c.child_by_field_name("value")
            {
                let method = self.field_text(c, "field");
                handed = self.value(Some(recv));
                if let Some(o) = &handed {
                    self.note(method, call.start_byte(), o);
                }
                if !(KEEPING.contains(&method) || MAPPING.contains(&method)) {
                    handed = None;
                }
                self.walk(recv);
            } else {
                self.walk(c);
            }
        }
        for a in call.child_by_field_name("arguments").map_or(vec![], named) {
            if a.kind() == "closure_expression" {
                self.walk_closure(a, handed.as_ref());
            } else {
                self.walk(a);
            }
        }
    }

    /// `matches!(n.kind(), "a" | "b")`: a macro's arguments are tokens, in
    /// which only a call on a plain name is read.
    fn walk_tokens(&mut self, tree: Node<'t>) {
        let kids: Vec<Node<'t>> = tree.children(&mut tree.walk()).collect();
        for (i, k) in kids.iter().enumerate() {
            if k.kind() == "token_tree" {
                self.walk_tokens(*k);
                continue;
            }
            let called = k.kind() == "identifier"
                && i >= 2
                && kids[i - 1].kind() == "."
                && kids[i - 2].kind() == "identifier"
                && (i < 3 || !matches!(kids[i - 3].kind(), "." | "::"))
                && kids.get(i + 1).is_some_and(|a| {
                    a.kind() == "token_tree" && self.text(*a).starts_with('(')
                });
            if !called {
                continue;
            }
            // A closure or pattern among the tokens may bind the name anew.
            let recv = self.text(kids[i - 2]);
            let rebound = kids.windows(2).any(|w| {
                w[0].kind() == "|"
                    && w[1].kind() == "identifier"
                    && self.text(w[1]) == recv
            });
            if rebound {
                continue;
            }
            if let Some(o) = self.lookup(recv).cloned() {
                self.note(self.text(*k), k.start_byte(), &o);
            }
        }
    }

    fn note(&mut self, method: &str, at: usize, origin: &Origin) {
        // A name the standard library has is never looked up by name alone.
        if cgg_core::stdlib::stdlib_names("rust").is_some_and(|s| s.contains(method)) {
            return;
        }
        self.out.push(OutsideReceiver {
            site_byte: at as u32,
            method: method.to_string(),
            types: origin.types.iter().cloned().collect(),
            via: origin.via.iter().cloned().collect(),
        });
    }
}

/// Record a declaration; a second one under the same key that says
/// something else (`#[cfg]` twins, two traits) leaves it unknown.
fn note(
    map: &mut HashMap<(String, String), Option<Origin>>,
    key: (String, String),
    origin: Option<Origin>,
) {
    map.entry(key)
        .and_modify(|o| {
            if *o != origin {
                *o = None;
            }
        })
        .or_insert(origin);
}
