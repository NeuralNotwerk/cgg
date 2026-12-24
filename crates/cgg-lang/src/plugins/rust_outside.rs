//! Which Rust receivers hold a value made of types from outside the tree.
//!
//! `n.parent().unwrap().kind()` with `n: tree_sitter::Node` calls a method
//! of tree-sitter, however many types of the tree have a `kind`. The type
//! of `n.parent()` is not known here, but a method of an outside type that
//! takes no type of the tree hands out none either, so every value reached
//! from `n` is an outside one.
//!
//! The pass walks each function once with the names in scope and what they
//! are made of, starting from written types only (parameters, annotated
//! `let`s, fields, this file's return types), and records the method calls
//! whose receiver is such a value ([`cgg_core::OutsideReceiver`]). Any
//! step it cannot follow makes the value unknown and records nothing. The
//! resolver decides which crates are outside the tree.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use cgg_core::{FileFacts, OutsideReceiver};
use tree_sitter::Node;

/// What a value is made of: a node of [`Pass::origins`].
type Origin = u32;

/// Made of builtin and prelude types alone.
const BUILTIN: Origin = 0;

/// Another crate's type, or what a method made of something, or two
/// origins together.
enum Made<'t> {
    Builtin,
    Type(String),
    Through(Origin, &'t str),
    Both(Origin, Origin),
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

/// Macros whose value is a builtin's or that never return.
const PLAIN_MACROS: &[&str] = &[
    "format",
    "matches",
    "panic",
    "unreachable",
    "todo",
    "unimplemented",
    "bail",
];

/// The node kinds the pass tells apart.
#[derive(Clone, Copy, PartialEq)]
enum K {
    Other,
    Skip,
    Literal,
    Name,
    /// The value of its first child, or of its `value`.
    First,
    Reference,
    Unary,
    Index,
    Cast,
    /// Made of all its parts.
    Parts,
    Field,
    Call,
    Closure,
    Block,
    If,
    Match,
    /// Yields nothing: `return x`, `a = b`.
    Unit,
    While,
    For,
    Let,
    LetCondition,
    Macro,
    Impl,
    Function,
}

fn kind_of(kind: &str) -> K {
    match kind {
        "line_comment"
        | "block_comment"
        | "use_declaration"
        | "attribute_item"
        | "inner_attribute_item"
        | "macro_definition"
        | "struct_item"
        | "enum_item"
        | "type_item" => K::Skip,
        "integer_literal" | "float_literal" | "string_literal" | "raw_string_literal"
        | "char_literal" | "boolean_literal" | "unit_expression" => K::Literal,
        "identifier" => K::Name,
        "parenthesized_expression"
        | "try_expression"
        | "await_expression"
        | "unsafe_block"
        | "async_block" => K::First,
        "reference_expression" => K::Reference,
        "unary_expression" => K::Unary,
        "index_expression" => K::Index,
        "type_cast_expression" => K::Cast,
        "binary_expression" | "range_expression" | "tuple_expression"
        | "array_expression" => K::Parts,
        "field_expression" => K::Field,
        "call_expression" => K::Call,
        "closure_expression" => K::Closure,
        "block" => K::Block,
        "if_expression" => K::If,
        "match_expression" => K::Match,
        "return_expression"
        | "break_expression"
        | "continue_expression"
        | "assignment_expression"
        | "compound_assignment_expr" => K::Unit,
        "while_expression" => K::While,
        "for_expression" => K::For,
        "let_declaration" => K::Let,
        "let_condition" => K::LetCondition,
        "macro_invocation" => K::Macro,
        "impl_item" | "trait_item" => K::Impl,
        "function_item" => K::Function,
        _ => K::Other,
    }
}

/// [`kind_of`] by kind id, and the ids of the fields read.
struct Grammar {
    kinds: Vec<K>,
    alternative: u16,
    arguments: u16,
    body: u16,
    condition: u16,
    consequence: u16,
    field: u16,
    function: u16,
    parameters: u16,
    pattern: u16,
    ty: u16,
    value: u16,
}

fn grammar(root: Node) -> &'static Grammar {
    static GRAMMAR: OnceLock<Grammar> = OnceLock::new();
    GRAMMAR.get_or_init(|| {
        let lang = root.language();
        let id = |f: &str| lang.field_id_for_name(f).map_or(0, std::num::NonZero::get);
        Grammar {
            kinds: (0..lang.node_kind_count() as u16)
                .map(|k| lang.node_kind_for_id(k).map_or(K::Other, kind_of))
                .collect(),
            alternative: id("alternative"),
            arguments: id("arguments"),
            body: id("body"),
            condition: id("condition"),
            consequence: id("consequence"),
            field: id("field"),
            function: id("function"),
            parameters: id("parameters"),
            pattern: id("pattern"),
            ty: id("type"),
            value: id("value"),
        }
    })
}

struct Pass<'a> {
    source: &'a [u8],
    g: &'static Grammar,
    origins: Vec<Made<'a>>,
    /// The names a `use` brings from another crate, with their path.
    imported: HashMap<String, String>,
    /// `(struct, field)` and `(owner or "", function)`: what this file
    /// declares them to be. `None` where two declarations share the key.
    fields: HashMap<(&'a str, &'a str), Option<Origin>>,
    returns: HashMap<(&'a str, &'a str), Option<Origin>>,
    /// The names in scope, innermost last; `None` for one not known.
    env: Vec<(&'a str, Option<Origin>)>,
    /// Where the innermost function's names start in [`Self::env`].
    floor: usize,
    /// The type or trait whose body is being walked.
    owner: &'a str,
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
    if imported.is_empty() {
        return;
    }
    let mut pass = Pass {
        source,
        g: grammar(root),
        origins: vec![Made::Builtin],
        imported,
        fields: HashMap::new(),
        returns: HashMap::new(),
        env: Vec::new(),
        floor: 0,
        owner: "",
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

impl<'a> Pass<'a> {
    fn text(&self, n: Node) -> &'a str {
        std::str::from_utf8(&self.source[n.byte_range()]).unwrap_or("")
    }

    fn field_text(&self, n: Node, field: &str) -> &'a str {
        n.child_by_field_name(field).map_or("", |c| self.text(c))
    }

    fn kind(&self, n: Node) -> K {
        let id = usize::from(n.kind_id());
        self.g.kinds.get(id).copied().unwrap_or(K::Other)
    }

    /// The bare name of an `impl`'s type, or of a trait.
    fn owner_of(&self, n: Node) -> &'a str {
        let field = if n.kind() == "trait_item" {
            "name"
        } else {
            "type"
        };
        let ty = self.field_text(n, field);
        let head = ty.split('<').next().unwrap_or(ty).trim();
        head.rsplit("::").next().unwrap_or(head)
    }

    /// The fields and return types the file writes down.
    fn declarations(&mut self, n: Node, owner: &'a str) {
        for c in named(n) {
            match c.kind() {
                "impl_item" | "trait_item" | "mod_item" => {
                    let owner = if c.kind() == "mod_item" {
                        ""
                    } else {
                        self.owner_of(c)
                    };
                    if let Some(body) = c.child_by_field_name("body") {
                        self.declarations(body, owner);
                    }
                }
                "function_item" | "function_signature_item" => {
                    let ret = c.child_by_field_name("return_type");
                    let ret = ret.and_then(|t| self.of_type(t));
                    let key = (owner, self.field_text(c, "name"));
                    declare(&mut self.returns, key, ret);
                }
                "struct_item" => {
                    let name = self.field_text(c, "name");
                    for f in c.child_by_field_name("body").map_or(vec![], named) {
                        if f.kind() == "field_declaration" {
                            let ty = f.child_by_field_name("type");
                            let ty = ty.and_then(|t| self.of_type(t));
                            let key = (name, self.field_text(f, "name"));
                            declare(&mut self.fields, key, ty);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn origin(&mut self, made: Made<'a>) -> Origin {
        self.origins.push(made);
        (self.origins.len() - 1) as Origin
    }

    fn both(&mut self, a: Origin, b: Origin) -> Origin {
        match (a, b) {
            (a, b) if a == b || b == BUILTIN => a,
            (BUILTIN, b) => b,
            _ => self.origin(Made::Both(a, b)),
        }
    }

    /// What a value of a written type is made of. `None` when any part is
    /// a type of the tree, a type parameter, a trait object or not known.
    fn of_type(&mut self, t: Node) -> Option<Origin> {
        match t.kind() {
            "primitive_type" | "unit_type" | "never_type" => Some(BUILTIN),
            "reference_type" | "pointer_type" => {
                self.of_type(t.child_by_field_name("type")?)
            }
            "array_type" => self.of_type(t.child_by_field_name("element")?),
            "tuple_type" => self.of_types(BUILTIN, t),
            "generic_type" => {
                let head = self.of_type(t.child_by_field_name("type")?)?;
                self.of_types(head, t.child_by_field_name("type_arguments")?)
            }
            "type_identifier" => {
                let name = self.text(t);
                match self.imported.get(name) {
                    Some(path) => Some(self.origin(Made::Type(path.clone()))),
                    None => PRELUDE_TYPES.contains(&name).then_some(BUILTIN),
                }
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
                let path = match self.imported.get(head) {
                    Some(path) => format!("{path}::{rest}"),
                    None => text.to_string(),
                };
                Some(self.origin(Made::Type(path)))
            }
            _ => None,
        }
    }

    fn of_types(&mut self, mut origin: Origin, list: Node) -> Option<Origin> {
        for t in named(list) {
            if t.kind() != "lifetime" {
                let made = self.of_type(t)?;
                origin = self.both(origin, made);
            }
        }
        Some(origin)
    }

    /// Put the names a pattern binds in scope, each made of `origin`.
    fn bind(&mut self, pattern: Node, origin: Option<Origin>) {
        match pattern.kind() {
            "identifier" | "shorthand_field_identifier" => {
                self.env.push((self.text(pattern), origin));
            }
            "scoped_identifier" | "type_identifier" | "scoped_type_identifier" => {}
            // `n @ Some(_)`, `Some(x)`, `(a, b)`, `P { x, y: z }`.
            _ => {
                let ctor = pattern.child_by_field_id(self.g.ty).map(|t| t.id());
                for c in named(pattern) {
                    if Some(c.id()) != ctor {
                        self.bind(c, origin);
                    }
                }
            }
        }
    }

    fn bind_params(&mut self, function: Node, handed: Option<Origin>) {
        let Some(params) = function.child_by_field_id(self.g.parameters) else {
            return;
        };
        for p in named(params) {
            if p.kind() == "parameter" {
                let ty = p.child_by_field_id(self.g.ty);
                let ty = ty.and_then(|t| self.of_type(t));
                if let Some(pat) = p.child_by_field_id(self.g.pattern) {
                    self.bind(pat, ty);
                }
            } else if !matches!(p.kind(), "self_parameter" | "attribute_item") {
                self.bind(p, handed);
            }
        }
    }

    fn walk_field(&mut self, n: Node, field: u16) -> Option<Origin> {
        self.walk(n.child_by_field_id(field)?)
    }

    /// Walk the named children; what the last one yields.
    fn walk_all(&mut self, n: Node) -> Option<Origin> {
        let mut last = Some(BUILTIN);
        let mut cursor = n.walk();
        if cursor.goto_first_child() {
            loop {
                let c = cursor.node();
                if c.is_named() && self.kind(c) != K::Skip {
                    last = self.walk(c);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
        }
        last
    }

    /// Walk an expression, statement or item, and say what its value is
    /// made of.
    fn walk(&mut self, n: Node) -> Option<Origin> {
        match self.kind(n) {
            K::Skip => None,
            K::Literal => Some(BUILTIN),
            K::Name => self.lookup(self.text(n)),
            K::First => self.walk_all(n),
            K::Reference => self.walk_field(n, self.g.value),
            K::Unary => self.walk_all(n),
            K::Index => {
                let mut parts = named(n).into_iter();
                let made = self.walk(parts.next()?);
                for p in parts {
                    self.walk(p);
                }
                made
            }
            K::Cast => {
                self.walk_field(n, self.g.value);
                self.of_type(n.child_by_field_id(self.g.ty)?)
            }
            K::Parts => {
                let mut made = Some(BUILTIN);
                for p in named(n) {
                    let part = self.walk(p);
                    made = made.zip(part).map(|(a, b)| self.both(a, b));
                }
                made
            }
            K::Field => {
                let base = n.child_by_field_id(self.g.value)?;
                if base.kind() == "self" {
                    let field = self.text(n.child_by_field_id(self.g.field)?);
                    return *self.fields.get(&(self.owner, field))?;
                }
                self.walk(base)
            }
            K::Call => self.walk_call(n),
            K::Closure => {
                self.walk_closure(n, None);
                None
            }
            K::Block => {
                let mark = self.env.len();
                let last = self.walk_all(n);
                self.env.truncate(mark);
                last
            }
            // The names a condition binds are the body's, not the `else`'s.
            K::If => {
                let mark = self.env.len();
                self.walk_field(n, self.g.condition);
                let then = self.walk_field(n, self.g.consequence);
                self.env.truncate(mark);
                let Some(alternative) = n.child_by_field_id(self.g.alternative) else {
                    return Some(BUILTIN);
                };
                let other = self.walk_all(alternative);
                then.zip(other).map(|(a, b)| self.both(a, b))
            }
            K::While => {
                let mark = self.env.len();
                self.walk_field(n, self.g.condition);
                self.walk_field(n, self.g.body);
                self.env.truncate(mark);
                Some(BUILTIN)
            }
            K::For => {
                let mark = self.env.len();
                let made = self.walk_field(n, self.g.value);
                if let Some(p) = n.child_by_field_id(self.g.pattern) {
                    self.bind(p, made);
                }
                self.walk_field(n, self.g.body);
                self.env.truncate(mark);
                Some(BUILTIN)
            }
            K::Match => {
                let held = self.walk_field(n, self.g.value);
                let mut made = Some(BUILTIN);
                for arm in n.child_by_field_id(self.g.body).map_or(vec![], named) {
                    let mark = self.env.len();
                    if let Some(p) = arm.child_by_field_id(self.g.pattern) {
                        let guard = p.child_by_field_id(self.g.condition);
                        for c in named(p) {
                            if guard.is_none_or(|g| g.id() != c.id()) {
                                self.bind(c, held);
                            }
                        }
                        if let Some(g) = guard {
                            self.walk(g);
                        }
                    }
                    let value = self.walk_field(arm, self.g.value);
                    made = made.zip(value).map(|(a, b)| self.both(a, b));
                    self.env.truncate(mark);
                }
                made
            }
            K::Unit => {
                self.walk_all(n);
                Some(BUILTIN)
            }
            K::Let => {
                let value = self.walk_field(n, self.g.value);
                self.walk_field(n, self.g.alternative);
                let made = match n.child_by_field_id(self.g.ty) {
                    Some(t) => self.of_type(t),
                    None => value,
                };
                if let Some(p) = n.child_by_field_id(self.g.pattern) {
                    self.bind(p, made);
                }
                Some(BUILTIN)
            }
            K::LetCondition => {
                let made = self.walk_field(n, self.g.value);
                if let Some(p) = n.child_by_field_id(self.g.pattern) {
                    self.bind(p, made);
                }
                Some(BUILTIN)
            }
            K::Macro => {
                for t in named(n) {
                    if t.kind() == "token_tree" {
                        self.walk_tokens(t);
                    }
                }
                PLAIN_MACROS
                    .contains(&self.field_text(n, "macro"))
                    .then_some(BUILTIN)
            }
            K::Impl => {
                let owner = self.owner_of(n);
                let outer = std::mem::replace(&mut self.owner, owner);
                self.walk_field(n, self.g.body);
                self.owner = outer;
                None
            }
            // A function sees none of the names around it.
            K::Function => {
                let (mark, floor) = (self.env.len(), self.floor);
                self.floor = mark;
                self.bind_params(n, None);
                self.walk_field(n, self.g.body);
                self.env.truncate(mark);
                self.floor = floor;
                Some(BUILTIN)
            }
            K::Other => {
                let last = self.walk_all(n);
                // `x;` yields nothing, and what is not read is not known.
                match n.kind() {
                    "expression_statement" if self.text(n).ends_with(';') => {
                        Some(BUILTIN)
                    }
                    "expression_statement" => last,
                    _ => None,
                }
            }
        }
    }

    fn scope_of(&self, name: &str) -> Option<Option<Origin>> {
        let names = self.env[self.floor..].iter().rev();
        names.into_iter().find(|(n, _)| *n == name).map(|(_, o)| *o)
    }

    fn lookup(&self, name: &str) -> Option<Origin> {
        self.scope_of(name)?
    }

    fn walk_closure(&mut self, closure: Node, handed: Option<Origin>) -> Option<Origin> {
        let mark = self.env.len();
        self.bind_params(closure, handed);
        let made = self.walk_field(closure, self.g.body);
        self.env.truncate(mark);
        made
    }

    fn walk_call(&mut self, call: Node) -> Option<Origin> {
        let callee = call.child_by_field_id(self.g.function)?;
        let args = call
            .child_by_field_id(self.g.arguments)
            .map_or(vec![], named);
        // `x.m::<T>()` states what it yields.
        let (callee, stated) = match callee.child_by_field_id(self.g.function) {
            Some(c) if callee.kind() == "generic_function" => (c, true),
            _ => (callee, false),
        };
        if self.kind(callee) != K::Field {
            let made = self.of_function(callee);
            let first = self.walk_args(&args);
            return match callee.kind() {
                "identifier" if matches!(self.text(callee), "Some" | "Ok") => first,
                "identifier" | "scoped_identifier" => made.filter(|_| !stated),
                _ => {
                    self.walk(callee);
                    None
                }
            };
        }
        let recv = callee.child_by_field_id(self.g.value)?;
        let method = self.text(callee.child_by_field_id(self.g.field)?);
        if recv.kind() == "self" {
            self.walk_args(&args);
            return *self.returns.get(&(self.owner, method))?;
        }
        let held = self.walk(recv);
        if let Some(o) = held {
            self.note(method, call.start_byte(), o);
        }
        let maps = MAPPING.contains(&method);
        let keeps = maps || KEEPING.contains(&method);
        let mut made = held.filter(|_| !stated && !CONVERTING.contains(&method));
        for a in args {
            let part = if self.kind(a) != K::Closure {
                self.walk(a)
            } else {
                let yields = self.walk_closure(a, held.filter(|_| keeps));
                if maps {
                    yields
                } else {
                    Some(BUILTIN).filter(|_| keeps)
                }
            };
            made = made.zip(part).map(|(a, b)| self.both(a, b));
        }
        made.map(|o| self.origin(Made::Through(o, method)))
    }

    /// Walk a call's arguments; what the first is made of.
    fn walk_args(&mut self, args: &[Node]) -> Option<Origin> {
        let mut made = args.iter().map(|a| self.walk(*a)).collect::<Vec<_>>();
        made.drain(..).next()?
    }

    /// What a function of this file is declared to return.
    fn of_function(&self, callee: Node) -> Option<Origin> {
        let text = self.text(callee);
        match text.rsplit_once("::") {
            None if self.scope_of(text).is_some() => None,
            None => *self.returns.get(&("", text))?,
            Some(("Self", name)) => *self.returns.get(&(self.owner, name))?,
            Some(_) => None,
        }
    }

    /// `matches!(n.kind(), "a" | "b")`: a macro's arguments are tokens, in
    /// which only a call on a plain name is read.
    fn walk_tokens(&mut self, tree: Node) {
        let kids: Vec<Node> = tree.children(&mut tree.walk()).collect();
        for (i, k) in kids.iter().enumerate() {
            if k.kind() == "token_tree" {
                self.walk_tokens(*k);
                continue;
            }
            let called = i >= 2
                && self.kind(*k) == K::Name
                && kids[i - 1].kind() == "."
                && self.kind(kids[i - 2]) == K::Name
                && (i < 3 || !matches!(kids[i - 3].kind(), "." | "::"))
                && kids.get(i + 1).is_some_and(|a| {
                    a.kind() == "token_tree" && self.text(*a).starts_with('(')
                });
            if !called {
                continue;
            }
            let recv = self.text(kids[i - 2]);
            let Some(o) = self.lookup(recv) else { continue };
            // A closure among the tokens may bind the name anew.
            let rebound = kids.windows(2).any(|w| {
                w[0].kind() == "|"
                    && w[1].kind() == "identifier"
                    && self.text(w[1]) == recv
            });
            if !rebound {
                self.note(self.text(*k), k.start_byte(), o);
            }
        }
    }

    fn note(&mut self, method: &str, at: usize, origin: Origin) {
        // A name the standard library has is never looked up by name alone.
        if cgg_core::stdlib::stdlib_names("rust").is_some_and(|s| s.contains(method)) {
            return;
        }
        let (mut types, mut via) = (Vec::new(), Vec::new());
        let mut seen: HashSet<Origin> = HashSet::new();
        let mut open = vec![origin];
        while let Some(o) = open.pop() {
            if !seen.insert(o) {
                continue;
            }
            match &self.origins[o as usize] {
                Made::Builtin => {}
                Made::Type(path) => types.push(path.clone()),
                Made::Through(from, m) => {
                    via.push((*m).to_string());
                    open.push(*from);
                }
                Made::Both(a, b) => open.extend([*a, *b]),
            }
        }
        for v in [&mut types, &mut via] {
            v.sort_unstable();
            v.dedup();
        }
        self.out.push(OutsideReceiver {
            site_byte: at as u32,
            method: method.to_string(),
            types,
            via,
        });
    }
}

/// Record a declaration; a second one under the same key (`#[cfg]` twins,
/// two traits, two modules) leaves it unknown.
fn declare<'a>(
    map: &mut HashMap<(&'a str, &'a str), Option<Origin>>,
    key: (&'a str, &'a str),
    origin: Option<Origin>,
) {
    map.entry(key).and_modify(|o| *o = None).or_insert(origin);
}
