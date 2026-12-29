//! Python: what a file declares and the values it calls methods on, in
//! [`PyValues`].
//!
//! `xs[0].run()`, `for x in repo.all(): x.run()` and `with store() as s:
//! s.run()` are typed by the declarations they are read through. This walk
//! visits each node once, noting what every scope binds and where; then the
//! receiver of each call is recorded by the values it is read off, with
//! locals already replaced by what they hold there.
//! `cgg_resolve::py_values` follows them to the declarations.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::py_types::{
    PY_NONE, PyBound, PyClass, PyField, PyFunction, PyHeld, PySite, PyType, PyValue,
    PyValues,
};
use tree_sitter::{Node, Tree};

/// Arguments recorded of one call, and elements read of one literal.
const MAX_ARGS: usize = 8;
/// Nesting read of one annotation.
const TYPE_DEPTH: u32 = 8;
/// Values followed from one receiver.
const MAX_DEPTH: u32 = 64;
/// Bytes of an attribute an `isinstance` is looked up for.
const MAX_NARROWED: usize = 200;
/// Bindings of one name that are read together.
const MAX_BINDINGS: usize = 16;
/// The last branches before a read that are looked at.
const MAX_JOINS: usize = 64;
/// Values one receiver leads to that are read again, having come upon
/// themselves on the way.
const MAX_AGAIN: usize = 200;
/// Checks of one name looked at from one read of it.
const MAX_CHECKS: usize = 16;

pub fn collect(tree: &Tree, src: &[u8]) -> PyValues {
    let mut w = Walker {
        src,
        out: PyValues::default(),
        scopes: Vec::new(),
        blocks: Vec::new(),
        joins: HashMap::new(),
        skips: HashMap::new(),
        tries: 0,
        calls: Vec::new(),
        fields: Vec::new(),
        comprehensions: HashMap::new(),
        assigned: BTreeSet::new(),
        patched: Vec::new(),
        checks: HashMap::new(),
        checked: HashSet::new(),
        writes: HashMap::new(),
        set: HashMap::new(),
        given: HashMap::new(),
        lambdas: HashMap::new(),
        returns: Vec::new(),
    };
    let root = tree.root_node();
    let block = w.block(PY_NONE, root, false);
    let scope = w.scope(PY_NONE, ScopeKind::Module, block);
    w.children(root, scope, block);
    w.finish()
}

#[derive(Clone, Copy, PartialEq)]
enum ScopeKind {
    Module,
    /// The body of this class; `None`: one no name of the module leads to.
    Class(u32),
    Function,
    /// A comprehension: it runs where it is written.
    Inline,
}

/// Statements that run together.
struct Block<'t> {
    parent: u32,
    start: u32,
    end: u32,
    repeats: bool,
    /// The last statement goes on elsewhere: nothing after it is reached.
    leaves: bool,
    /// It leaves the function.
    returns: bool,
    /// It goes on after the loop it is in, or at its start.
    skips: bool,
    /// Runs whichever way the function is left.
    finally: bool,
    /// Of the blocks with one parent and this number at most one runs; `0`:
    /// any may.
    choice: u32,
    /// What it binds, by the scope, whichever way it runs.
    binds: Vec<(u32, &'t str)>,
}

/// An `if` or a `try`, and the block it is in.
struct Join {
    start: u32,
    end: u32,
    block: u32,
}

/// A body that gives a name a value where `tells` is not so. What skips it
/// is of the class.
struct Skip<'t> {
    start: u32,
    end: u32,
    block: u32,
    class: Node<'t>,
    scope: u32,
}

struct Scope<'t> {
    parent: u32,
    kind: ScopeKind,
    block: u32,
    bound: HashMap<&'t str, Vec<Binding<'t>>>,
    /// What an `isinstance` or a `match` may have told more of, and where.
    narrowed: HashMap<&'t str, Vec<u32>>,
    /// Names of a `global` statement.
    global: HashSet<&'t str>,
    /// Those of a `nonlocal` one, and the scope that binds them.
    outer: HashMap<&'t str, u32>,
    /// The type parameters of a class: `class Box[T]`.
    params: Vec<&'t str>,
    /// What a classmethod of no declared result returns, and where.
    returns: Option<Vec<(Node<'t>, At)>>,
}

#[derive(Clone)]
struct Binding<'t> {
    /// From here on, in `block`.
    at: u32,
    block: u32,
    /// Where its expression is read.
    scope: u32,
    to: To<'t>,
}

#[derive(Clone)]
enum To<'t> {
    /// Nothing that is read.
    Unknown,
    This(u32),
    Cls(u32),
    Written(PyType),
    /// `*args: T`, `**kwargs: T`
    Args(PyType),
    Kwargs(PyType),
    Class(u32),
    Function(u32),
    Import(String, String),
    /// An expression, how its value gets here, and the part of it.
    From(Node<'t>, How, Vec<u32>),
    /// `x += y`, by the `x` before it.
    Augmented(Node<'t>),
    /// `case A() as x`, by the pattern.
    Matched(Node<'t>),
}

#[derive(Clone, Copy, PartialEq)]
enum How {
    Assigned,
    Element,
    AsyncElement,
    Entered,
    AsyncEntered,
}

/// Where an expression stands.
#[derive(Clone, Copy)]
struct At {
    scope: u32,
    block: u32,
}

struct Call<'t> {
    node: Node<'t>,
    at: At,
}

struct FieldOf<'t> {
    class: u32,
    name: &'t str,
    in_body: bool,
    at: At,
    to: To<'t>,
}

/// `on.name = …`, where `on` begins with a name an import binds.
struct Patch<'t> {
    name: &'t str,
    on: Node<'t>,
    value: Option<Node<'t>>,
    at: At,
}

struct Walker<'t> {
    src: &'t [u8],
    out: PyValues,
    scopes: Vec<Scope<'t>>,
    blocks: Vec<Block<'t>>,
    /// The statements that give a name a value whichever way they go, by its
    /// scope.
    joins: HashMap<(u32, &'t str), Vec<Join>>,
    skips: HashMap<(u32, &'t str), Vec<Skip<'t>>>,
    /// How many `try` bodies of the function are around.
    tries: u32,
    calls: Vec<Call<'t>>,
    fields: Vec<FieldOf<'t>>,
    /// The scope of each comprehension, by its node.
    comprehensions: HashMap<usize, u32>,
    assigned: BTreeSet<&'t str>,
    patched: Vec<Patch<'t>>,
    /// By the scope that holds statements, and the name.
    checks: HashMap<(u32, &'t str), Vec<Check<'t>>>,
    /// Where a name was read as what a check tells.
    checked: HashSet<u32>,
    /// Where checked names of a declared type are given values.
    writes: HashMap<(u32, &'t str), Vec<u32>>,
    /// Where attributes are given values, by the scope that holds the
    /// statements and what is written there (`self.x`).
    set: HashMap<(u32, &'t str), Vec<u32>>,
    /// What it is given there.
    given: HashMap<(u32, &'t str), Vec<Binding<'t>>>,
    /// What gives a lambda its parameters: `map(lambda x: …, xs)`.
    lambdas: HashMap<usize, Vec<Node<'t>>>,
    /// What classmethods of no declared result return.
    returns: Vec<(u32, Vec<(Node<'t>, At)>)>,
}

/// What a test tells of a value where it is true.
#[derive(Clone, Copy)]
enum Tells<'t> {
    /// `isinstance(x, class)`
    Is(Node<'t>),
    /// `issubclass(x, class)`
    Below(Node<'t>),
    /// `is_a(x)`, by the function.
    Asked(Node<'t>),
    /// `case A():`, by the pattern.
    Fits(Node<'t>),
}

/// A test of a name or an attribute, and where what it tells holds.
#[derive(Clone, Copy)]
struct Check<'t> {
    at: u32,
    tells: Tells<'t>,
    /// It is of that class there, or it is not.
    is: bool,
    scope: u32,
    start: u32,
    end: u32,
}

impl<'t> Walker<'t> {
    fn text(&self, n: Node) -> &'t str {
        std::str::from_utf8(&self.src[n.start_byte()..n.end_byte()]).unwrap_or("")
    }

    fn block(&mut self, parent: u32, of: Node, repeats: bool) -> u32 {
        self.blocks.push(Block {
            parent,
            start: of.start_byte() as u32,
            end: of.end_byte() as u32,
            repeats,
            leaves: false,
            returns: false,
            skips: false,
            finally: of.kind() == "finally_clause",
            choice: 0,
            binds: Vec::new(),
        });
        self.blocks.len() as u32 - 1
    }

    fn scope(&mut self, parent: u32, kind: ScopeKind, block: u32) -> u32 {
        self.scopes.push(Scope {
            parent,
            kind,
            block,
            bound: HashMap::new(),
            narrowed: HashMap::new(),
            global: HashSet::new(),
            outer: HashMap::new(),
            params: Vec::new(),
            returns: None,
        });
        self.scopes.len() as u32 - 1
    }

    fn children(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            // A name or a number binds and calls nothing.
            if child.child_count() > 0 {
                self.visit(child, scope, block);
            }
        }
    }

    /// The statements of `n`, which may not run, or not once.
    fn branch(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let inner = self.block(block, n, false);
        self.children(n, scope, inner);
    }

    /// The scope that holds what `scope` binds with a statement or `:=`.
    fn holder(&self, mut scope: u32) -> u32 {
        while self.scopes[scope as usize].kind == ScopeKind::Inline {
            scope = self.scopes[scope as usize].parent;
        }
        scope
    }

    fn bind(&mut self, name: &'t str, scope: u32, binding: Binding<'t>) {
        let s = &mut self.scopes[scope as usize];
        let binds = &mut self.blocks[binding.block as usize].binds;
        if s.global.contains(name) {
            binds.push((0, name));
            self.scopes[0].bound.entry(name).or_default().push(binding);
            return;
        }
        binds.push((scope, name));
        s.bound.entry(name).or_default().push(binding.clone());
        if let Some(outer) = s.outer.get(name).copied() {
            let s = &mut self.scopes[outer as usize];
            s.bound.entry(name).or_default().push(binding);
        }
    }

    /// The parts of an `if` or a `try`: at most one of an `if`'s runs.
    fn parts(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let is_if = n.kind() == "if_statement";
        let choice = n.start_byte() as u32 + 1;
        let mut parts: Vec<(u32, bool)> = Vec::new();
        let mut every = !is_if;
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            if child.child_count() == 0 {
                continue;
            }
            let at = self.blocks.len() as u32;
            let body = match child.kind() {
                "block" => Some(child),
                "elif_clause" => child.child_by_field_name("consequence"),
                "else_clause" => child.child_by_field_name("body"),
                "except_clause" | "except_group_clause" => {
                    let mut c = child.walk();
                    child.named_children(&mut c).find(|c| c.kind() == "block")
                }
                _ => None,
            };
            let tried = !is_if && child.kind() == "block";
            self.tries += u32::from(tried);
            match child.kind() {
                "elif_clause" | "else_clause" => {
                    self.check(child, scope);
                    let inner = self.block(block, child, false);
                    let mut c = child.walk();
                    for part in child.named_children(&mut c) {
                        match part.kind() {
                            "block" => self.children(part, scope, inner),
                            _ => self.visit(part, scope, inner),
                        }
                    }
                }
                _ => self.visit(child, scope, block),
            }
            self.tries -= u32::from(tried);
            let Some(body) = body else { continue };
            let last = last_statement(body);
            let of = &mut self.blocks[at as usize];
            of.leaves = last.is_some_and(leaves_with);
            of.skips = last.is_some_and(|n| {
                matches!(n.kind(), "continue_statement" | "break_statement")
            });
            of.returns = match last.map(|n| n.kind()) {
                Some("return_statement") => true,
                Some("raise_statement") => self.tries == 0 && !tried,
                _ => false,
            };
            if is_if || child.kind().starts_with("except") {
                of.choice = choice;
            }
            match child.kind() {
                // What follows a `try` body that ran to its end.
                "else_clause" if !is_if => {
                    let more = std::mem::take(&mut self.blocks[at as usize].binds);
                    let leaves = self.blocks[at as usize].leaves;
                    if let Some((body, left)) = parts.first_mut() {
                        self.blocks[*body as usize].binds.extend(more);
                        *left |= leaves;
                    }
                }
                kind => {
                    every |= kind == "else_clause";
                    let leaves = self.blocks[at as usize].leaves;
                    parts.push((at, leaves));
                }
            }
        }
        if !every {
            return;
        }
        let mut staying = parts.iter().filter(|(_, leaves)| !leaves).map(|(b, _)| *b);
        let Some(first) = staying.next() else { return };
        let mut all: BTreeSet<(u32, &'t str)> =
            self.blocks[first as usize].binds.iter().copied().collect();
        for b in staying {
            if all.is_empty() {
                return;
            }
            let of: HashSet<_> = self.blocks[b as usize].binds.iter().copied().collect();
            all.retain(|n| of.contains(n));
        }
        let (start, end) = (n.start_byte() as u32, n.end_byte() as u32);
        for key in all {
            let joins = self.joins.entry(key).or_default();
            joins.push(Join { start, end, block });
            self.blocks[block as usize].binds.push(key);
        }
    }

    /// Notes the names the body of an `if` binds unless they are of a class.
    fn skip(&mut self, n: Node<'t>, scope: u32, block: u32, body: u32) {
        let Some(test) = n.child_by_field_name("condition") else {
            return;
        };
        let mut found = Vec::new();
        self.tells(test, false, &mut found);
        for (of, tells, is) in found {
            let (Tells::Is(class), true, "identifier") = (tells, is, of.kind()) else {
                continue;
            };
            let name = self.text(of);
            let root = self.binder(name, At { scope, block });
            if self.blocks[body as usize].binds.contains(&(root, name)) {
                self.skips.entry((root, name)).or_default().push(Skip {
                    start: n.start_byte() as u32,
                    end: n.end_byte() as u32,
                    block,
                    class,
                    scope,
                });
            }
        }
    }

    /// The checks that hold where `n` is true (`is`), or where it is not.
    fn tells(&self, n: Node<'t>, is: bool, out: &mut Vec<(Node<'t>, Tells<'t>, bool)>) {
        match n.kind() {
            "parenthesized_expression" => {
                if let Some(e) = n.named_child(0) {
                    self.tells(e, is, out);
                }
            }
            "not_operator" => {
                if let Some(e) = n.child_by_field_name("argument") {
                    self.tells(e, !is, out);
                }
            }
            "boolean_operator" => {
                let and = n
                    .child_by_field_name("operator")
                    .is_some_and(|o| o.kind() == "and");
                if and == is {
                    for side in ["left", "right"] {
                        if let Some(e) = n.child_by_field_name(side) {
                            self.tells(e, is, out);
                        }
                    }
                }
            }
            "call" => {
                let function = n.child_by_field_name("function");
                let given = n.child_by_field_name("arguments");
                let (Some(f), Some(given)) = (function, given) else {
                    return;
                };
                let Some(of) = given.named_child(0).filter(|of| self.is_path(*of)) else {
                    return;
                };
                let tells = match (self.text(f), given.named_child(1)) {
                    ("isinstance", Some(class)) => Tells::Is(class),
                    ("issubclass", Some(class)) => Tells::Below(class),
                    (name, None) if tells_a_class(name) && self.is_path(f) => {
                        Tells::Asked(f)
                    }
                    _ => return,
                };
                if given.named_child(2).is_none() {
                    out.push((of, tells, is));
                }
            }
            _ => {}
        }
    }

    /// What `test` tells where it is true (`is`) or not holds from `start`
    /// to `end`.
    fn holds(&mut self, test: Node<'t>, is: bool, scope: u32, start: usize, end: usize) {
        let mut found = Vec::new();
        self.tells(test, is, &mut found);
        for (of, tells, is) in found {
            let at = of.start_byte();
            self.checks_of((of, at), tells, is, scope, start, end);
        }
    }

    /// `of`: what is tested, and when.
    fn checks_of(
        &mut self,
        (of, at): (Node<'t>, usize),
        tells: Tells<'t>,
        is: bool,
        scope: u32,
        start: usize,
        end: usize,
    ) {
        let check = Check {
            at: at as u32,
            tells,
            is,
            scope,
            start: start as u32,
            end: end as u32,
        };
        let key = (self.holder(scope), self.text(of));
        self.checks.entry(key).or_default().push(check);
    }

    /// `a` or `a.b.c`.
    fn is_path(&self, mut n: Node) -> bool {
        if n.end_byte() - n.start_byte() > MAX_NARROWED {
            return false;
        }
        while n.kind() == "attribute" {
            match n.child_by_field_name("object") {
                Some(on) => n = on,
                None => return false,
            }
        }
        n.kind() == "identifier"
    }

    /// The checks a statement or an expression makes of names.
    fn check(&mut self, n: Node<'t>, scope: u32) {
        let field = |f: &str| n.child_by_field_name(f);
        match n.kind() {
            "if_statement" | "elif_clause" | "while_statement" => {
                let (Some(test), Some(body)) =
                    (field("condition"), field("consequence").or(field("body")))
                else {
                    return;
                };
                self.holds(test, true, scope, body.start_byte(), body.end_byte());
                let (end, around) = (n.end_byte(), n.parent());
                match n.kind() {
                    "elif_clause" => {
                        // The clauses after it.
                        let last = around.map_or(end, |p| p.end_byte());
                        self.holds(test, false, scope, end, last);
                    }
                    "if_statement" => {
                        if let Some(other) = field("alternative") {
                            self.holds(test, false, scope, other.start_byte(), end);
                        }
                        if let Some(around) = around.filter(|_| leaves(body)) {
                            self.holds(test, false, scope, end, around.end_byte());
                        }
                    }
                    // Tested once more, after what its body did.
                    _ if !self.text(body).contains("break") => {
                        let mut found = Vec::new();
                        self.tells(test, false, &mut found);
                        for (of, tells, is) in found {
                            let last = around.map_or(end, |p| p.end_byte());
                            self.checks_of((of, end), tells, is, scope, end, last);
                        }
                    }
                    _ => {}
                }
            }
            "assert_statement" => {
                if let (Some(test), Some(around)) = (n.named_child(0), n.parent()) {
                    self.holds(test, true, scope, n.end_byte(), around.end_byte());
                }
            }
            "boolean_operator" => {
                let (Some(a), Some(b), Some(o)) =
                    (field("left"), field("right"), field("operator"))
                else {
                    return;
                };
                self.holds(a, o.kind() == "and", scope, b.start_byte(), b.end_byte());
            }
            "conditional_expression" => {
                let part = |i| n.named_child(i);
                if let (Some(a), Some(test), Some(b)) = (part(0), part(1), part(2)) {
                    self.holds(test, true, scope, a.start_byte(), a.end_byte());
                    self.holds(test, false, scope, b.start_byte(), b.end_byte());
                }
            }
            "if_clause" => {
                let body = n.parent().and_then(|c| c.child_by_field_name("body"));
                if let (Some(test), Some(body)) = (n.named_child(0), body) {
                    self.holds(test, true, scope, body.start_byte(), body.end_byte());
                }
            }
            "match_statement" => {
                let mut c = n.walk();
                let mut subjects = n.children_by_field_name("subject", &mut c);
                let subject = subjects.next().filter(|s| self.is_path(*s));
                let (Some(of), None, Some(body)) =
                    (subject, subjects.next(), field("body"))
                else {
                    return;
                };
                let mut c = body.walk();
                for case in body.named_children(&mut c) {
                    let mut c = case.walk();
                    let mut patterns = case
                        .named_children(&mut c)
                        .filter(|n| n.kind() == "case_pattern");
                    let (Some(p), None) = (patterns.next(), patterns.next()) else {
                        continue;
                    };
                    let tells = Tells::Fits(p);
                    let of = (of, of.start_byte());
                    self.checks_of(of, tells, true, scope, p.end_byte(), case.end_byte());
                    if case.child_by_field_name("guard").is_none() && takes_all(p) {
                        let end = n.end_byte();
                        self.checks_of(of, tells, false, scope, case.end_byte(), end);
                    }
                }
            }
            _ => {}
        }
    }

    /// The attribute `n`, which is `v` elsewhere, by what the statements
    /// before gave it.
    fn given(&mut self, r: &mut Reader, n: Node<'t>, at: At, v: u32) -> u32 {
        if v == PY_NONE || !self.is_path(n) {
            return v;
        }
        let (path, pos) = (self.text(n), n.start_byte() as u32);
        let Some(given) = self.given.get(&(self.holder(at.scope), path)) else {
            return v;
        };
        let last = given.partition_point(|b| b.at <= pos).checked_sub(1);
        let Some(b) = last.and_then(|i| given.get(i)) else {
            return v;
        };
        let root = self.binder(path.split('.').next().unwrap_or(path), at);
        if !self.is_within(at.block, b.block) || self.stale(path, root, b.at, at, pos) {
            return v;
        }
        let b = b.clone();
        let is = self.bound_to(r, &b);
        self.put(PyValue::Given(is, v))
    }

    /// Whether what is written `path` may be given another value between a
    /// check at `from` and a read at `pos`. `scope`: where its first name is
    /// bound.
    fn stale(&self, path: &'t str, scope: u32, from: u32, at: At, pos: u32) -> bool {
        // A loop that begins after the check may come back with another.
        let mut again = pos;
        let mut block = at.block;
        while block != PY_NONE {
            let b = &self.blocks[block as usize];
            if b.repeats && b.start > from {
                again = again.max(b.end);
            }
            block = b.parent;
        }
        let stale = |w: u32| w > from && w <= again;
        let name = path.split('.').next().unwrap_or(path);
        let given = match self.writes.get(&(scope, name)) {
            Some(writes) => writes.iter().any(|w| stale(*w)),
            None => self.scopes[scope as usize]
                .bound
                .get(name)
                .into_iter()
                .flatten()
                .any(|b| {
                    stale(b.at)
                        || scope != 0 && self.holder(b.scope) != self.holder(scope)
                }),
        };
        let holder = self.holder(at.scope);
        given
            || path
                .match_indices('.')
                .map(|(i, _)| i)
                .chain([path.len()])
                .any(|i| {
                    let set = self.set.get(&(holder, &path[..i]));
                    set.is_some_and(|w| {
                        let next = w.partition_point(|w| *w <= from);
                        w.get(next).is_some_and(|w| stale(*w))
                    })
                })
    }

    /// What the tests before a read of `path` tell of it, if it still holds
    /// what it held: a value of the class it is, or the classes it is not.
    fn told(
        &mut self,
        r: &mut Reader,
        path: &'t str,
        scope: u32,
        at: At,
        pos: u32,
    ) -> Result<u32, Vec<u32>> {
        let mut not = Vec::new();
        let Some(checks) = self.checks.get(&(self.holder(at.scope), path)) else {
            return Err(not);
        };
        let before = checks.partition_point(|c| c.start <= pos);
        let near = checks[..before].iter().rev().take(MAX_CHECKS);
        let mut near: Vec<Check> = near.filter(|c| pos < c.end).copied().collect();
        near.sort_by_key(|c| std::cmp::Reverse((c.start, c.at)));
        for check in near {
            // Another's name, a comprehension's or a parameter's.
            let bound = self.scopes[scope as usize].block;
            if self.blocks[bound as usize].start > check.at
                || self.stale(path, scope, check.at, at, pos)
            {
                continue;
            }
            let class = |w: &Self, class| w.classes(class, check.scope);
            let of = match check.tells {
                Tells::Is(c) => PyValue::Of(class(self, c)),
                Tells::Below(c) => {
                    PyValue::Of(PyType::Named("type".into(), vec![class(self, c)]))
                }
                Tells::Fits(p) => match self.matched(p, check.scope) {
                    PyType::Unknown => continue,
                    ty => PyValue::Of(ty),
                },
                Tells::Asked(f) => {
                    let block = self.scopes[check.scope as usize].block;
                    let scope = check.scope;
                    match self.read(r, f, At { scope, block }) {
                        PY_NONE => continue,
                        f => PyValue::Asked(f, check.is),
                    }
                }
            };
            let of = self.put(of);
            match check.is {
                true => return Ok(of),
                false => not.push(of),
            }
        }
        Err(not)
    }

    /// The class what a pattern takes is of.
    fn matched(&self, p: Node<'t>, scope: u32) -> PyType {
        match p.kind() {
            "case_pattern" if p.named_child_count() == 1 => p
                .named_child(0)
                .map_or(PyType::Unknown, |p| self.matched(p, scope)),
            "as_pattern" => p
                .named_child(0)
                .map_or(PyType::Unknown, |p| self.matched(p, scope)),
            "class_pattern" => p
                .named_child(0)
                .map_or(PyType::Unknown, |n| self.annotation(n, scope)),
            "union_pattern" => {
                let mut c = p.walk();
                let of = p.named_children(&mut c).map(|p| self.matched(p, scope));
                let of: Vec<PyType> = of.collect();
                match of.contains(&PyType::Unknown) {
                    true => PyType::Unknown,
                    false => PyType::Union(of),
                }
            }
            "none" => PyType::Null,
            _ => PyType::Unknown,
        }
    }

    /// What the `match` around a `case` looks at, where that is one value.
    fn subject(&self, case: Node<'t>) -> Option<Node<'t>> {
        let mut of = std::iter::successors(case.parent(), |n| n.parent());
        let of = of.find(|n| n.kind() == "match_statement")?;
        let mut c = of.walk();
        let mut all = of.children_by_field_name("subject", &mut c);
        all.next().filter(|_| all.next().is_none())
    }

    /// Binds the names a pattern takes parts of the value under.
    fn capture(&mut self, p: Node<'t>, scope: u32, block: u32) {
        match p.kind() {
            "as_pattern" => {
                let mut c = p.walk();
                for child in p.named_children(&mut c) {
                    match child.kind() {
                        "identifier" => {
                            let of = p.named_child(0).unwrap_or(p);
                            let binding = Binding {
                                at: child.start_byte() as u32,
                                block,
                                scope,
                                to: To::Matched(of),
                            };
                            let holder = self.holder(scope);
                            self.bind(self.text(child), holder, binding);
                        }
                        _ => self.capture(child, scope, block),
                    }
                }
            }
            // `case name:`; `case module.name:` compares.
            "dotted_name" if p.named_child_count() == 1 => {
                self.bind_names(p, scope, block)
            }
            "dotted_name" => {}
            "class_pattern" | "keyword_pattern" => {
                let mut c = p.walk();
                for child in p.named_children(&mut c).skip(1) {
                    self.capture(child, scope, block);
                }
            }
            "identifier" => self.bind_names(p, scope, block),
            _ => {
                let mut c = p.walk();
                for child in p.named_children(&mut c) {
                    self.capture(child, scope, block);
                }
            }
        }
    }

    /// Notes what gives the parameters of the lambda a call is passed:
    /// `map(lambda x: …, xs)`, `sorted(xs, key=lambda x: …)`.
    fn feeds(&mut self, call: Node<'t>, scope: u32) {
        let (Some(f), Some(args)) = (
            call.child_by_field_name("function"),
            call.child_by_field_name("arguments"),
        ) else {
            return;
        };
        let (name, on) = match f.kind() {
            "identifier" => (self.text(f), None),
            "attribute" => match f.child_by_field_name("attribute") {
                Some(a) => (self.text(a), f.child_by_field_name("object")),
                None => return,
            },
            _ => return,
        };
        let known = match on {
            None => matches!(name, "map" | "filter" | "sorted" | "min" | "max"),
            Some(_) => name == "sort",
        };
        if !known {
            return;
        }
        let mut c = args.walk();
        let mut key = None;
        let mut given = Vec::new();
        for a in args.named_children(&mut c).take(MAX_ARGS) {
            match a.kind() {
                "comment" => {}
                "keyword_argument" => {
                    let named = a.child_by_field_name("name");
                    if named.is_some_and(|n| self.text(n) == "key") {
                        key = a.child_by_field_name("value");
                    }
                }
                "list_splat" | "dictionary_splat" => return,
                _ => given.push(a),
            }
        }
        let (lambda, of) = match (name, on) {
            ("map" | "filter", _) if given.len() > 1 => (Some(given[0]), &given[1..]),
            ("sort", Some(on)) if given.is_empty() => {
                given.push(on);
                (key, &given[..])
            }
            ("sorted" | "min" | "max", _) if given.len() == 1 => (key, &given[..]),
            _ => return,
        };
        let Some(lambda) = lambda.filter(|l| l.kind() == "lambda") else {
            return;
        };
        // A function of the program's own.
        let mut at = scope;
        while on.is_none() && at != PY_NONE {
            if self.scopes[at as usize].bound.contains_key(name) {
                return;
            }
            at = self.scopes[at as usize].parent;
        }
        self.lambdas.insert(lambda.id(), of.to_vec());
    }

    fn visit(&mut self, n: Node<'t>, scope: u32, block: u32) {
        self.check(n, scope);
        match n.kind() {
            "identifier" | "string" | "integer" | "float" | "comment" | "true"
            | "false" | "none" | "pass_statement"
                if n.named_child_count() == 0 => {}
            "decorated_definition" => {
                let mut decorators = Vec::new();
                let mut c = n.walk();
                for d in n.named_children(&mut c) {
                    if d.kind() == "decorator" {
                        self.children(d, scope, block);
                        decorators.push(self.decorator(d));
                    }
                }
                match n.child_by_field_name("definition") {
                    Some(d) if d.kind() == "function_definition" => {
                        self.function(d, scope, block, decorators)
                    }
                    Some(d) if d.kind() == "class_definition" => {
                        self.class(d, scope, block)
                    }
                    _ => {}
                }
            }
            "function_definition" => self.function(n, scope, block, Vec::new()),
            "class_definition" => self.class(n, scope, block),
            "lambda" => {
                let inner = self.block(block, n, false);
                let own = self.scope(scope, ScopeKind::Function, inner);
                if let Some(p) = n.child_by_field_name("parameters") {
                    self.children(p, scope, block);
                    self.bind_names(p, own, inner);
                    let given = self.lambdas.remove(&n.id()).unwrap_or_default();
                    for (i, of) in given.into_iter().enumerate() {
                        let Some(p) = p.named_child(i as u32) else {
                            break;
                        };
                        if p.kind() != "identifier" {
                            break;
                        }
                        let binding = Binding {
                            at: p.start_byte() as u32,
                            block: inner,
                            scope,
                            to: To::From(of, How::Element, Vec::new()),
                        };
                        let name = self.text(p);
                        let bound = &mut self.scopes[own as usize].bound;
                        bound.insert(name, vec![binding]);
                    }
                }
                if let Some(b) = n.child_by_field_name("body") {
                    self.visit(b, own, inner);
                }
            }
            "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension"
            | "generator_expression" => self.comprehension(n, scope, block),
            "for_statement" => {
                let (Some(left), Some(right)) = (
                    n.child_by_field_name("left"),
                    n.child_by_field_name("right"),
                ) else {
                    return self.children(n, scope, block);
                };
                self.visit(right, scope, block);
                if let Some(body) = n.child_by_field_name("body") {
                    let inner = self.block(block, body, true);
                    let how = match self.is_async(n) {
                        true => How::AsyncElement,
                        false => How::Element,
                    };
                    let at = body.start_byte() as u32;
                    self.targets(left, (right, how), scope, scope, inner, at);
                    self.children(body, scope, inner);
                }
                if let Some(other) = n.child_by_field_name("alternative") {
                    self.branch(other, scope, block);
                }
            }
            "while_statement" => {
                let inner = self.block(block, n, true);
                self.children(n, scope, inner);
            }
            "if_statement" | "try_statement" => {
                let first = self.blocks.len();
                self.parts(n, scope, block);
                if n.kind() == "if_statement"
                    && n.child_by_field_name("alternative").is_none()
                    && let Some(body) = (first..self.blocks.len())
                        .find(|b| self.blocks[*b].choice == n.start_byte() as u32 + 1)
                    && !self.blocks[body].leaves
                {
                    self.skip(n, scope, block, body as u32);
                }
            }
            "match_statement" => {
                if let Some(subject) = n.child_by_field_name("subject") {
                    let holder = self.holder(scope);
                    let (at, subject) = (subject.start_byte(), self.text(subject));
                    let narrowed = &mut self.scopes[holder as usize].narrowed;
                    narrowed.entry(subject).or_default().push(at as u32);
                }
                self.children(n, scope, block);
            }
            "elif_clause" | "else_clause" | "finally_clause" => {
                self.branch(n, scope, block)
            }
            "except_clause" | "except_group_clause" => {
                let inner = self.block(block, n, false);
                let mut c = n.walk();
                for child in n.named_children(&mut c) {
                    match child.kind() {
                        "as_pattern" => {
                            if let Some(alias) = child.child_by_field_name("alias") {
                                self.bind_names(alias, scope, inner);
                            }
                        }
                        "block" => self.children(child, scope, inner),
                        _ => self.visit(child, scope, inner),
                    }
                }
                if let Some(alias) = n.child_by_field_name("alias") {
                    self.bind_names(alias, scope, inner);
                }
            }
            "case_clause" => {
                let inner = self.block(block, n, false);
                let last = n
                    .child_by_field_name("consequence")
                    .and_then(last_statement);
                let of = &mut self.blocks[inner as usize];
                // The block of the cases holds nothing else.
                of.choice = u32::MAX;
                of.returns = last.is_some_and(|n| n.kind() == "return_statement");
                let mut c = n.walk();
                for child in n.named_children(&mut c) {
                    match child.kind() {
                        "case_pattern" => {
                            let whole = child.named_child(0).filter(|p| {
                                p.kind() == "dotted_name" && p.named_child_count() == 1
                            });
                            match whole.zip(self.subject(n)) {
                                // `case other:` takes what is matched.
                                Some((name, of)) => {
                                    let binding = Binding {
                                        at: name.start_byte() as u32,
                                        block: inner,
                                        scope,
                                        to: To::From(of, How::Assigned, Vec::new()),
                                    };
                                    let holder = self.holder(scope);
                                    self.bind(self.text(name), holder, binding);
                                }
                                None => self.capture(child, scope, inner),
                            }
                        }
                        _ => self.visit(child, scope, inner),
                    }
                }
            }
            // Under an `if`, a `try` or a `case`.
            "block" => self.branch(n, scope, block),
            "with_statement" => {
                let how = match self.is_async(n) {
                    true => How::AsyncEntered,
                    false => How::Entered,
                };
                let mut c = n.walk();
                for clause in n.named_children(&mut c) {
                    if clause.kind() != "with_clause" {
                        continue;
                    }
                    let mut c = clause.walk();
                    for item in clause.named_children(&mut c) {
                        let Some(v) = item.child_by_field_name("value") else {
                            continue;
                        };
                        if v.kind() != "as_pattern" {
                            self.visit(v, scope, block);
                            continue;
                        }
                        let Some(of) = v.named_child(0) else { continue };
                        self.visit(of, scope, block);
                        let alias = v.child_by_field_name("alias");
                        if let Some(target) = alias.and_then(|a| a.named_child(0)) {
                            let at = v.end_byte() as u32;
                            self.targets(target, (of, how), scope, scope, block, at);
                        }
                    }
                }
                if let Some(body) = n.child_by_field_name("body") {
                    self.children(body, scope, block);
                }
            }
            "assignment" => self.assignment(n, scope, block),
            "augmented_assignment" => {
                self.children(n, scope, block);
                let left = n.child_by_field_name("left");
                if let Some(left) = left.filter(|l| l.kind() == "identifier") {
                    let binding = Binding {
                        at: n.end_byte() as u32,
                        block,
                        scope,
                        to: To::Augmented(left),
                    };
                    let holder = self.holder(scope);
                    self.bind(self.text(left), holder, binding);
                }
            }
            "return_statement" | "yield" => {
                let holder = self.holder(scope);
                let s = &mut self.scopes[holder as usize];
                match n.named_child(0).filter(|_| n.kind() == "return_statement") {
                    Some(v) => {
                        if let Some(r) = &mut s.returns {
                            r.push((v, At { scope, block }));
                        }
                    }
                    None => s.returns = None,
                }
                self.children(n, scope, block);
            }
            "named_expression" => {
                let (Some(name), Some(value)) = (
                    n.child_by_field_name("name"),
                    n.child_by_field_name("value"),
                ) else {
                    return;
                };
                self.visit(value, scope, block);
                let to = To::From(value, How::Assigned, Vec::new());
                let binding = Binding {
                    at: n.end_byte() as u32,
                    block,
                    scope,
                    to,
                };
                let holder = self.holder(scope);
                self.bind(self.text(name), holder, binding);
            }
            "global_statement" => {
                let mut c = n.walk();
                for name in n.named_children(&mut c) {
                    let name = self.text(name);
                    self.scopes[scope as usize].global.insert(name);
                }
            }
            "nonlocal_statement" => {
                let mut c = n.walk();
                for name in n.named_children(&mut c) {
                    let name = self.text(name);
                    let mut at = self.scopes[scope as usize].parent;
                    while at != PY_NONE {
                        let s = &self.scopes[at as usize];
                        if s.kind == ScopeKind::Function && s.bound.contains_key(name) {
                            self.scopes[scope as usize].outer.insert(name, at);
                            break;
                        }
                        at = s.parent;
                    }
                }
            }
            "import_statement" | "import_from_statement" => {
                self.import(n, scope, block);
            }
            "type_alias_statement" => {}
            "call" => {
                self.feeds(n, scope);
                if let Some(f) = n.child_by_field_name("function") {
                    if f.kind() == "attribute" {
                        self.calls.push(Call {
                            node: n,
                            at: At { scope, block },
                        });
                    }
                    if tells_a_class(self.text(f))
                        && let Some(of) = n
                            .child_by_field_name("arguments")
                            .and_then(|a| a.named_child(0))
                    {
                        let holder = self.holder(scope);
                        let (at, of) = (of.start_byte(), self.text(of));
                        let narrowed = &mut self.scopes[holder as usize].narrowed;
                        narrowed.entry(of).or_default().push(at as u32);
                    }
                }
                self.children(n, scope, block);
            }
            _ => self.children(n, scope, block),
        }
    }

    fn is_async(&self, n: Node) -> bool {
        n.child(0).is_some_and(|c| c.kind() == "async")
    }

    /// The last name of a decorator, `name()` for one that is called.
    fn decorator(&self, d: Node) -> String {
        let Some(mut of) = d.named_child(0) else {
            return String::new();
        };
        if of.kind() == "call" {
            match of.child_by_field_name("function") {
                Some(f) => of = f,
                None => return String::new(),
            }
        }
        if let Some(a) = of.child_by_field_name("attribute") {
            of = a;
        }
        self.text(of).to_string()
    }

    /// Binds every name in `n` to a value that is not read.
    fn bind_names(&mut self, n: Node<'t>, scope: u32, block: u32) {
        if n.kind() == "identifier" {
            let holder = self.holder(scope);
            let mut b = unread(scope, block);
            b.at = n.start_byte() as u32;
            self.bind(self.text(n), holder, b);
            return;
        }
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            self.bind_names(child, scope, block);
        }
    }

    fn function(&mut self, n: Node<'t>, scope: u32, block: u32, decorators: Vec<String>) {
        let Some(name) = n.child_by_field_name("name").map(|n| self.text(n)) else {
            return;
        };
        let class = match self.scopes[scope as usize].kind {
            ScopeKind::Class(c) => Some(c),
            _ => None,
        };
        let is_static = decorators.iter().any(|d| d == "staticmethod")
            && !matches!(name, "__new__" | "__init_subclass__");
        let classmethod = decorators.iter().any(|d| d == "classmethod");
        let of_class = classmethod
            || matches!(name, "__new__" | "__init_subclass__" | "__class_getitem__");
        let mut to = To::Unknown;
        if class.is_some() || scope == 0 {
            let returns = n
                .child_by_field_name("return_type")
                .map_or(PyType::Unknown, |t| self.annotation(t, scope));
            to = To::Function(self.out.functions.len() as u32);
            self.out.functions.push(PyFunction {
                name: name.to_string(),
                class,
                start_byte: n.start_byte() as u32,
                returns,
                is_async: self.is_async(n),
                returns_self: false,
                decorators,
            });
        }
        let this = self.out.functions.len();
        let recorded = matches!(to, To::Function(_));
        self.bind(
            name,
            scope,
            Binding {
                at: n.end_byte() as u32,
                block,
                scope,
                to,
            },
        );
        let Some(body) = n.child_by_field_name("body") else {
            return;
        };
        let inner = self.block(block, n, false);
        let own = self.scope(scope, ScopeKind::Function, inner);
        let tries = std::mem::take(&mut self.tries);
        if classmethod && recorded && n.child_by_field_name("return_type").is_none() {
            self.scopes[own as usize].returns = Some(Vec::new());
        }
        let mut first = class.filter(|_| !is_static);
        if let Some(params) = n.child_by_field_name("parameters") {
            let mut c = params.walk();
            for p in params.named_children(&mut c) {
                if let Some(v) = p.child_by_field_name("value") {
                    self.visit(v, scope, block);
                }
                let id = match p.kind() {
                    "identifier" => p,
                    "typed_parameter"
                    | "list_splat_pattern"
                    | "dictionary_splat_pattern" => match p.named_child(0) {
                        Some(p) => p,
                        None => continue,
                    },
                    _ => match p.child_by_field_name("name") {
                        Some(p) => p,
                        None => continue,
                    },
                };
                let splat = match (p.kind(), id.kind()) {
                    ("list_splat_pattern", _) | (_, "list_splat_pattern") => 1,
                    ("dictionary_splat_pattern", _) | (_, "dictionary_splat_pattern") => {
                        2
                    }
                    _ => 0,
                };
                let id = match id.kind() {
                    "identifier" => id,
                    _ => match id.named_child(0) {
                        Some(id) => id,
                        None => continue,
                    },
                };
                let written = p
                    .child_by_field_name("type")
                    .map_or(PyType::Unknown, |t| self.annotation(t, scope));
                let to = match (first.take(), splat) {
                    (Some(c), 0) if of_class => To::Cls(c),
                    (Some(c), 0) => To::This(c),
                    (_, 1) => To::Args(written),
                    (_, 2) => To::Kwargs(written),
                    _ if written == PyType::Unknown => To::Unknown,
                    _ => To::Written(written),
                };
                let binding = Binding {
                    at: n.start_byte() as u32,
                    block: inner,
                    scope: own,
                    to,
                };
                self.bind(self.text(id), own, binding);
            }
        }
        self.children(body, own, inner);
        self.tries = tries;
        if let Some(r) = self.scopes[own as usize].returns.take()
            && !r.is_empty()
        {
            self.returns.push((this as u32 - 1, r));
        }
        if recorded && class.is_some() && matches!(name, "__enter__" | "__aenter__") {
            let this = &mut self.out.functions[this - 1];
            this.returns_self =
                this.returns == PyType::Unknown && returns_only_first(body, self.src, n);
        }
    }

    fn class(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let Some(name) = n.child_by_field_name("name").map(|n| self.text(n)) else {
            return;
        };
        let (outer, local) = match self.scopes[scope as usize].kind {
            ScopeKind::Module => (None, false),
            ScopeKind::Class(c) => (Some(c), self.out.classes[c as usize].local),
            _ => (None, true),
        };
        let path = match outer {
            Some(c) => format!("{}.{name}", self.out.classes[c as usize].path),
            None => name.to_string(),
        };
        let mut params = Vec::new();
        if let Some(p) = n.child_by_field_name("type_parameters") {
            let mut c = p.walk();
            for mut p in p.named_children(&mut c) {
                while p.kind() != "identifier" {
                    match p.named_child(0) {
                        Some(inner) => p = inner,
                        None => break,
                    }
                }
                params.push(self.text(p));
            }
        }
        let mut bases = Vec::new();
        if let Some(args) = n.child_by_field_name("superclasses") {
            let mut c = args.walk();
            for a in args.named_children(&mut c) {
                match a.kind() {
                    "keyword_argument" | "comment" => {}
                    "identifier" | "attribute" | "subscript" => {
                        let mut base = self.annotation(a, scope);
                        parameters(&mut base, &params);
                        bases.push(base)
                    }
                    _ => bases.push(PyType::Unknown),
                }
            }
            self.children(args, scope, block);
        }
        let at = self.out.classes.len() as u32;
        self.out.classes.push(PyClass {
            path,
            outer,
            local,
            bases,
            params: params.iter().map(|p| p.to_string()).collect(),
            fields: Vec::new(),
        });
        self.bind(
            name,
            scope,
            Binding {
                at: n.end_byte() as u32,
                block,
                scope,
                to: To::Class(at),
            },
        );
        if let Some(body) = n.child_by_field_name("body") {
            let inner = self.block(block, body, false);
            let own = self.scope(scope, ScopeKind::Class(at), inner);
            self.scopes[own as usize].params = params;
            self.children(body, own, inner);
        }
    }

    fn comprehension(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let inner = self.block(block, n, false);
        let own = self.scope(scope, ScopeKind::Inline, inner);
        self.comprehensions.insert(n.id(), own);
        let mut first = true;
        let mut c = n.walk();
        for clause in n.named_children(&mut c) {
            if clause.kind() != "for_in_clause" {
                continue;
            }
            let (Some(left), Some(right)) = (
                clause.child_by_field_name("left"),
                clause.child_by_field_name("right"),
            ) else {
                continue;
            };
            let how = match self.is_async(clause) {
                true => How::AsyncElement,
                false => How::Element,
            };
            // The first is read outside.
            let read = if first { scope } else { own };
            first = false;
            self.visit(right, read, block);
            self.targets(left, (right, how), read, own, inner, n.start_byte() as u32);
        }
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            if child.kind() != "for_in_clause" {
                self.visit(child, own, inner);
            }
        }
    }

    fn assignment(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let mut right = n.child_by_field_name("right");
        let mut lefts = vec![n.child_by_field_name("left")];
        while let Some(r) = right.filter(|r| r.kind() == "assignment") {
            lefts.push(r.child_by_field_name("left"));
            right = r.child_by_field_name("right");
        }
        if let Some(r) = right {
            self.visit(r, scope, block);
        }
        let written = n
            .child_by_field_name("type")
            .map(|t| self.annotation(t, scope))
            .filter(|t| *t != PyType::Unknown);
        let at = n.end_byte() as u32;
        for left in lefts.into_iter().flatten() {
            match (&written, right) {
                (Some(t), _) => {
                    self.target(left, To::Written(t.clone()), scope, scope, block, at)
                }
                (None, Some(r)) => {
                    self.targets(left, (r, How::Assigned), scope, scope, block, at)
                }
                (None, None) => self.target(left, To::Unknown, scope, scope, block, at),
            }
        }
    }

    /// Binds a pattern to what is read off `from`, in the scope `read`.
    fn targets(
        &mut self,
        left: Node<'t>,
        from: (Node<'t>, How),
        read: u32,
        scope: u32,
        block: u32,
        at: u32,
    ) {
        let mut open = vec![(left, Vec::new())];
        while let Some((left, path)) = open.pop() {
            match left.kind() {
                "pattern_list" | "tuple_pattern" | "list_pattern" => {
                    let mut c = left.walk();
                    let mut starred = false;
                    for (i, p) in left.named_children(&mut c).enumerate() {
                        if starred || p.kind() == "list_splat_pattern" || path.len() > 3 {
                            starred = true;
                            self.bind_names(p, scope, block);
                            continue;
                        }
                        let mut path = path.clone();
                        path.push(i as u32);
                        open.push((p, path));
                    }
                }
                _ => {
                    let to = To::From(from.0, from.1, path);
                    self.target(left, to, read, scope, block, at);
                }
            }
        }
    }

    fn target(
        &mut self,
        left: Node<'t>,
        to: To<'t>,
        read: u32,
        scope: u32,
        block: u32,
        at: u32,
    ) {
        match left.kind() {
            "identifier" => {
                let name = self.text(left);
                if let ScopeKind::Class(class) = self.scopes[scope as usize].kind {
                    self.fields.push(FieldOf {
                        class,
                        name,
                        in_body: true,
                        at: At { scope: read, block },
                        to: to.clone(),
                    });
                }
                let binding = Binding {
                    at,
                    block,
                    scope: read,
                    to,
                };
                self.bind(name, scope, binding);
            }
            "attribute" => {
                let (Some(on), Some(name)) = (
                    left.child_by_field_name("object"),
                    left.child_by_field_name("attribute"),
                ) else {
                    return;
                };
                let name = self.text(name);
                if self.is_path(left) {
                    let key = (self.holder(scope), self.text(left));
                    self.set.entry(key).or_default().push(at);
                    let given = Binding {
                        at,
                        block,
                        scope: read,
                        to: to.clone(),
                    };
                    self.given.entry(key).or_default().push(given);
                }
                if self.is_path(on) {
                    let first = self.text(on).split('.').next().unwrap_or_default();
                    let root = self.binder(first, At { scope, block });
                    let bound = &self.scopes[root as usize].bound;
                    if bound
                        .get(first)
                        .is_some_and(|b| b.iter().any(|b| matches!(b.to, To::Import(..))))
                    {
                        let value = match &to {
                            To::From(v, How::Assigned, path) if path.is_empty() => {
                                Some(*v)
                            }
                            _ => None,
                        };
                        self.patched.push(Patch {
                            name,
                            on,
                            value,
                            at: At { scope, block },
                        });
                    }
                }
                let on = (on.kind() == "identifier").then(|| self.text(on));
                match on.and_then(|on| self.this(on, scope)) {
                    Some(class) => self.fields.push(FieldOf {
                        class,
                        name,
                        in_body: false,
                        at: At { scope: read, block },
                        to,
                    }),
                    None => {
                        self.assigned.insert(name);
                    }
                }
            }
            _ => self.visit(left, scope, block),
        }
    }

    /// The class `name` is the `self` of.
    fn this(&self, name: &str, mut scope: u32) -> Option<u32> {
        while scope != PY_NONE {
            let s = &self.scopes[scope as usize];
            if let Some(b) = s
                .bound
                .get(name)
                .filter(|_| !matches!(s.kind, ScopeKind::Class(_)))
            {
                return match b.as_slice() {
                    [
                        Binding {
                            to: To::This(c), ..
                        },
                    ] => Some(*c),
                    _ => None,
                };
            }
            scope = s.parent;
        }
        None
    }

    fn import(&mut self, n: Node<'t>, scope: u32, block: u32) {
        let from = n.child_by_field_name("module_name");
        let spec: Option<String> =
            from.map(|m| self.text(m).split_whitespace().collect());
        let mut c = n.walk();
        for item in n.named_children(&mut c) {
            if Some(item) == from {
                continue;
            }
            let (name, alias) = match item.kind() {
                "dotted_name" => (item, None),
                "aliased_import" => match item.child_by_field_name("name") {
                    Some(name) => (name, item.child_by_field_name("alias")),
                    None => continue,
                },
                "wildcard_import" => {
                    self.out.stars.extend(spec.clone());
                    continue;
                }
                _ => continue,
            };
            let path = self.text(name);
            let (local, to) = match (&spec, alias) {
                (Some(spec), alias) => (
                    alias.map_or(path, |a| self.text(a)),
                    To::Import(spec.clone(), path.to_string()),
                ),
                (None, Some(a)) => {
                    (self.text(a), To::Import(path.to_string(), String::new()))
                }
                // `import a.b` binds `a`.
                (None, None) => {
                    let head = path.split('.').next().unwrap_or(path);
                    (head, To::Import(head.to_string(), String::new()))
                }
            };
            let binding = Binding {
                at: n.end_byte() as u32,
                block,
                scope,
                to,
            };
            self.bind(local, scope, binding);
        }
    }

    // ---- annotations ----

    /// An annotation, with the names of nested classes in full. One that
    /// names something of a function is not known.
    fn annotation(&self, n: Node, scope: u32) -> PyType {
        let mut ty = parse_type(self.text(n), 0);
        self.qualify(&mut ty, scope);
        ty
    }

    fn qualify(&self, ty: &mut PyType, scope: u32) {
        match ty {
            PyType::Named(name, args) => {
                let head = name.split('.').next().unwrap_or(name);
                let mut at = scope;
                let mut innermost = true;
                while at != PY_NONE && at != 0 {
                    let s = &self.scopes[at as usize];
                    if s.params.contains(&head) {
                        parameters(ty, &s.params);
                        return;
                    }
                    if let Some(b) = s.bound.get(head) {
                        match (s.kind, b.last().map(|b| &b.to)) {
                            (ScopeKind::Class(_), Some(To::Class(c))) if innermost => {
                                let class = &self.out.classes[*c as usize];
                                if class.local {
                                    *ty = PyType::Unknown;
                                    return;
                                }
                                *name = format!("{}{}", class.path, &name[head.len()..]);
                                break;
                            }
                            (ScopeKind::Class(_), _) => {}
                            _ => {
                                *ty = PyType::Unknown;
                                return;
                            }
                        }
                    }
                    innermost = false;
                    at = s.parent;
                }
                for a in args {
                    self.qualify(a, scope);
                }
            }
            PyType::Union(of) | PyType::List(of) => {
                for a in of {
                    self.qualify(a, scope);
                }
            }
            PyType::Unknown | PyType::Null | PyType::Ellipsis => {}
        }
    }

    // ---- values ----

    fn finish(mut self) -> PyValues {
        for checks in self.checks.values_mut() {
            checks.sort_by_key(|c| (c.start, c.at));
        }
        for at in self.set.values_mut() {
            at.sort_unstable();
        }
        for given in self.given.values_mut() {
            given.sort_by_key(|b| b.at);
        }
        for (i, s) in self.scopes.iter_mut().enumerate() {
            let whole = s.block;
            let function = s.kind == ScopeKind::Function;
            let start = self.blocks[whole as usize].start;
            for (name, bindings) in s.bound.iter_mut() {
                // A type declared for a local holds for all it is given.
                let declared = bindings
                    .iter_mut()
                    .find(|b| matches!(b.to, To::Written(_)) && b.at != start)
                    .filter(|_| function);
                if let Some(b) = declared {
                    let mut b = b.clone();
                    if s.narrowed.contains_key(name) {
                        let writes = bindings.iter().map(|b| b.at).collect();
                        self.writes.insert((i as u32, name), writes);
                    }
                    (b.at, b.block) = (0, whole);
                    *bindings = vec![b];
                } else {
                    // A loop's target is bound where its body starts.
                    bindings.sort_by_key(|b| b.at);
                }
            }
        }
        let mut r = Reader {
            memo: HashMap::new(),
            open: HashSet::new(),
            depth: 0,
            cut: 0,
            again: 0,
        };
        for (of, returns) in std::mem::take(&mut self.returns) {
            // `return cls()`, or a local that holds one.
            let built = returns.into_iter().all(|(n, at)| {
                let v = self.read(&mut r, n, at);
                let on = match self.out.values.get(v as usize) {
                    Some(PyValue::Call(on, _)) => self.out.values.get(*on as usize),
                    _ => None,
                };
                matches!(on, Some(PyValue::Class(_)))
            });
            self.out.functions[of as usize].returns_self = built;
        }
        for f in std::mem::take(&mut self.fields) {
            let is = match f.to {
                To::Written(t) => PyHeld::Written(t),
                to => {
                    let b = Binding {
                        at: 0,
                        block: f.at.block,
                        scope: f.at.scope,
                        to,
                    };
                    match self.bound_to(&mut r, &b) {
                        // `None` says nothing of the others.
                        v if self.is_null(v) => continue,
                        v => PyHeld::Value(v),
                    }
                }
            };
            self.out.classes[f.class as usize].fields.push(PyField {
                name: f.name.to_string(),
                is,
                in_body: f.in_body,
            });
        }
        let mut names: Vec<(&'t str, Vec<Binding<'t>>)> = self.scopes[0]
            .bound
            .iter()
            .map(|(n, b)| (*n, b.clone()))
            .collect();
        names.sort_unstable_by_key(|(n, _)| *n);
        for (name, bindings) in names {
            let all = match bindings.len() {
                2..=MAX_BINDINGS => bindings.clone(),
                _ => Vec::new(),
            };
            for b in bindings {
                let is = match b.to {
                    To::Class(c) => PyBound::Class(c),
                    To::Function(f) => PyBound::Function(f),
                    To::Import(spec, orig) => PyBound::Import(spec, orig),
                    To::Written(t) => PyBound::Written(t),
                    _ => match self.bound_to(&mut r, &b) {
                        v if self.is_null(v) => continue,
                        v if !all.is_empty()
                            && !self.reaches(&b, &all, (0, name), 0, u32::MAX) =>
                        {
                            PyBound::Before(v)
                        }
                        v => PyBound::Value(v),
                    },
                };
                self.out.bound.push((name.to_string(), is));
            }
        }
        for p in std::mem::take(&mut self.patched) {
            let on = self.read(&mut r, p.on, p.at);
            let value = p.value.map_or(PY_NONE, |v| self.read(&mut r, v, p.at));
            self.out.patched.push((p.name.to_string(), on, value));
        }
        for Call { node, at } in std::mem::take(&mut self.calls) {
            let mut around = at.scope;
            while matches!(
                self.scopes[around as usize].kind,
                ScopeKind::Inline | ScopeKind::Class(_)
            ) {
                around = self.scopes[around as usize].parent;
            }
            let Some(f) = node.child_by_field_name("function") else {
                continue;
            };
            let (Some(on), Some(name)) = (
                f.child_by_field_name("object"),
                f.child_by_field_name("attribute"),
            ) else {
                continue;
            };
            let v = self.read(&mut r, on, at);
            let v_on = match self.out.values.get(v as usize) {
                // A value of the module, perhaps another's.
                Some(PyValue::Name(n)) if self.is_held(n) => v,
                Some(PyValue::Import(_, orig)) if !orig.is_empty() => v,
                // What these are is read where they are resolved by name.
                None
                | Some(
                    PyValue::Null
                    | PyValue::Name(_)
                    | PyValue::Import(..)
                    | PyValue::This(_)
                    | PyValue::Class(_)
                    | PyValue::Super(_),
                ) => PY_NONE,
                Some(_) => v,
            };
            self.out.sites.push(PySite {
                site_byte: node.start_byte() as u32,
                name: self.text(name).to_string(),
                on: v_on,
                checked: self.checked.contains(&(on.start_byte() as u32)),
            });
        }
        self.out.sites.sort_by_key(|s| s.site_byte);
        self.out.assigned = self.assigned.iter().map(|n| n.to_string()).collect();
        self.out
    }

    /// Whether a name of the module may hold a value: not a class or
    /// function it declares, nor a module.
    fn is_held(&self, name: &str) -> bool {
        let bound = self.scopes[0].bound.get(name);
        bound.is_none_or(|b| {
            b.iter().all(|b| match &b.to {
                To::Class(_) | To::Function(_) => false,
                To::Import(_, orig) => !orig.is_empty(),
                _ => true,
            })
        })
    }

    fn is_null(&self, v: u32) -> bool {
        matches!(self.out.values.get(v as usize), Some(PyValue::Null))
    }

    fn put(&mut self, v: PyValue) -> u32 {
        self.out.values.push(v);
        self.out.values.len() as u32 - 1
    }

    /// `v` made into something else, unless it is not known.
    fn off(&mut self, v: u32, to: impl FnOnce(u32) -> PyValue) -> u32 {
        match v {
            PY_NONE => PY_NONE,
            v => self.put(to(v)),
        }
    }

    fn bound_to(&mut self, r: &mut Reader, b: &Binding<'t>) -> u32 {
        match &b.to {
            To::Unknown | To::Class(_) | To::Function(_) => PY_NONE,
            To::This(c) => self.put(PyValue::This(*c)),
            To::Cls(c) => self.put(PyValue::Class(*c)),
            To::Written(t) => self.put(PyValue::Of(t.clone())),
            To::Args(t) => {
                let of = self.put(PyValue::Of(t.clone()));
                self.put(PyValue::Many("tuple".into(), of))
            }
            To::Kwargs(t) => {
                let key = self.put(PyValue::Literal("str".into()));
                let of = self.put(PyValue::Of(t.clone()));
                self.put(PyValue::Dict(key, of))
            }
            To::Import(spec, orig) => {
                self.put(PyValue::Import(spec.clone(), orig.clone()))
            }
            To::Matched(p) => match self.matched(*p, b.scope) {
                PyType::Unknown => PY_NONE,
                ty => self.put(PyValue::Of(ty)),
            },
            To::Augmented(n) => {
                let at = At {
                    scope: b.scope,
                    block: b.block,
                };
                let v = self.read(r, *n, at);
                self.off(v, PyValue::Augmented)
            }
            To::From(n, how, path) => {
                let at = At {
                    scope: b.scope,
                    block: b.block,
                };
                let (n, path) = (*n, path.clone());
                let v = self.read(r, n, at);
                let mut v = match how {
                    How::Assigned => v,
                    How::Element => self.off(v, PyValue::Element),
                    How::AsyncElement => self.off(v, PyValue::AsyncElement),
                    How::Entered => self.off(v, PyValue::Entered),
                    How::AsyncEntered => self.off(v, PyValue::AsyncEntered),
                };
                for i in path {
                    v = self.off(v, |v| PyValue::Part(v, i));
                }
                v
            }
        }
    }

    /// What a name is where it is read.
    fn name(&mut self, r: &mut Reader, name: &'t str, at: At, pos: u32) -> u32 {
        let mut scope = at.scope;
        let mut inline = true;
        while scope != PY_NONE {
            let s = &self.scopes[scope as usize];
            if scope != 0 && inline && s.global.contains(name) {
                // What the function itself put there before.
                let own = self.scopes[0].bound.get(name).into_iter().flatten();
                let own: Vec<Binding> = own
                    .filter(|b| self.holder(b.scope) == scope)
                    .cloned()
                    .collect();
                if let Some(b) = self.reaching(&own, at.block, pos, true) {
                    let b = b.clone();
                    return self.bound_to(r, &b);
                }
            }
            if scope == 0 || s.global.contains(name) {
                let of = PyValue::Name(name.to_string());
                if scope == 0
                    && inline
                    && !self.is_tested(name, at.scope)
                    && let Some(v) = self.here(r, name, at, pos)
                {
                    return v;
                }
                if !self.is_tested(name, at.scope) || !self.is_held(name) {
                    return self.put(of);
                }
                return self.tested(r, name, 0, (at, pos), false, |w, _| w.put(of));
            }
            let skip = matches!(s.kind, ScopeKind::Class(_)) && scope != at.scope;
            if skip || !s.bound.contains_key(name) {
                inline &= s.kind == ScopeKind::Inline;
                scope = s.parent;
                continue;
            }
            if self.is_tested(name, at.scope) {
                if !inline {
                    let v = self.held(r, name, scope, inline, at, pos);
                    return self.off(v, |v| PyValue::Except(v, Vec::new()));
                }
                // Given its value after the last test.
                let bindings = &self.scopes[scope as usize].bound[name];
                let fresh = self
                    .reaching(bindings, at.block, pos, true)
                    .is_some_and(|b| !self.is_tested_since(name, at.scope, b.at, pos));
                return self.tested(r, name, scope, (at, pos), fresh, |w, r| {
                    w.held(r, name, scope, inline, at, pos)
                });
            }
            return self.held(r, name, scope, inline, at, pos);
        }
        PY_NONE
    }

    /// What the module's own code before `pos` gave a name that only holds
    /// values.
    fn here(&mut self, r: &mut Reader, name: &'t str, at: At, pos: u32) -> Option<u32> {
        let bound = self.scopes[0].bound.get(name)?;
        let is_value =
            |b: &Binding| matches!(b.to, To::Unknown | To::From(..) | To::Augmented(_));
        if !(2..=MAX_BINDINGS).contains(&bound.len()) || !bound.iter().all(is_value) {
            return None;
        }
        let v = self.held(r, name, 0, true, at, pos);
        match self.out.values.get(v as usize) {
            // Functions may have added to it.
            None | Some(PyValue::Many(..) | PyValue::Dict(..)) => None,
            _ => Some(v),
        }
    }

    /// What a tested name or attribute is: what the tests before `pos` tell,
    /// or `else_` without the classes they ruled out. `fresh`: it was given
    /// its value after them.
    fn tested(
        &mut self,
        r: &mut Reader,
        path: &'t str,
        scope: u32,
        (at, pos): (At, u32),
        fresh: bool,
        else_: impl FnOnce(&mut Self, &mut Reader) -> u32,
    ) -> u32 {
        match self.told(r, path, scope, at, pos) {
            Ok(v) => {
                self.checked.insert(pos);
                v
            }
            Err(mut not) => {
                if fresh && not.is_empty() {
                    not.push(PY_NONE);
                }
                let v = else_(self, r);
                self.off(v, |v| PyValue::Except(v, not))
            }
        }
    }

    /// What a name `scope` binds is where it is read.
    fn held(
        &mut self,
        r: &mut Reader,
        name: &'t str,
        scope: u32,
        inline: bool,
        at: At,
        pos: u32,
    ) -> u32 {
        let bindings = &self.scopes[scope as usize].bound[name];
        let one = match inline {
            true => self.reaching(bindings, at.block, pos, true),
            false => None,
        };
        // A function in this one may give it another.
        let elsewhere = |b: &Binding| self.holder(b.scope) != self.holder(scope);
        if let Some(b) = one
            && !(scope != 0 && bindings.iter().take(MAX_BINDINGS).any(elsewhere))
        {
            let b = b.clone();
            let v = self.bound_to(r, &b);
            return match self.declared(name, scope).filter(|d| *d != v) {
                Some(declared) if v != PY_NONE && !self.is_null(v) => {
                    self.put(PyValue::Given(declared, v))
                }
                _ => v,
            };
        }
        if bindings.len() > MAX_BINDINGS {
            return PY_NONE;
        }
        let mut bindings = bindings.clone();
        if inline || scope != 0 {
            let all = bindings.clone();
            bindings.retain(|b| {
                // What is given it after a function in this one is there by
                // the time that runs.
                !inline && b.at > pos
                    || self.reaches(b, &all, (scope, name), at.block, pos)
            });
        }
        let declared = self.declared(name, scope);
        let mut any = Vec::with_capacity(bindings.len());
        let mut augmented = false;
        for b in &bindings {
            if matches!(b.to, To::Augmented(_)) {
                augmented = true;
                continue;
            }
            let cut = r.cut;
            match self.bound_to(r, b) {
                // By way of itself: what the others give it.
                PY_NONE if r.cut != cut => {}
                PY_NONE => any.push(match (declared, inline) {
                    (Some(declared), _) => self.put(PyValue::Given(declared, PY_NONE)),
                    (_, true) => self.skipped((scope, name), b, at.block, pos),
                    (_, false) => PY_NONE,
                }),
                v if self.is_null(v) => {}
                v => any.push(match declared.filter(|d| *d != v) {
                    Some(declared) => self.put(PyValue::Given(declared, v)),
                    None => v,
                }),
            }
        }
        if any.iter().all(|v| *v == PY_NONE) {
            return PY_NONE;
        }
        any.dedup();
        let v = match any.as_slice() {
            [one] => *one,
            _ => self.put(PyValue::Either(any)),
        };
        match augmented {
            true => self.put(PyValue::Augmented(v)),
            false => v,
        }
    }

    /// The type a parameter is declared with, which it keeps.
    fn declared(&mut self, name: &str, scope: u32) -> Option<u32> {
        // They are in order.
        let ty = match &self.scopes[scope as usize].bound[name].first()?.to {
            To::Written(t) => t.clone(),
            _ => return None,
        };
        Some(self.put(PyValue::Of(ty)))
    }

    /// What `b` is at `pos` where an `if` told its class and gave the name
    /// another value otherwise: `if not isinstance(x, A): x = A(x)`.
    fn skipped(
        &mut self,
        name: (u32, &'t str),
        b: &Binding<'t>,
        block: u32,
        pos: u32,
    ) -> u32 {
        let of =
            self.skips.get(&name).into_iter().flatten().find(|s| {
                b.at <= s.start && s.end <= pos && self.is_within(block, s.block)
            });
        let Some((class, scope)) = of.map(|s| (s.class, s.scope)) else {
            return PY_NONE;
        };
        match self.classes(class, scope) {
            PyType::Unknown => PY_NONE,
            ty => self.put(PyValue::Of(ty)),
        }
    }

    /// The class an `isinstance` names, or its classes.
    fn classes(&self, class: Node<'t>, scope: u32) -> PyType {
        match class.kind() {
            "tuple" => {
                let mut c = class.walk();
                let of = class.named_children(&mut c);
                PyType::Union(of.map(|n| self.annotation(n, scope)).collect())
            }
            _ => self.annotation(class, scope),
        }
    }

    fn is_within(&self, mut block: u32, of: u32) -> bool {
        while block != PY_NONE {
            if block == of {
                return true;
            }
            block = self.blocks[block as usize].parent;
        }
        false
    }

    /// Whether what `b` gives a name may still be there at `pos`, in `block`.
    /// `all`: the bindings of the name in its scope, in order.
    fn reaches(
        &self,
        b: &Binding<'t>,
        all: &[Binding<'t>],
        name: (u32, &'t str),
        block: u32,
        pos: u32,
    ) -> bool {
        // `f(x) for x in xs`
        if self.scopes[name.0 as usize].kind == ScopeKind::Inline {
            return true;
        }
        // By another function, at some time after it is defined.
        if self.holder(b.scope) != self.holder(name.0) {
            let mut around = block;
            while name.0 != 0 && b.at > pos && around != PY_NONE {
                let of = &self.blocks[around as usize];
                if of.repeats && b.at < of.end {
                    return true;
                }
                around = of.parent;
            }
            return name.0 == 0 || b.at <= pos;
        }
        let mut finally = false;
        let mut around = block;
        while around != PY_NONE {
            finally |= self.blocks[around as usize].finally;
            around = self.blocks[around as usize].parent;
        }
        // From the binding out to what holds the read too.
        let (mut from, mut below, mut left) = (b.block, PY_NONE, false);
        while from != PY_NONE && !self.is_within(block, from) {
            let of = &self.blocks[from as usize];
            if of.returns && !finally {
                return false;
            }
            // `continue` and `break` skip the rest of the loop, not what
            // follows it.
            left = (left || of.skips) && !of.repeats;
            below = from;
            from = of.parent;
        }
        let mut to = block;
        while to != from && self.blocks[to as usize].parent != from {
            to = self.blocks[to as usize].parent;
        }
        let other = below != PY_NONE && to != from && to != below && {
            let (a, b) = (&self.blocks[below as usize], &self.blocks[to as usize]);
            a.choice != 0 && a.choice == b.choice
        };
        let joins = self.joins.get(&name).map_or(&[][..], Vec::as_slice);
        let before = joins.partition_point(|j| j.end <= pos);
        // Whether another value is given between `after` and the read.
        let again = |after: u32| {
            let given = |at: u32, of: u32| after < at && self.is_within(block, of);
            all.iter().any(|d| d.at <= pos && given(d.at, d.block))
                || joins[..before]
                    .iter()
                    .rev()
                    .take(MAX_JOINS)
                    .any(|j| given(j.start + 1, j.block))
        };
        if b.at <= pos && !other && (!left || finally) && !again(b.at) {
            return true;
        }
        // Around a loop that holds both.
        let mut around = from;
        while around != PY_NONE {
            let of = &self.blocks[around as usize];
            if of.repeats && !again(of.start.saturating_sub(1)) {
                return true;
            }
            around = of.parent;
        }
        false
    }

    /// The one binding a read at `pos` sees, where only one can be. They
    /// are in order. `all`: also of those a loop ends with.
    fn reaching<'b>(
        &self,
        bindings: &'b [Binding<'t>],
        block: u32,
        pos: u32,
        all: bool,
    ) -> Option<&'b Binding<'t>> {
        let next = bindings.partition_point(|b| b.at <= pos);
        let last = bindings.get(next.checked_sub(1)?)?;
        let within = &self.blocks[last.block as usize];
        if !(within.start <= pos && pos < within.end) {
            return None;
        }
        // A loop that begins after it may come back with another.
        let mut end = 0;
        let mut at = block;
        while at != PY_NONE && at != last.block {
            let b = &self.blocks[at as usize];
            if b.repeats {
                end = b.end;
            }
            at = b.parent;
        }
        bindings
            .get(next)
            .is_none_or(|b| b.at > end || !all && b.at == end)
            .then_some(last)
    }

    fn read(&mut self, r: &mut Reader, n: Node<'t>, at: At) -> u32 {
        if let Some(v) = r.memo.get(&n.id()) {
            return *v;
        }
        // A name bound by what it is read in.
        if r.depth >= MAX_DEPTH || !r.open.insert(n.id()) {
            r.cut += 1;
            return PY_NONE;
        }
        if r.depth == 0 {
            r.again = 0;
        }
        let cut = r.cut;
        r.depth += 1;
        let v = self.expression(r, n, at);
        r.depth -= 1;
        r.open.remove(&n.id());
        // What came upon a value being read may be more, read by itself.
        if v == PY_NONE && r.cut != cut && r.depth > 0 && r.again < MAX_AGAIN {
            r.again += 1;
        } else {
            r.memo.insert(n.id(), v);
        }
        v
    }

    fn literal(&mut self, name: &str) -> u32 {
        self.put(PyValue::Literal(name.to_string()))
    }

    fn expression(&mut self, r: &mut Reader, n: Node<'t>, at: At) -> u32 {
        let field = |f: &str| n.child_by_field_name(f);
        match n.kind() {
            "identifier" => self.name(r, self.text(n), at, n.start_byte() as u32),
            "none" => self.put(PyValue::Null),
            "string" | "concatenated_string" => {
                let bytes = self.text(n).starts_with(['b', 'B']);
                self.literal(if bytes { "bytes" } else { "str" })
            }
            "integer" => self.literal("int"),
            "float" => self.literal("float"),
            "true" | "false" | "comparison_operator" | "not_operator" => {
                self.literal("bool")
            }
            "parenthesized_expression" => match n.named_child(0) {
                Some(e) => self.read(r, e, at),
                None => PY_NONE,
            },
            "named_expression" => match field("value") {
                Some(e) => self.read(r, e, at),
                None => PY_NONE,
            },
            "attribute" => {
                let (Some(on), Some(name)) = (field("object"), field("attribute")) else {
                    return PY_NONE;
                };
                let name = self.text(name).to_string();
                if self.is_narrowed(n, at) {
                    if !self.is_path(n) {
                        return PY_NONE;
                    }
                    let path = self.text(n);
                    let scope = self.binder(path.split('.').next().unwrap_or(path), at);
                    let pos = n.start_byte() as u32;
                    return self.tested(r, path, scope, (at, pos), false, |w, r| {
                        let on = w.read(r, on, at);
                        let v = w.off(on, |on| PyValue::Member(on, name));
                        w.given(r, n, at, v)
                    });
                }
                let on = self.read(r, on, at);
                let v = self.off(on, |on| PyValue::Member(on, name));
                self.given(r, n, at, v)
            }
            "call" => self.call(r, n, at),
            "subscript" => {
                let Some(on) = field("value") else {
                    return PY_NONE;
                };
                let on = self.read(r, on, at);
                let mut c = n.walk();
                let mut keys = n.children_by_field_name("subscript", &mut c);
                let (key, more) = (keys.next(), keys.next().is_some());
                match key {
                    Some(k) if k.kind() == "slice" && !more => {
                        self.off(on, PyValue::Slice)
                    }
                    Some(k) => {
                        let i = self.text(k).parse().ok().filter(|_| !more);
                        self.off(on, |on| PyValue::Index(on, i))
                    }
                    None => PY_NONE,
                }
            }
            "await" => match n.named_child(0) {
                Some(e) => {
                    let v = self.read(r, e, at);
                    self.off(v, PyValue::Await)
                }
                None => PY_NONE,
            },
            "conditional_expression" => {
                let (Some(a), Some(b)) = (n.named_child(0), n.named_child(2)) else {
                    return PY_NONE;
                };
                self.either(r, a, b, at)
            }
            "boolean_operator" => {
                let (Some(a), Some(b)) = (field("left"), field("right")) else {
                    return PY_NONE;
                };
                match field("operator").is_some_and(|o| o.kind() == "or") {
                    true => self.either(r, a, b, at),
                    false => self.read(r, b, at),
                }
            }
            "binary_operator" => {
                let (Some(a), Some(o)) = (field("left"), field("operator")) else {
                    return PY_NONE;
                };
                match matches!(a.kind(), "string" | "concatenated_string")
                    && matches!(o.kind(), "%" | "*")
                {
                    true => self.literal("str"),
                    false => PY_NONE,
                }
            }
            "list" | "set" => {
                let of = self.elements(r, n, at);
                self.put(PyValue::Many(n.kind().to_string(), of))
            }
            "tuple" | "expression_list" => {
                if n.named_child_count() > MAX_ARGS {
                    return self.put(PyValue::Many("tuple".into(), PY_NONE));
                }
                let mut c = n.walk();
                let mut parts = Vec::new();
                for e in n.named_children(&mut c) {
                    if e.kind() == "list_splat" {
                        return self.put(PyValue::Many("tuple".into(), PY_NONE));
                    }
                    parts.push(self.read(r, e, at));
                }
                self.put(PyValue::Tuple(parts))
            }
            "dictionary" => {
                let of = self.elements(r, n, at);
                let key = self.pair_key(n);
                self.put(PyValue::Dict(key, of))
            }
            "list_comprehension"
            | "set_comprehension"
            | "generator_expression"
            | "dictionary_comprehension" => {
                let Some(own) = self.comprehensions.get(&n.id()).copied() else {
                    return PY_NONE;
                };
                let Some(body) = field("body") else {
                    return PY_NONE;
                };
                let at = At {
                    scope: own,
                    block: self.scopes[own as usize].block,
                };
                if body.kind() == "pair" {
                    let (Some(k), Some(v)) = (
                        body.child_by_field_name("key"),
                        body.child_by_field_name("value"),
                    ) else {
                        return PY_NONE;
                    };
                    let (k, v) = (self.read(r, k, at), self.read(r, v, at));
                    return self.put(PyValue::Dict(k, v));
                }
                let of = self.read(r, body, at);
                let kind = match n.kind() {
                    "list_comprehension" => "list",
                    "set_comprehension" => "set",
                    _ => "iterator",
                };
                self.put(PyValue::Many(kind.into(), of))
            }
            _ => PY_NONE,
        }
    }

    /// The scope that binds a name read in `at`.
    fn binder(&self, name: &str, at: At) -> u32 {
        let mut scope = at.scope;
        while scope != 0 {
            let s = &self.scopes[scope as usize];
            if s.global.contains(name) {
                return 0;
            }
            if s.bound.contains_key(name)
                && (scope == at.scope || !matches!(s.kind, ScopeKind::Class(_)))
            {
                return scope;
            }
            scope = s.parent;
        }
        0
    }

    /// Whether the function tests what class this attribute is of.
    fn is_narrowed(&self, n: Node, at: At) -> bool {
        if n.end_byte() - n.start_byte() > MAX_NARROWED {
            return false;
        }
        self.is_tested(self.text(n), at.scope)
    }

    fn is_tested(&self, text: &str, mut scope: u32) -> bool {
        while scope != PY_NONE {
            let s = &self.scopes[scope as usize];
            if !s.narrowed.is_empty() && s.narrowed.contains_key(text) {
                return true;
            }
            scope = s.parent;
        }
        false
    }

    fn is_tested_since(&self, name: &str, mut scope: u32, from: u32, to: u32) -> bool {
        while scope != PY_NONE {
            let s = &self.scopes[scope as usize];
            let mut at = s.narrowed.get(name).into_iter().flatten();
            if at.any(|at| from <= *at && *at < to) {
                return true;
            }
            scope = s.parent;
        }
        false
    }

    fn either(&mut self, r: &mut Reader, a: Node<'t>, b: Node<'t>, at: At) -> u32 {
        // `xs or []` has no elements but those of `xs`.
        if is_empty(b) {
            return self.read(r, a, at);
        }
        if is_empty(a) {
            return self.read(r, b, at);
        }
        let (a, b) = (self.read(r, a, at), self.read(r, b, at));
        match (self.is_null(a), self.is_null(b)) {
            (true, _) => b,
            (_, true) => a,
            _ if a == PY_NONE && b == PY_NONE => PY_NONE,
            _ => self.put(PyValue::Either(vec![a, b])),
        }
    }

    /// What every element, or every value of a dictionary, is.
    fn elements(&mut self, r: &mut Reader, n: Node<'t>, at: At) -> u32 {
        if n.named_child_count() > MAX_ARGS {
            return PY_NONE;
        }
        let mut c = n.walk();
        let mut of = Vec::new();
        for e in n.named_children(&mut c) {
            let e = match e.kind() {
                "pair" => match e.child_by_field_name("value") {
                    Some(v) => v,
                    None => return PY_NONE,
                },
                "comment" => continue,
                "list_splat" => match e.named_child(0) {
                    Some(v) => match self.read(r, v, at) {
                        PY_NONE => return PY_NONE,
                        v => {
                            of.push(self.put(PyValue::Element(v)));
                            continue;
                        }
                    },
                    None => return PY_NONE,
                },
                _ => e,
            };
            match self.read(r, e, at) {
                PY_NONE => return PY_NONE,
                v => of.push(v),
            }
        }
        match of.as_slice() {
            [] => PY_NONE,
            [one] => *one,
            _ => self.put(PyValue::Either(of)),
        }
    }

    fn pair_key(&mut self, n: Node<'t>) -> u32 {
        let mut c = n.walk();
        let strings = n.named_child_count() > 0
            && n.named_children(&mut c).all(|p| {
                p.child_by_field_name("key")
                    .is_some_and(|k| k.kind() == "string")
            });
        match strings {
            true => self.literal("str"),
            false => PY_NONE,
        }
    }

    fn call(&mut self, r: &mut Reader, n: Node<'t>, at: At) -> u32 {
        let (Some(f), Some(args)) = (
            n.child_by_field_name("function"),
            n.child_by_field_name("arguments"),
        ) else {
            return PY_NONE;
        };
        if f.kind() == "identifier" && self.text(f) == "super" {
            let mut scope = at.scope;
            while scope != PY_NONE {
                let s = &self.scopes[scope as usize];
                if let ScopeKind::Class(c) = s.kind {
                    return self.put(PyValue::Super(c));
                }
                scope = s.parent;
            }
            return PY_NONE;
        }
        let last = match f.kind() {
            "attribute" => f.child_by_field_name("attribute"),
            _ => Some(f),
        };
        if last.is_some_and(|l| self.text(l) == "cast")
            && args.named_child_count() == 2
            && let Some(ty) = args.named_child(0)
        {
            let ty = self.annotation(ty, at.scope);
            return self.put(PyValue::Of(ty));
        }
        // `Box[A]()`, or a call of what a dictionary holds.
        let made = match f.kind() {
            "subscript"
                if f.child_by_field_name("value")
                    .is_some_and(|v| self.is_path(v)) =>
            {
                self.annotation(f, at.scope)
            }
            _ => PyType::Unknown,
        };
        let callee = self.read(r, f, at);
        if callee == PY_NONE && made == PyType::Unknown {
            return PY_NONE;
        }
        // `d.get(k, [])` gives nothing but what `d` holds.
        let defaults = matches!(f.kind(), "attribute")
            && last.is_some_and(|l| matches!(self.text(l), "get" | "pop" | "setdefault"));
        let mut given = Vec::new();
        if args.kind() != "argument_list" {
            given.push(self.read(r, args, at));
        } else {
            let mut c = args.walk();
            for a in args.named_children(&mut c) {
                if given.len() >= MAX_ARGS {
                    given.push(PY_NONE);
                    break;
                }
                given.push(match a.kind() {
                    "comment" => continue,
                    "keyword_argument" => match a.child_by_field_name("value") {
                        Some(v) => self.read(r, v, at),
                        None => PY_NONE,
                    },
                    _ if defaults && is_empty(a) => self.put(PyValue::Null),
                    _ => self.read(r, a, at),
                });
            }
        }
        let v = self.put(PyValue::Call(callee, given));
        match made {
            PyType::Unknown => v,
            ty => self.put(PyValue::Made(ty, v)),
        }
    }
}

struct Reader {
    /// What each expression was read as.
    memo: HashMap<usize, u32>,
    /// Those being read.
    open: HashSet<usize>,
    depth: u32,
    /// How often one of those was read again, and how many values were not
    /// kept for it.
    cut: usize,
    again: usize,
}

/// Whether nothing after the statements of `body` runs next.
fn leaves(body: Node) -> bool {
    last_statement(body).is_some_and(leaves_with)
}

fn leaves_with(last: Node) -> bool {
    matches!(
        last.kind(),
        "return_statement" | "raise_statement" | "continue_statement" | "break_statement"
    )
}

fn last_statement(body: Node<'_>) -> Option<Node<'_>> {
    let mut c = body.walk();
    let all = body.named_children(&mut c);
    all.filter(|n| n.kind() != "comment").last()
}

/// `[]`, `{}` or `()`
fn is_empty(n: Node) -> bool {
    matches!(n.kind(), "list" | "dictionary" | "tuple") && n.named_child_count() == 0
}

/// Whether a `case` takes every value of the class it names.
fn takes_all(p: Node) -> bool {
    match p.kind() {
        "case_pattern" | "as_pattern" => p.named_child(0).is_some_and(takes_all),
        "class_pattern" => p.named_child_count() == 1,
        "union_pattern" => {
            let mut c = p.walk();
            p.named_children(&mut c).all(takes_all)
        }
        "none" => true,
        _ => false,
    }
}

/// Marks the type parameters `ty` names: `'T`.
fn parameters(ty: &mut PyType, params: &[&str]) {
    match ty {
        PyType::Named(name, args) => {
            if params.contains(&name.as_str()) {
                name.insert(0, '\'');
            }
            for a in args {
                parameters(a, params);
            }
        }
        PyType::Union(of) | PyType::List(of) => {
            for a in of {
                parameters(a, params);
            }
        }
        PyType::Unknown | PyType::Null | PyType::Ellipsis => {}
    }
}

fn unread<'t>(scope: u32, block: u32) -> Binding<'t> {
    Binding {
        at: 0,
        block,
        scope,
        to: To::Unknown,
    }
}

/// Whether each `return` of a function gives its first parameter.
fn returns_only_first(body: Node, src: &[u8], f: Node) -> bool {
    let text = |n: Node| std::str::from_utf8(&src[n.byte_range()]).unwrap_or("");
    let Some(first) = f
        .child_by_field_name("parameters")
        .and_then(|p| p.named_child(0))
    else {
        return false;
    };
    let mut found = false;
    let mut open = vec![body];
    while let Some(n) = open.pop() {
        match n.kind() {
            "function_definition" | "class_definition" | "lambda" => continue,
            "return_statement" => {
                if n.named_child(0).is_none_or(|v| text(v) != text(first)) {
                    return false;
                }
                found = true;
            }
            _ => {
                let mut c = n.walk();
                open.extend(n.named_children(&mut c));
            }
        }
    }
    found
}

/// Reads an annotation, quoted or not.
fn parse_type(text: &str, depth: u32) -> PyType {
    let mut p = TypeParser {
        text: text.as_bytes(),
        at: 0,
    };
    let ty = p.union(depth);
    p.space();
    match p.at == p.text.len() {
        true => ty,
        false => PyType::Unknown,
    }
}

struct TypeParser<'a> {
    text: &'a [u8],
    at: usize,
}

impl TypeParser<'_> {
    fn space(&mut self) {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
    }

    fn eat(&mut self, c: u8) -> bool {
        self.space();
        let found = self.text.get(self.at) == Some(&c);
        self.at += usize::from(found);
        found
    }

    fn union(&mut self, depth: u32) -> PyType {
        if depth > TYPE_DEPTH {
            self.at = self.text.len() + 1;
            return PyType::Unknown;
        }
        let first = self.one(depth);
        if !self.eat(b'|') {
            return first;
        }
        let mut of = vec![first, self.one(depth)];
        while self.eat(b'|') {
            of.push(self.one(depth));
        }
        PyType::Union(of)
    }

    /// Up to `]`.
    fn list(&mut self, depth: u32) -> Vec<PyType> {
        let mut out = Vec::new();
        while !self.eat(b']') {
            let before = self.at;
            out.push(self.union(depth + 1));
            if !self.eat(b',') && !self.eat(b']') || self.at == before {
                self.at = self.text.len() + 1;
                return out;
            } else if self.text.get(self.at - 1) == Some(&b']') {
                return out;
            }
        }
        out
    }

    fn one(&mut self, depth: u32) -> PyType {
        self.space();
        let rest = self.text.get(self.at..).unwrap_or(b"");
        match rest.first() {
            Some(q @ (b'"' | b'\'')) => {
                let Some(end) = rest[1..].iter().position(|c| c == q) else {
                    self.at = self.text.len() + 1;
                    return PyType::Unknown;
                };
                self.at += end + 2;
                let inner = std::str::from_utf8(&rest[1..=end]).unwrap_or("");
                parse_type(inner, depth + 1)
            }
            Some(b'[') => {
                self.at += 1;
                PyType::List(self.list(depth))
            }
            Some(b'(') => {
                self.at += 1;
                let ty = self.union(depth + 1);
                match self.eat(b')') {
                    true => ty,
                    false => PyType::Unknown,
                }
            }
            Some(b'.') if rest.starts_with(b"...") => {
                self.at += 3;
                PyType::Ellipsis
            }
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' || *c >= 0x80 => {
                let end = rest
                    .iter()
                    .position(|c| {
                        !(c.is_ascii_alphanumeric()
                            || matches!(c, b'_' | b'.')
                            || *c >= 0x80)
                    })
                    .unwrap_or(rest.len());
                self.at += end;
                let name = std::str::from_utf8(&rest[..end]).unwrap_or("");
                if name == "None" {
                    return PyType::Null;
                }
                let args = match self.eat(b'[') {
                    true => self.list(depth),
                    false => Vec::new(),
                };
                PyType::Named(name.to_string(), args)
            }
            _ => {
                self.at = self.text.len() + 1;
                PyType::Unknown
            }
        }
    }
}

/// Whether a call of `name` may tell what class its first argument is of:
/// `isinstance`, `hasattr`, `inspect.isclass`, a `TypeGuard` named so.
fn tells_a_class(name: &str) -> bool {
    let name = name.rsplit('.').next().unwrap_or(name);
    matches!(name, "callable" | "hasattr" | "type")
        || name.trim_start_matches('_').starts_with("is")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_are_read_as_written() {
        let named = |n: &str, a: Vec<PyType>| PyType::Named(n.into(), a);
        let a = || named("A", vec![]);
        assert_eq!(parse_type("A", 0), a());
        assert_eq!(parse_type("'A'", 0), a());
        assert_eq!(parse_type("list[ A , ]", 0), named("list", vec![a()]));
        assert_eq!(
            parse_type("\"dict[str, 'A']\" | None", 0),
            PyType::Union(vec![
                named("dict", vec![named("str", vec![]), a()]),
                PyType::Null
            ])
        );
        assert_eq!(
            parse_type("tuple[A, ...]", 0),
            named("tuple", vec![a(), PyType::Ellipsis])
        );
        assert_eq!(
            parse_type("Callable[[A], m.B]", 0),
            named(
                "Callable",
                vec![PyType::List(vec![a()]), named("m.B", vec![])]
            )
        );
        for bad in ["", "A B", "f(x)", "list[A", "A]", "[", "1", "\"", "A |"] {
            assert_eq!(parse_type(bad, 0), PyType::Unknown, "{bad}");
        }
        let deep = format!("{}A{}", "list[".repeat(5000), "]".repeat(5000));
        assert_eq!(parse_type(&deep, 0), PyType::Unknown);
    }
}
