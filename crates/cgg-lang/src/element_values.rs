//! Dart and Swift: the types a file declares and the values it reads out of
//! collections, in [`ElFacts`].
//!
//! `for (final x in b.items) x.run()`, `xs[0].run()`, `xs.first?.run()` and
//! `xs.forEach { $0.run() }` are typed by the declarations they are read
//! through. This walk visits each node once, with the scopes around it, and
//! records every value by the ones it is read off;
//! `cgg_resolve::element_values` follows them to the declarations.

use std::collections::HashMap;

use cgg_core::elements::{EL_NONE, ElDecl, ElFacts, ElSite, ElType, ElValue};
use cgg_core::stdlib::element_types::may_hand_out;
use tree_sitter::{Node, Tree};

mod dart;
mod swift;
mod types;

pub(crate) use types::parse;
pub use types::{Parameter, parameters};

/// Elements recorded of one literal.
const MAX_ELEMENTS: usize = 16;

/// The facts of a Dart (`dart` true) or Swift file; `None` where it declares
/// nothing and calls nothing on such a value.
pub(crate) fn collect(dart: bool, tree: &Tree, src: &[u8]) -> Option<ElFacts> {
    let mut w = Walker {
        src,
        lang: if dart { "dart" } else { "swift" },
        values: Vec::new(),
        taken: Vec::new(),
        out: ElFacts::default(),
        locals: HashMap::new(),
        undo: Vec::new(),
        types: Vec::new(),
        decl: EL_NONE,
        path: Vec::new(),
        returns: Vec::new(),
        calls: HashMap::new(),
        head: None,
        tail: None,
        cascade: EL_NONE,
        seconds: Vec::new(),
        in_function: 0,
    };
    if dart {
        w.dart_file(tree.root_node());
    } else {
        w.swift_file(tree.root_node());
    }
    w.finish()
}

/// An [`ElValue`] while the file is walked, by borrowed names.
enum Value<'a> {
    Name(&'a str, u32),
    Member(u32, &'a str),
    Other(ElValue),
}

/// Calls `f` with the place of each value `v` is read off.
fn operands(v: &mut ElValue, mut f: impl FnMut(&mut u32)) {
    match v {
        ElValue::Of(..) | ElValue::Given(..) | ElValue::Name(..) | ElValue::This(_) => {}
        ElValue::Member(a, _)
        | ElValue::Index(a, _)
        | ElValue::Element(a, _)
        | ElValue::Part(a, _)
        | ElValue::Await(a)
        | ElValue::Applied(a, ..)
        | ElValue::Unwrap(a)
        | ElValue::Spread(a)
        | ElValue::Param(a, ..)
        | ElValue::Argument(a, ..) => f(a),
        ElValue::Either(a, b) | ElValue::Dict(a, b) => {
            f(a);
            f(b);
        }
        ElValue::Call(a, b, c, _) => {
            f(a);
            f(b);
            f(c);
        }
        ElValue::List(parts, _) => parts.iter_mut().for_each(f),
        ElValue::Tuple(parts) => parts.iter_mut().for_each(|(_, v)| f(v)),
    }
}

struct Walker<'a> {
    src: &'a [u8],
    lang: &'static str,
    values: Vec<Value<'a>>,
    /// Whether each value may have been taken out of a collection.
    taken: Vec<bool>,
    out: ElFacts,
    /// What each name in scope holds, and what leaving a scope puts back.
    locals: HashMap<&'a str, u32>,
    undo: Vec<(&'a str, Option<u32>)>,
    /// The type parameters in scope, innermost last, each with what a value
    /// of it can be used as.
    types: Vec<(String, ElType)>,
    /// The type declaration around the node, and the names of all of them.
    decl: u32,
    path: Vec<String>,
    /// What each function around the node gives back: nothing yet, one
    /// value, or several.
    returns: Vec<Option<u32>>,
    /// How many calls of a name were read at each start byte.
    calls: HashMap<(u32, &'a str), u32>,
    /// Dart: the arrow closure whose body the chain being read goes on with
    /// (the grammar reads `(x) => x.run()` as `((x) => x).run()`), and the
    /// end of that body with its value.
    head: Option<usize>,
    tail: Option<(usize, u32)>,
    /// Dart: what the cascade sections being read are called on.
    cascade: u32,
    /// Swift: where the file writes `$1`.
    seconds: Vec<u32>,
    in_function: u32,
}

/// Where a scope started.
struct Mark(usize, usize);

impl<'a> Walker<'a> {
    fn finish(mut self) -> Option<ElFacts> {
        let mut used = vec![false; self.values.len()];
        for s in &self.out.sites {
            used[s.on as usize] = true;
        }
        for s in &self.out.shorthands {
            used[s.of as usize] = true;
        }
        for i in (0..used.len()).rev() {
            if !used[i] {
                continue;
            }
            let mut mark = |v: &mut u32| {
                if *v != EL_NONE {
                    used[*v as usize] = true;
                }
            };
            match &mut self.values[i] {
                Value::Name(..) => {}
                Value::Member(on, _) => mark(on),
                Value::Other(v) => operands(v, mark),
            }
        }
        let mut at = vec![EL_NONE; used.len()];
        let kept = at.iter_mut().zip(&used).filter(|(_, used)| **used);
        for (n, (to, _)) in (0..).zip(kept) {
            *to = n;
        }
        let moved = |v: &mut u32| {
            if *v != EL_NONE {
                *v = at[*v as usize];
            }
        };
        let values = std::mem::take(&mut self.values).into_iter().zip(&used);
        self.out.values = values
            .filter(|(_, used)| **used)
            .map(|(v, _)| {
                let mut v = match v {
                    Value::Name(n, d) => ElValue::Name(n.to_string(), d),
                    Value::Member(on, n) => ElValue::Member(on, n.to_string()),
                    Value::Other(v) => v,
                };
                operands(&mut v, moved);
                v
            })
            .collect();
        for s in &mut self.out.sites {
            moved(&mut s.on);
        }
        for s in &mut self.out.shorthands {
            moved(&mut s.of);
        }
        let o = &self.out;
        let empty = o.sites.is_empty()
            && o.shorthands.is_empty()
            && o.decls.is_empty()
            && o.aliases.is_empty()
            && o.applications.is_empty()
            && o.globals.is_empty();
        (!empty).then_some(self.out)
    }

    fn text(&self, n: Node) -> &'a str {
        let src = self.src;
        std::str::from_utf8(&src[n.byte_range()])
            .unwrap_or("")
            .trim()
    }

    // ---- values ----

    fn put(&mut self, v: Value<'a>, taken: bool) -> u32 {
        self.values.push(v);
        self.taken.push(taken);
        (self.values.len() - 1) as u32
    }

    fn push(&mut self, v: ElValue) -> u32 {
        let mut taken = matches!(
            v,
            ElValue::Index(..)
                | ElValue::Element(..)
                | ElValue::Param(..)
                | ElValue::Part(..)
                | ElValue::Given(..)
                | ElValue::Await(_)
        );
        let mut v = v;
        operands(&mut v, |o| {
            taken |= *o != EL_NONE && self.taken[*o as usize];
        });
        let taken = taken
            && !matches!(v, ElValue::List(..) | ElValue::Dict(..) | ElValue::Tuple(_));
        self.put(Value::Other(v), taken)
    }

    /// A value read off `on`, when that is one.
    fn off(&mut self, on: u32, v: ElValue) -> u32 {
        if on == EL_NONE { on } else { self.push(v) }
    }

    fn of(&mut self, ty: ElType) -> u32 {
        if ty == ElType::Unknown {
            EL_NONE
        } else {
            self.push(ElValue::Of(ty, self.decl))
        }
    }

    /// [`Self::of`], for a variable a pattern or a closure declares.
    fn given(&mut self, ty: ElType) -> u32 {
        if ty == ElType::Unknown {
            EL_NONE
        } else {
            self.push(ElValue::Given(ty, self.decl))
        }
    }

    fn member(&mut self, on: u32, name: &'a str) -> u32 {
        if on == EL_NONE || name.is_empty() {
            return EL_NONE;
        }
        let taken = self.taken[on as usize]
            || may_hand_out(self.lang, name)
            || name.starts_with('$');
        self.put(Value::Member(on, name), taken)
    }

    /// [`Self::member`], which a pattern binds to a name.
    fn part(&mut self, on: u32, name: &'a str) -> u32 {
        let v = self.member(on, name);
        if v != EL_NONE {
            self.taken[v as usize] = true;
        }
        v
    }

    /// What the name `name` is here.
    fn name(&mut self, name: &'a str) -> u32 {
        match self.locals.get(name) {
            Some(v) => *v,
            None if name.is_empty() => EL_NONE,
            // `first` in a type that is a collection.
            None => {
                let taken = self.decl != EL_NONE && may_hand_out(self.lang, name);
                self.put(Value::Name(name, self.decl), taken)
            }
        }
    }

    fn this(&mut self) -> u32 {
        if self.decl == EL_NONE {
            return EL_NONE;
        }
        self.push(ElValue::This(self.decl))
    }

    fn either(&mut self, a: u32, b: u32) -> u32 {
        match (a, b) {
            (EL_NONE, _) | (_, EL_NONE) => EL_NONE,
            _ if a == b => a,
            _ => self.push(ElValue::Either(a, b)),
        }
    }

    /// Notes the call of `name` on the value `on` that starts at `start`.
    fn site(&mut self, start: usize, name: &'a str, on: u32) {
        let count = self.calls.entry((start as u32, name)).or_insert(0);
        let inner = *count;
        *count += 1;
        if on != EL_NONE {
            self.out.sites.push(ElSite {
                site_byte: start as u32,
                name: name.to_string(),
                inner,
                on,
                element: self.taken[on as usize],
            });
        }
    }

    /// The value the function being left gives back.
    fn give_back(&mut self, v: u32) {
        if let Some(r) = self.returns.last_mut() {
            *r = Some(match *r {
                None => v,
                Some(was) if was == v => v,
                Some(_) => EL_NONE,
            });
        }
    }

    // ---- scopes ----

    fn bind(&mut self, name: &'a str, v: u32) {
        if name.is_empty() || name == "_" {
            return;
        }
        let was = self.locals.insert(name, v);
        self.undo.push((name, was));
    }

    fn enter(&self) -> Mark {
        Mark(self.undo.len(), self.types.len())
    }

    fn leave(&mut self, mark: Mark) {
        self.unbind(&mark);
        self.types.truncate(mark.1);
    }

    fn unbind(&mut self, mark: &Mark) {
        while self.undo.len() > mark.0 {
            if let Some((name, was)) = self.undo.pop() {
                match was {
                    Some(v) => self.locals.insert(name, v),
                    None => self.locals.remove(name),
                };
            }
        }
    }

    // ---- types ----

    /// The type written `text`, of a value here.
    fn ty(&self, text: &str) -> ElType {
        let mut ty = parse(self.lang, text);
        if !self.types.is_empty() {
            self.bounded(&mut ty);
        }
        ty
    }

    fn bounded(&self, ty: &mut ElType) {
        match ty {
            ElType::Unknown => {}
            ElType::Named(name, args) => {
                let param = self.types.iter().rev().find(|(n, _)| n == name);
                if let Some((_, bound)) = param {
                    let mut bound = bound.clone();
                    // What its members give may be the caller's to choose.
                    if let ElType::Named(_, args) = &mut bound
                        && args.is_empty()
                        && self.lang == "swift"
                    {
                        args.push(ElType::Unknown);
                    }
                    *ty = bound;
                } else {
                    args.iter_mut().for_each(|a| self.bounded(a));
                }
            }
            ElType::Optional(t) | ElType::Function(t) => self.bounded(t),
            ElType::Tuple(parts) => parts.iter_mut().for_each(|(_, t)| self.bounded(t)),
        }
    }

    /// The type a declaration writes for those who use it: the type
    /// parameters `own` of a function are theirs to choose.
    fn declared(&self, text: &str, own: &[(String, ElType)]) -> ElType {
        fn open(ty: &mut ElType, own: &[(String, ElType)]) {
            match ty {
                ElType::Unknown => {}
                ElType::Named(name, args) => {
                    if own.iter().any(|(n, _)| n == name) {
                        *ty = ElType::Unknown;
                    } else {
                        args.iter_mut().for_each(|a| open(a, own));
                    }
                }
                ElType::Optional(t) | ElType::Function(t) => open(t, own),
                ElType::Tuple(parts) => parts.iter_mut().for_each(|(_, t)| open(t, own)),
            }
        }
        let mut ty = parse(self.lang, text);
        if !own.is_empty() {
            open(&mut ty, own);
        }
        ty
    }

    /// Notes that the declaration around the node, or the file, has a member
    /// `name` of the type `ty`.
    fn declares(&mut self, name: &str, ty: ElType) {
        if name.is_empty() {
            return;
        }
        let to = match self.decl {
            EL_NONE => &mut self.out.globals,
            d => &mut self.out.decls[d as usize].members,
        };
        to.push((name.to_string(), ty));
    }

    /// Walks a type declaration's body with `body`.
    fn within(&mut self, decl: ElDecl, name: &str, body: impl FnOnce(&mut Self)) {
        let mark = self.enter();
        // A type sees none of the variables of the function around it.
        let locals = std::mem::take(&mut self.locals);
        let undo = std::mem::take(&mut self.undo);
        self.types.extend(decl.params.iter().cloned());
        let around = std::mem::replace(&mut self.decl, self.out.decls.len() as u32);
        self.out.decls.push(decl);
        self.path.push(name.to_string());
        let function = std::mem::replace(&mut self.in_function, 0);
        body(self);
        self.in_function = function;
        self.path.pop();
        self.decl = around;
        (self.locals, self.undo) = (locals, undo);
        self.leave(mark);
    }
}

fn kids(n: Node<'_>) -> Vec<Node<'_>> {
    if n.named_child_count() == 0 {
        return Vec::new();
    }
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|k| !k.is_extra() || k.is_error())
        .collect()
}

/// The child of `n` of one kind.
fn child<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).find(|k| k.kind() == kind)
}
