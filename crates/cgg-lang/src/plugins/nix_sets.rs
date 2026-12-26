//! What a Nix file's names and attribute sets hold ([`NixFacts`]), each
//! name looked up in the scopes around it: a lambda's parameters, `let` and
//! `rec { }` bindings, then the sets of the enclosing `with`s.
//! `cgg_resolve::nix_sets` follows a call's callee through them.

use std::collections::HashMap;

use cgg_core::nix::{NixExpr, NixFacts, NixSite};
use tree_sitter::Node;

const UNKNOWN: u32 = 0;
const OTHER: u32 = 1;

/// The operator a pipe is parsed as ([`pipe_rewrite`]).
const PIPE_AS: &[u8; 2] = b"->";

/// The grammar has no pipe operators (`x |> f`, `f <| x`): each is parsed as
/// `->`, of the same length and, like them, the loosest operator.
pub(super) fn pipe_rewrite(source: &[u8]) -> Option<Vec<u8>> {
    let is_pipe = |w: &[u8]| w == b"|>" || w == b"<|";
    if !source.windows(2).any(is_pipe) {
        return None;
    }
    let mut out = source.to_vec();
    let mut i = 0;
    while i + 1 < source.len() {
        // Not the end of `a ||> b`, which is no operator.
        if is_pipe(&source[i..i + 2]) && (i == 0 || source[i - 1] != b'|') {
            out[i..i + 2].copy_from_slice(PIPE_AS);
            i += 1;
        }
        i += 1;
    }
    Some(out)
}

/// The operands of a pipe that are functions, in a tree parsed from
/// [`pipe_rewrite`]'s text: `->` groups to the right, so `x |> f |> g` is
/// `x -> (f -> g)`.
pub(super) fn pipe_function<'t>(node: Node<'t>, source: &[u8]) -> Option<Node<'t>> {
    let operator = |n: Node| {
        n.child_by_field_name("operator")
            .and_then(|o| source.get(o.byte_range()))
            .unwrap_or_default()
    };
    match operator(node) {
        b"<|" => node.child_by_field_name("left"),
        b"|>" => {
            let right = node.child_by_field_name("right")?;
            // `f` of `f |> g`.
            if right.kind() == "binary_expression" && operator(right) == b"|>" {
                return right.child_by_field_name("left");
            }
            Some(right)
        }
        _ => None,
    }
}

/// The name an attribute is written with: an identifier, or a string that is
/// one name. A quoted name with a dot or a computed one keeps its quotes.
pub(super) fn attr_name<'s>(attr: Node, source: &'s [u8]) -> &'s str {
    let text = attr.utf8_text(source).unwrap_or("");
    if attr.kind() != "string_expression" {
        return text;
    }
    let inner = text.trim_matches('"');
    let plain = !inner.is_empty()
        && inner
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '\'' | '+' | '@'));
    if plain { inner } else { text }
}

/// Whether an attribute's name is known without running the code.
pub(super) fn is_static(attr: Node) -> bool {
    let mut c = attr.walk();
    attr.kind() != "interpolation"
        && attr
            .named_children(&mut c)
            .all(|n| n.kind() != "interpolation")
}

/// The attributes of an `attrpath` or of `inherited_attrs`.
pub(super) fn attrs(path: Node) -> Vec<Node> {
    let mut c = path.walk();
    path.children_by_field_name("attr", &mut c).collect()
}

/// The function an expression is, through what only wraps it: parentheses,
/// `let … in`, `with …;`, `assert …;`, a branch of an `if`, the default of
/// `a.b or (x: …)`.
pub(super) fn function_of(mut e: Node) -> Option<Node> {
    loop {
        e = match e.kind() {
            "function_expression" => return Some(e),
            "parenthesized_expression" => e.child_by_field_name("expression")?,
            "let_expression" | "with_expression" | "assert_expression" => {
                e.child_by_field_name("body")?
            }
            "select_expression" => e.child_by_field_name("default")?,
            "if_expression" => {
                let then = e.child_by_field_name("consequence").and_then(function_of);
                if then.is_some() {
                    return then;
                }
                e.child_by_field_name("alternative")?
            }
            _ => return None,
        }
    }
}

/// The function a call applies: through curried arguments and parentheses.
/// `None` for `((f a)) b`, whose inner application is a call of its own.
pub(super) fn callee(mut e: Node) -> Option<Node> {
    let mut peeled = false;
    loop {
        e = match e.kind() {
            "apply_expression" if peeled => return None,
            "apply_expression" => e.child_by_field_name("function")?,
            "parenthesized_expression" => {
                peeled = true;
                e.child_by_field_name("expression")?
            }
            _ => return Some(e),
        }
    }
}

/// The path argument of a call that loads the file it names, by the name of
/// the function: nixpkgs' `callPackage ./p.nix { }` and its kin.
pub(super) fn loaded_argument<'t>(call: Node<'t>, function: &str) -> Option<Node<'t>> {
    let position = match function {
        "import" | "callPackage" | "callPackages" => 0,
        "callPackageWith" | "callPackagesWith" => 1,
        _ => return None,
    };
    let mut args = Vec::new();
    let mut e = call;
    while e.kind() == "apply_expression" {
        args.push(e.child_by_field_name("argument")?);
        e = e.child_by_field_name("function")?;
    }
    args.iter().rev().nth(position).copied()
}

/// The attributes whose list names modules, each a file by its path.
pub(super) fn lists_modules(attrpath: Node, source: &[u8]) -> bool {
    attrs(attrpath)
        .last()
        .is_some_and(|a| matches!(attr_name(*a, source), "imports" | "modules"))
}

/// The elements of a list, through `++` and parentheses.
pub(super) fn elements<'t>(e: Node<'t>, out: &mut Vec<Node<'t>>) {
    match e.kind() {
        "list_expression" => {
            let mut c = e.walk();
            out.extend(e.children_by_field_name("element", &mut c));
        }
        "parenthesized_expression" => {
            if let Some(e) = e.child_by_field_name("expression") {
                elements(e, out);
            }
        }
        "binary_expression" => {
            for side in ["left", "right"] {
                if let Some(e) = e.child_by_field_name(side) {
                    elements(e, out);
                }
            }
        }
        _ => {}
    }
}

/// The names in scope everywhere, which a `with` does not hide.
const GLOBALS: &[&str] = &[
    "abort",
    "baseNameOf",
    "break",
    "builtins",
    "derivation",
    "derivationStrict",
    "dirOf",
    "false",
    "fetchGit",
    "fetchMercurial",
    "fetchTarball",
    "fetchTree",
    "fromTOML",
    "import",
    "isNull",
    "map",
    "null",
    "placeholder",
    "removeAttrs",
    "scopedImport",
    "throw",
    "toString",
    "true",
];

/// `{ … }`, `rec { … }` (and the old `let { … }`), `let … in`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Bindings {
    Set,
    RecSet,
    Let,
}

enum Scope<'a> {
    Names(HashMap<&'a str, u32>),
    With(u32),
}

pub(super) struct Reader<'a> {
    source: &'a [u8],
    /// The site byte of the call each callee node belongs to.
    calls: &'a HashMap<usize, u32>,
    /// Whether to record [`NixFacts::reads`].
    reads: bool,
    scopes: Vec<Scope<'a>>,
    out: NixFacts,
}

/// One attribute of a set under construction: `a = e` and `a.b = e` may both
/// add to `a`.
#[derive(Default)]
struct Attr<'a> {
    values: Vec<u32>,
    nested: Attrs<'a>,
}

#[derive(Default)]
struct Attrs<'a> {
    list: Vec<(&'a str, Attr<'a>)>,
    /// The place of each name in `list`.
    places: HashMap<&'a str, usize>,
    open: bool,
}

impl<'a> Attrs<'a> {
    fn at(&mut self, name: &'a str) -> &mut Attr<'a> {
        let list = &mut self.list;
        let i = *self.places.entry(name).or_insert_with(|| {
            list.push((name, Attr::default()));
            list.len() - 1
        });
        &mut list[i].1
    }
}

impl<'a> Reader<'a> {
    /// The facts of the file. `file_def` is the start byte of its own
    /// callable, when it has one.
    pub(super) fn read(
        root: Node<'_>,
        source: &'a [u8],
        calls: &'a HashMap<usize, u32>,
        reads: bool,
        file_def: Option<u32>,
    ) -> NixFacts {
        let mut r = Reader {
            source,
            calls,
            reads,
            scopes: Vec::new(),
            out: NixFacts {
                exprs: vec![NixExpr::Unknown, NixExpr::Other],
                ..Default::default()
            },
        };
        r.out.root = match root.child_by_field_name("expression") {
            Some(e) => r.value(e, file_def),
            None => r.children(root),
        };
        r.out.calls.sort_unstable();
        r.out
    }

    fn push(&mut self, e: NixExpr) -> u32 {
        self.out.exprs.push(e);
        self.out.exprs.len() as u32 - 1
    }

    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    /// Reads what an expression contains and says nothing of its value.
    fn children(&mut self, node: Node) -> u32 {
        let mut c = node.walk();
        let children: Vec<Node> = node.named_children(&mut c).collect();
        for n in children {
            self.expr(n);
        }
        UNKNOWN
    }

    fn expr(&mut self, e: Node) -> u32 {
        self.value(e, None)
    }

    fn field(&mut self, e: Node, field: &str, def: Option<u32>) -> u32 {
        match e.child_by_field_name(field) {
            Some(n) => self.value(n, def),
            None => UNKNOWN,
        }
    }

    /// What `name` is: the binding of the innermost scope that has it, then
    /// Nix's own globals, then the enclosing `with`s.
    fn lookup(&mut self, name: &str) -> u32 {
        let mut withs = Vec::new();
        for s in self.scopes.iter().rev() {
            match s {
                Scope::Names(names) => {
                    if let Some(e) = names.get(name) {
                        return *e;
                    }
                }
                Scope::With(e) => withs.push(*e),
            }
        }
        self.push(match withs.is_empty() || GLOBALS.contains(&name) {
            true => NixExpr::Builtin,
            false => NixExpr::With(withs, name.to_string()),
        })
    }

    fn is_builtin(&self, expr: u32) -> bool {
        matches!(self.out.exprs[expr as usize], NixExpr::Builtin)
    }

    /// Notes a name used at `n`, whose value is `expr`: a callee or a value.
    fn used(&mut self, n: Node, name: &str, expr: u32) -> u32 {
        if let Some(site) = self.calls.get(&n.id()) {
            self.out.calls.push((*site, expr));
        } else if self.reads {
            self.out.reads.push(NixSite {
                site_byte: n.start_byte() as u32,
                site_line: n.start_position().row as u32 + 1,
                name: name.to_string(),
                expr,
            });
        }
        expr
    }

    fn load(&mut self, at: Node, expr: u32) {
        self.out.loads.push(NixSite {
            site_byte: at.start_byte() as u32,
            site_line: at.start_position().row as u32 + 1,
            name: String::new(),
            expr,
        });
    }

    /// The value of `e`; `def` is the definition `e` is the value of.
    fn value(&mut self, e: Node, def: Option<u32>) -> u32 {
        match e.kind() {
            "comment" | "string_fragment" | "escape_sequence" | "dollar_escape"
            | "path_fragment" | "identifier" => OTHER,
            "parenthesized_expression" => self.field(e, "expression", def),
            "variable_expression" => {
                let name = self.text(e);
                match (self.lookup(name), name) {
                    // Of a name the file does not bind.
                    (b, "null" | "true" | "false") if self.is_builtin(b) => OTHER,
                    (value, _) => self.used(e, name, value),
                }
            }
            "select_expression" => self.select(e, def),
            "function_expression" => self.lambda(e, def, false),
            "let_expression" => {
                let mut c = e.walk();
                let set = e.named_children(&mut c).find(|n| n.kind() == "binding_set");
                self.scoped(set, Bindings::Let, |r, _| r.field(e, "body", def))
            }
            "with_expression" => {
                let env = self.field(e, "environment", None);
                self.scopes.push(Scope::With(env));
                let body = self.field(e, "body", def);
                self.scopes.pop();
                body
            }
            "assert_expression" => {
                self.field(e, "condition", None);
                self.field(e, "body", def)
            }
            "if_expression" => {
                self.field(e, "condition", None);
                let then = self.field(e, "consequence", def);
                let other = self.field(e, "alternative", def);
                self.push(NixExpr::Either(then, other))
            }
            "apply_expression" => self.apply(e),
            "binary_expression" => self.binary(e),
            "attrset_expression"
            | "rec_attrset_expression"
            | "let_attrset_expression" => {
                let mut c = e.walk();
                let set = e.named_children(&mut c).find(|n| n.kind() == "binding_set");
                let kind = match e.kind() {
                    "attrset_expression" => Bindings::Set,
                    _ => Bindings::RecSet,
                };
                let set = self.scoped(set, kind, |_, set| set);
                match e.kind() {
                    "let_attrset_expression" => {
                        self.push(NixExpr::Select(set, "body".to_string()))
                    }
                    _ => set,
                }
            }
            "path_expression" => {
                let mut c = e.walk();
                match e
                    .named_children(&mut c)
                    .any(|n| n.kind() == "interpolation")
                {
                    true => self.children(e),
                    false => self.push(NixExpr::Path(self.text(e).to_string())),
                }
            }
            "string_expression"
            | "indented_string_expression"
            | "list_expression"
            | "has_attr_expression"
            | "unary_expression" => {
                self.children(e);
                OTHER
            }
            "spath_expression" => self.push(NixExpr::Path(self.text(e).to_string())),
            "integer_expression" | "float_expression" | "uri_expression" => OTHER,
            _ => self.children(e),
        }
    }

    fn select(&mut self, e: Node, def: Option<u32>) -> u32 {
        let (Some(on), Some(path)) = (
            e.child_by_field_name("expression"),
            e.child_by_field_name("attrpath"),
        ) else {
            return self.children(e);
        };
        // The set selected from is no function used as a value.
        let mut value = match on.kind() {
            "variable_expression" => self.lookup(self.text(on)),
            _ => self.expr(on),
        };
        let path = attrs(path);
        for a in &path {
            if is_static(*a) {
                let name = attr_name(*a, self.source).to_string();
                value = self.push(NixExpr::Select(value, name));
            } else {
                self.children(*a);
                value = UNKNOWN;
            }
        }
        if let Some(d) = e.child_by_field_name("default") {
            let default = self.value(d, def);
            value = self.push(NixExpr::OrElse(value, default));
        }
        let name = path.last().map_or("", |a| attr_name(*a, self.source));
        self.used(e, name, value)
    }

    fn lambda(&mut self, e: Node, def: Option<u32>, curried: bool) -> u32 {
        let id = self.push(NixExpr::Unknown);
        let mut names = HashMap::new();
        let formals = e.child_by_field_name("formals");
        if let Some(u) = e.child_by_field_name("universal") {
            let name = self.text(u).to_string();
            let param = match formals {
                Some(_) => NixExpr::Formal(id, name),
                None => NixExpr::Param(id, name),
            };
            let param = self.push(param);
            names.insert(self.text(u), param);
        }
        let mut defaults = Vec::new();
        if let Some(formals) = formals {
            let mut c = formals.walk();
            for f in formals.children_by_field_name("formal", &mut c) {
                if let Some(n) = f.child_by_field_name("name") {
                    let name = self.text(n);
                    let formal = self.push(NixExpr::Formal(id, name.to_string()));
                    names.insert(name, formal);
                }
                defaults.extend(f.child_by_field_name("default"));
            }
        }
        self.scopes.push(Scope::Names(names));
        for d in defaults {
            self.expr(d);
        }
        let body = match e.child_by_field_name("body") {
            Some(b) if b.kind() == "function_expression" => self.lambda(b, def, true),
            Some(b) => self.value(b, def),
            None => UNKNOWN,
        };
        self.scopes.pop();
        self.out.exprs[id as usize] = NixExpr::Lambda { def, body, curried };
        id
    }

    fn apply(&mut self, e: Node) -> u32 {
        let function = self.field(e, "function", None);
        let argument = self.field(e, "argument", None);
        let Some(head) = callee(e) else {
            return self.push(NixExpr::Apply(function));
        };
        let name = self.function_name(head);
        // The application that hands over the path, `import ./f.nix` of
        // `import ./f.nix { }`.
        let loads = loaded_argument(e, name)
            .is_some_and(|a| Some(a) == e.child_by_field_name("argument"));
        if !loads {
            return self.push(NixExpr::Apply(function));
        }
        self.load(e, argument);
        if name == "import" {
            return self.push(NixExpr::Import(argument));
        }
        // The package's own attributes, then those `callPackage` adds
        // (`override`). It is applied once more, to the arguments.
        let file = self.push(NixExpr::Import(argument));
        let package = self.push(NixExpr::Apply(file));
        let package = self.push(NixExpr::Update(UNKNOWN, package));
        self.push(NixExpr::Lambda {
            def: None,
            body: package,
            curried: false,
        })
    }

    /// The last name of a callee.
    fn function_name(&self, head: Node) -> &'a str {
        match head.kind() {
            "variable_expression" => self.text(head),
            "select_expression" => head
                .child_by_field_name("attrpath")
                .and_then(|p| attrs(p).last().copied())
                .map_or("", |a| attr_name(a, self.source)),
            _ => "",
        }
    }

    fn binary(&mut self, e: Node) -> u32 {
        let left = self.field(e, "left", None);
        let right = self.field(e, "right", None);
        let operator = e
            .child_by_field_name("operator")
            .map_or("", |o| self.text(o));
        match operator {
            "//" => self.push(NixExpr::Update(left, right)),
            "<|" => self.push(NixExpr::Apply(left)),
            // `x |> f |> g` is `g` applied; the right side of the outer one
            // is already that.
            "|>" => {
                let last =
                    pipe_function(e, self.source) == e.child_by_field_name("right");
                match last {
                    true => self.push(NixExpr::Apply(right)),
                    false => right,
                }
            }
            // `./. + "/a.nix"`
            "+" => UNKNOWN,
            _ => OTHER,
        }
    }

    /// Reads the bindings of a set or a `let`, and what `then` reads with
    /// them in scope, if they are.
    fn scoped(
        &mut self,
        bindings: Option<Node>,
        kind: Bindings,
        then: impl FnOnce(&mut Self, u32) -> u32,
    ) -> u32 {
        // In scope of one another.
        let recursive = kind != Bindings::Set;
        let mut c = bindings.map(|b| b.walk());
        let bindings: Vec<Node> = match (bindings, &mut c) {
            (Some(b), Some(c)) => b.children_by_field_name("binding", c).collect(),
            _ => Vec::new(),
        };
        let mut out = Attrs::default();
        // `inherit x;` takes `x` from outside the bindings.
        for b in bindings.iter().filter(|b| b.kind() == "inherit") {
            for a in b.child_by_field_name("attrs").map_or(vec![], attrs) {
                let name = attr_name(a, self.source);
                let value = self.lookup(name);
                self.used(a, name, value);
                out.at(name).values.push(value);
            }
        }
        // What each name holds, filled in below.
        let mut slots: HashMap<&'a str, u32> = HashMap::new();
        if recursive {
            for b in &bindings {
                let names = match b.kind() {
                    "binding" => b
                        .child_by_field_name("attrpath")
                        .and_then(|p| attrs(p).first().copied())
                        .into_iter()
                        .collect(),
                    _ => b.child_by_field_name("attrs").map_or(vec![], attrs),
                };
                for a in names.into_iter().filter(|a| is_static(*a)) {
                    let name = attr_name(a, self.source);
                    if !slots.contains_key(name) {
                        let slot = self.push(NixExpr::Unknown);
                        slots.insert(name, slot);
                    }
                }
            }
            self.scopes.push(Scope::Names(slots.clone()));
        }
        for b in &bindings {
            match b.kind() {
                "inherit_from" => {
                    let from = self.field(*b, "expression", None);
                    for a in b.child_by_field_name("attrs").map_or(vec![], attrs) {
                        let name = attr_name(a, self.source);
                        let value = self.push(NixExpr::Select(from, name.to_string()));
                        self.used(a, name, value);
                        out.at(name).values.push(value);
                    }
                }
                "binding" => self.binding(*b, &mut out),
                _ => {}
            }
        }
        for (name, attr) in &mut out.list {
            let value = self.attr(attr);
            attr.values = vec![value];
            if let Some(slot) = slots.get(name) {
                self.out.exprs[*slot as usize] = NixExpr::Alias(value);
            }
        }
        // The names of a `let … in` are no set's.
        let set = match kind {
            Bindings::Let => UNKNOWN,
            _ => {
                let set = out.list.iter().map(|(n, a)| (*n, a.values[0])).collect();
                self.set(set, out.open)
            }
        };
        let value = then(self, set);
        if recursive {
            self.scopes.pop();
        }
        value
    }

    fn set(&mut self, mut attrs: Vec<(&'a str, u32)>, open: bool) -> u32 {
        attrs.sort_unstable();
        let attrs = attrs.into_iter().map(|(n, e)| (n.to_string(), e)).collect();
        self.push(NixExpr::Set { attrs, open })
    }

    fn binding(&mut self, b: Node, out: &mut Attrs<'a>) {
        let (Some(path), Some(e)) = (
            b.child_by_field_name("attrpath"),
            b.child_by_field_name("expression"),
        ) else {
            self.children(b);
            return;
        };
        let def = function_of(e).map(|_| b.start_byte() as u32);
        let value = self.value(e, def);
        if lists_modules(path, self.source) {
            let mut modules = Vec::new();
            elements(e, &mut modules);
            for m in modules {
                if m.kind() == "path_expression" {
                    let file = self.push(NixExpr::Path(self.text(m).to_string()));
                    self.load(m, file);
                }
            }
        }
        let path = attrs(path);
        let Some((last, parents)) = path.split_last() else {
            return;
        };
        let mut set = out;
        for p in parents {
            if !is_static(*p) {
                self.children(*p);
                set.open = true;
                return;
            }
            set = &mut set.at(attr_name(*p, self.source)).nested;
        }
        if is_static(*last) {
            set.at(attr_name(*last, self.source)).values.push(value);
        } else {
            self.children(*last);
            set.open = true;
        }
    }

    /// The value of an attribute: what it is given, with the attributes
    /// written under its name added.
    fn attr(&mut self, a: &mut Attr<'a>) -> u32 {
        let mut value = a.values.first().copied();
        for v in a.values.iter().skip(1) {
            value = value.map(|a| self.push(NixExpr::Update(a, *v)));
        }
        if a.nested.list.is_empty() && !a.nested.open {
            return value.unwrap_or(UNKNOWN);
        }
        let mut list = Vec::new();
        for (name, attr) in &mut a.nested.list {
            list.push((*name, self.attr(attr)));
        }
        let nested = self.set(list, a.nested.open);
        match value {
            Some(v) => self.push(NixExpr::Update(v, nested)),
            None => nested,
        }
    }
}
