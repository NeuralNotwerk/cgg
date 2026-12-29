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

use cgg_core::{FileFacts, OutsideReceiver, RustDeclared, RustMade};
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
    /// What a declaration of another file says.
    Declared(RustDeclared),
    /// A type of the tree, by its bare name. Only [`Pass::value`] yields it.
    Own(&'t str),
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
    /// The names a `use` brings from the crate itself, with their path.
    own_uses: HashMap<String, String>,
    /// The type parameters in scope.
    generics: Vec<&'a str>,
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
    made: Vec<RustMade>,
    types: Vec<String>,
}

pub(super) fn record(root: Node, source: &[u8], facts: &mut FileFacts) {
    let mut imported: HashMap<String, String> = HashMap::new();
    let mut unclear: HashSet<String> = HashSet::new();
    let mut own_uses: HashMap<String, String> = HashMap::new();
    // `mod other;`: `other::T` is the crate's own.
    let text = |n: Node| std::str::from_utf8(&source[n.byte_range()]).unwrap_or("");
    for m in named(root).iter().filter(|c| c.kind() == "mod_item") {
        let name = m.child_by_field_name("name").map_or("", text);
        own_uses.insert(name.to_string(), format!("self::{name}"));
    }
    let modules: HashSet<String> = own_uses.keys().cloned().collect();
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
            && !path.split("::").next().is_some_and(|head| {
                matches!(head, "crate" | "self" | "super") || modules.contains(head)
            });
        // One name, two `use`s: only one of them is in scope at a site.
        if !outside {
            own_uses.insert(name.to_string(), path.to_string());
        }
        if !outside || imported.get(name).is_some_and(|p| p != path) {
            unclear.insert(name.to_string());
        }
        imported.insert(name.to_string(), path.to_string());
    }
    imported.retain(|name, _| !unclear.contains(name));
    let mut pass = Pass {
        source,
        g: grammar(root),
        origins: vec![Made::Builtin],
        imported,
        own_uses,
        generics: Vec::new(),
        fields: HashMap::new(),
        returns: HashMap::new(),
        env: Vec::new(),
        floor: 0,
        owner: "",
        out: Vec::new(),
        made: Vec::new(),
        types: Vec::new(),
    };
    pass.declarations(root, "");
    pass.walk(root);
    facts.rust_outside_receivers = pass.out;
    facts.rust_made = pass.made;
    facts.rust_types = pass.types;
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
            if let "struct_item" | "enum_item" | "union_item" | "type_item" = c.kind() {
                self.types.push(self.field_text(c, "name").to_string());
            }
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
                    let name = self.field_text(c, "name");
                    let of = if owner.is_empty() {
                        RustDeclared::Function(name.to_string())
                    } else {
                        RustDeclared::Method(owner.to_string(), name.to_string())
                    };
                    self.note_made(of, c, ret);
                    declare(&mut self.returns, (owner, name), ret);
                }
                "struct_item" => {
                    let name = self.field_text(c, "name");
                    for f in c.child_by_field_name("body").map_or(vec![], named) {
                        if f.kind() == "field_declaration" {
                            let ty = f.child_by_field_name("type");
                            let ty = ty.and_then(|t| self.of_type(t));
                            let field = self.field_text(f, "name");
                            let of = RustDeclared::Field(name.into(), field.into());
                            self.note_made(of, f, ty);
                            declare(&mut self.fields, (name, field), ty);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn note_made(&mut self, of: RustDeclared, at: Node, ty: Option<Origin>) {
        let types = ty.map(|o| self.parts_of(o).types);
        self.made.push(RustMade {
            of,
            start_byte: at.start_byte() as u32,
            types,
        });
    }

    /// The type of the tree a written type names, behind references.
    fn own_type(&self, t: Node) -> Option<&'a str> {
        match t.kind() {
            "reference_type" => self.own_type(t.child_by_field_name("type")?),
            "generic_type" => self.own_type(t.child_by_field_name("type")?),
            "type_identifier" => {
                let name = self.text(t);
                let own = !self.imported.contains_key(name)
                    && !self.generics.contains(&name)
                    && !PRELUDE_TYPES.contains(&name);
                if name == "Self" {
                    return Some(self.owner).filter(|o| !o.is_empty());
                }
                own.then_some(name)
            }
            "scoped_type_identifier" => {
                let text = self.text(t);
                let head = text.split("::").next()?;
                let own = !self.imported.contains_key(head) && !text.contains('<');
                own.then(|| text.rsplit("::").next()).flatten()
            }
            _ => None,
        }
    }

    /// What a parameter or variable of a written type holds.
    fn of_declared(&mut self, t: Node) -> Option<Origin> {
        self.of_type(t).or_else(|| {
            let own = self.own_type(t)?;
            Some(self.origin(Made::Own(own)))
        })
    }

    fn own(&self, o: Origin) -> Option<&'a str> {
        match self.origins[o as usize] {
            Made::Own(name) => Some(name),
            _ => None,
        }
    }

    /// The type parameters `n` adds, until the caller truncates them.
    fn open_generics(&mut self, n: Node) {
        let Some(params) = n.child_by_field_name("type_parameters") else {
            return;
        };
        for p in named(params) {
            let name = p.child_by_field_name("name").unwrap_or(p);
            let text = self.text(name);
            self.generics
                .push(text.split([':', ' ']).next().unwrap_or(text));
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
                    || self.own_uses.contains_key(head)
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
            "mut_pattern" | "ref_pattern" | "reference_pattern" => {
                for c in named(pattern) {
                    self.bind(c, origin);
                }
            }
            // `n @ Some(_)`, `Some(x)`, `(a, b)`, `P { x, y: z }`.
            _ => {
                let origin = origin.filter(|o| self.own(*o).is_none());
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
                let ty = ty.and_then(|t| self.of_declared(t));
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
        self.value(n).filter(|o| self.own(*o).is_none())
    }

    /// [`Self::walk`], a value of a type of the tree included.
    fn value(&mut self, n: Node) -> Option<Origin> {
        match self.kind(n) {
            K::Skip => None,
            K::Literal => Some(BUILTIN),
            K::Name => self.lookup(self.text(n)),
            K::First if n.kind() == "parenthesized_expression" => {
                self.value(n.named_child(0)?)
            }
            K::First => self.walk_all(n),
            K::Reference => self.value(n.child_by_field_id(self.g.value)?),
            K::Unary if self.text(n).starts_with('*') => self.value(n.named_child(0)?),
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
                let field = self.text(n.child_by_field_id(self.g.field)?);
                if base.kind() == "self" {
                    return self.field_of(self.owner, field);
                }
                let held = self.value(base)?;
                match self.own(held) {
                    Some(own) => self.field_of(own, field),
                    None => Some(held),
                }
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
                let value = n
                    .child_by_field_id(self.g.value)
                    .and_then(|v| self.value(v));
                self.walk_field(n, self.g.alternative);
                let made = match n.child_by_field_id(self.g.ty) {
                    Some(t) => self.of_declared(t),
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
                let name = self.field_text(n, "macro");
                if name == "vec" {
                    return self.of_vec(n);
                }
                PLAIN_MACROS.contains(&name).then_some(BUILTIN)
            }
            K::Impl => {
                let owner = self.owner_of(n);
                let outer = std::mem::replace(&mut self.owner, owner);
                let generics = self.generics.len();
                self.open_generics(n);
                self.walk_field(n, self.g.body);
                self.generics.truncate(generics);
                self.owner = outer;
                None
            }
            // A function sees none of the names around it.
            K::Function => {
                let (mark, floor) = (self.env.len(), self.floor);
                self.floor = mark;
                let generics = self.generics.len();
                self.open_generics(n);
                self.bind_params(n, None);
                self.walk_field(n, self.g.body);
                self.generics.truncate(generics);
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

    /// What the field `field` of the tree's type `owner` holds, as this file
    /// or the one declaring it says.
    fn field_of(&mut self, owner: &str, field: &str) -> Option<Origin> {
        match self.fields.get(&(owner, field)) {
            Some(known) => *known,
            None => self.declared(owner, RustDeclared::Field(owner.into(), field.into())),
        }
    }

    fn result_of(&mut self, owner: &str, method: &str) -> Option<Origin> {
        match self.returns.get(&(owner, method)) {
            Some(known) => *known,
            None => {
                self.declared(owner, RustDeclared::Method(owner.into(), method.into()))
            }
        }
    }

    fn declared(&mut self, owner: &str, of: RustDeclared) -> Option<Origin> {
        let known = !owner.is_empty() && !self.generics.contains(&owner);
        known.then(|| self.origin(Made::Declared(of)))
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
            return self.result_of(self.owner, method).filter(|_| !stated);
        }
        let held = self.value(recv);
        if let Some(own) = held.and_then(|o| self.own(o)) {
            self.walk_args(&args);
            return self.result_of(own, method).filter(|_| !stated);
        }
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

    /// What a function of the tree is declared to return.
    fn of_function(&mut self, callee: Node) -> Option<Origin> {
        let text = self.text(callee);
        match text.rsplit_once("::") {
            None if self.scope_of(text).is_some() => None,
            None => match self.returns.get(&("", text)) {
                Some(known) => *known,
                None => {
                    let path = self.own_uses.get(text).or(self.imported.get(text))?;
                    let of = RustDeclared::Function(path.clone());
                    Some(self.origin(Made::Declared(of)))
                }
            },
            Some(("Self", name)) => self.result_of(self.owner, name),
            Some((path, _)) if path.contains(['<', ' ']) => None,
            Some((path, name)) => {
                let (head, rest) = path.split_once("::").unwrap_or((path, ""));
                let last = path.rsplit("::").next().unwrap_or(path);
                if last.starts_with(char::is_uppercase) {
                    let outside = self.imported.contains_key(head);
                    return (!outside).then(|| self.result_of(last, name)).flatten();
                }
                let uses = self.own_uses.get(head).or(self.imported.get(head));
                let mut full = uses.map_or(head, String::as_str).to_string();
                for part in [rest, name].into_iter().filter(|p| !p.is_empty()) {
                    full.push_str("::");
                    full.push_str(part);
                }
                Some(self.origin(Made::Declared(RustDeclared::Function(full))))
            }
        }
    }

    /// `vec![a, b]` of plain names: they are of one type.
    fn of_vec(&self, call: Node) -> Option<Origin> {
        let tokens = named(call).into_iter().find(|t| t.kind() == "token_tree")?;
        let inner = self.text(tokens);
        let mut names = inner
            .get(1..inner.len().checked_sub(1)?)?
            .split(',')
            .map(|n| n.trim().trim_start_matches('&'))
            .filter(|n| !n.is_empty());
        let of = |name: &str| {
            let plain = name.chars().all(|c| c.is_alphanumeric() || c == '_');
            let made = self.lookup(name).filter(|_| plain)?;
            self.own(made).is_none().then_some(made)
        };
        let first = of(names.next()?)?;
        names.all(|n| of(n).is_some()).then_some(first)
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
            let known = self.lookup(recv).filter(|o| self.own(*o).is_none());
            let Some(o) = known else { continue };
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
        let made = self.parts_of(origin);
        self.out.push(OutsideReceiver {
            site_byte: at as u32,
            method: method.to_string(),
            ..made
        });
    }

    /// What `origin` is made of in the end.
    fn parts_of(&self, origin: Origin) -> OutsideReceiver {
        let mut made = OutsideReceiver::default();
        let mut seen: HashSet<Origin> = HashSet::new();
        let mut open = vec![origin];
        while let Some(o) = open.pop() {
            if !seen.insert(o) {
                continue;
            }
            match &self.origins[o as usize] {
                Made::Builtin | Made::Own(_) => {}
                Made::Type(path) => made.types.push(path.clone()),
                Made::Declared(of) => made.from.push(of.clone()),
                Made::Through(from, m) => {
                    made.via.push((*m).to_string());
                    open.push(*from);
                }
                Made::Both(a, b) => open.extend([*a, *b]),
            }
        }
        for v in [&mut made.types, &mut made.via] {
            v.sort_unstable();
            v.dedup();
        }
        made.from.sort_unstable();
        made.from.dedup();
        made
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
