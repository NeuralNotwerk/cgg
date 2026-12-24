//! Ruby calls whose receiver's class the source settles.
//!
//! Ruby writes no types, but much code says what a name holds: a local, an
//! instance variable, a constant or a method's result built with `Foo.new`,
//! `self`, an `attr_reader`, a class named outright. The plugin records
//! those as chains of names ([`cgg_core::RubyFacts`]); [`settle`] reads each
//! receiver through them, looks constants up in the scopes that wrote them,
//! and walks the class's method order as Ruby does: prepended modules, the
//! class, included modules (last first), the superclass; for a class object
//! its own methods, the modules it extends, and what the modules it includes
//! give the class (`class_methods do`, `ClassMethods`).
//!
//! The answer goes on the reference ([`FileFacts::ns_calls`]). It is given
//! only when one `def` is reached and nothing is left open on the way: a
//! value whose class cannot be settled, a class the tree does not declare, a
//! method no `def` shows leave the call to the resolvers that follow.

use std::collections::{HashMap, HashSet};

use cgg_core::stdlib::{RUBY_PLAIN_MIXINS, RUBY_SAME_OBJECT};
use cgg_core::{
    FileFacts, NsCall, RefRecord, RubyFacts, RubyLevel, RubyMixin, classify_test_file,
};

/// How far a value is followed.
const MAX_DEPTH: usize = 12;
/// How many ancestors of a class are read.
const MAX_ANCESTORS: usize = 64;

/// One declaration: a file (by index) and a type of it.
type Decl = (usize, u32);

/// An assignment of an instance variable: where, and the value.
type Write<'a> = (Decl, u32, Option<&'a str>);

/// What a local holds from one byte to another: a chain of names, or
/// (`true`) the class it is constructed with.
type Held<'a> = (u32, u32, &'a str, bool);

/// What a class holds under one name.
#[derive(Clone, Copy, Debug)]
enum Member<'a> {
    /// A `def`: file, index in [`RubyFacts::methods`].
    Def(usize, usize),
    /// `attr_reader :x`.
    Attr,
    /// `alias_method :new, :old`.
    Alias(&'a str),
    /// `delegate :m, to: :x`.
    Forward(&'a str, Decl),
}

/// An ancestor: the class, or the name written of one the tree does not
/// declare.
type Link<'a> = Result<usize, &'a str>;

#[derive(Default)]
struct Class<'a> {
    qn: String,
    module: bool,
    decls: Vec<Decl>,
    superclass: Option<Link<'a>>,
    mixins: Vec<(RubyMixin, Link<'a>)>,
    instance: HashMap<&'a str, Vec<Member<'a>>>,
    singleton: HashMap<&'a str, Vec<Member<'a>>>,
    /// The class methods a module gives its includers.
    given: HashMap<&'a str, Vec<Member<'a>>>,
    /// Attributes something may assign from outside.
    writable: HashSet<&'a str>,
    /// The type around it, whose methods an `extension do` block adds to.
    outer: Option<usize>,
    ivars: HashMap<(&'a str, bool), Vec<Write<'a>>>,
}

/// What a value is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Value {
    class: usize,
    /// The class object rather than an instance.
    object: bool,
    /// Of that very class, not of one derived from it.
    exact: bool,
}

/// Where a chain of names is read.
#[derive(Clone, Copy)]
struct At {
    decl: (usize, Option<u32>),
    me: Option<Value>,
    byte: u32,
}

/// A method the lookup reached.
struct Hit<'a> {
    owner: usize,
    members: Vec<Member<'a>>,
    /// An ancestor outside the tree stands before it.
    doubtful: bool,
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    classes: Vec<Class<'a>>,
    by_qn: HashMap<String, usize>,
    /// Constants holding a value, by path.
    consts: HashMap<String, Vec<(Decl, Option<&'a str>)>>,
    /// Constants of no type: `Decl` cannot say so.
    top_consts: HashMap<&'a str, Vec<(usize, Option<&'a str>)>>,
    /// Per class, the classes below it.
    below: Vec<Vec<usize>>,
    /// Per file: whether its code is a test's.
    test: Vec<bool>,
    /// Attributes assigned through some receiver.
    sets: HashSet<&'a str>,
    locals: HashMap<(usize, &'a str), Vec<Held<'a>>>,
    order: Vec<Vec<Link<'a>>>,
    results: HashMap<(usize, usize, Value), Option<Value>>,
}

fn ruby(f: &FileFacts) -> Option<&RubyFacts> {
    f.ruby.as_deref()
}

/// Settles the Ruby calls whose receiver's class the source gives.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.ruby.is_some()) {
        return;
    }
    let (answers, built) = {
        let mut tree = Tree::build(facts);
        tree.answers()
    };
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, r, call) in built {
        let f = &mut facts[fi];
        f.ns_calls.insert(f.references.len(), call);
        f.references.push(r);
    }
}

type Answers = (Vec<(usize, usize, NsCall)>, Vec<(usize, RefRecord, NsCall)>);

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            classes: Vec::new(),
            by_qn: HashMap::new(),
            consts: HashMap::new(),
            top_consts: HashMap::new(),
            below: Vec::new(),
            test: facts
                .iter()
                .map(|f| {
                    f.ruby.is_some()
                        && classify_test_file(
                            std::path::Path::new(&*f.path_below_root()),
                            "ruby",
                        )
                        .is_some()
                })
                .collect(),
            sets: HashSet::new(),
            locals: HashMap::new(),
            order: Vec::new(),
            results: HashMap::new(),
        };
        let files = || {
            facts
                .iter()
                .enumerate()
                .filter_map(|(i, f)| Some((i, ruby(f)?)))
        };
        for (fi, r) in files() {
            for (ti, ty) in r.types.iter().enumerate() {
                let at = *t.by_qn.entry(ty.qn.clone()).or_insert_with(|| {
                    t.classes.push(Class {
                        qn: ty.qn.clone(),
                        ..Default::default()
                    });
                    t.classes.len() - 1
                });
                let c = &mut t.classes[at];
                c.module |= ty.module;
                c.decls.push((fi, ti as u32));
            }
            if !t.test[fi] {
                t.sets.extend(r.sets.iter().map(String::as_str));
            }
            for l in &r.locals {
                t.locals.entry((fi, l.name.as_str())).or_default().push((
                    l.start_byte,
                    l.end_byte,
                    l.type_name.as_str(),
                    false,
                ));
            }
            for l in &facts[fi].scoped_types {
                t.locals.entry((fi, l.name.as_str())).or_default().push((
                    l.start_byte,
                    l.end_byte,
                    l.type_name.as_str(),
                    true,
                ));
            }
        }
        for (fi, r) in files() {
            for (ty, name, value) in &r.consts {
                match ty {
                    Some(ti) => t
                        .consts
                        .entry(format!("{}::{name}", r.types[*ti as usize].qn))
                        .or_default()
                        .push(((fi, *ti), value.as_deref())),
                    None => t
                        .top_consts
                        .entry(name.as_str())
                        .or_default()
                        .push((fi, value.as_deref())),
                }
            }
            t.members(fi, r);
        }
        t.link();
        t
    }

    fn class_of(&self, (fi, ti): Decl) -> usize {
        let r = ruby(&self.facts[fi]).expect("a declaration is a Ruby file's");
        self.by_qn[&r.types[ti as usize].qn]
    }

    fn members(&mut self, fi: usize, r: &'a RubyFacts) {
        for (ti, ty) in r.types.iter().enumerate() {
            let decl = (fi, ti as u32);
            let at = self.by_qn[&ty.qn];
            let c = &mut self.classes[at];
            for (name, object, read, write) in &ty.attrs {
                if *read {
                    let on = if *object {
                        &mut c.singleton
                    } else {
                        &mut c.instance
                    };
                    on.entry(name).or_default().push(Member::Attr);
                }
                if *write {
                    c.writable.insert(name);
                }
            }
            for (new, old) in &ty.aliases {
                c.instance.entry(new).or_default().push(Member::Alias(old));
            }
            for (name, to) in &ty.forwards {
                c.instance
                    .entry(name)
                    .or_default()
                    .push(Member::Forward(to, decl));
            }
        }
        for (mi, m) in r.methods.iter().enumerate() {
            let ty = &r.types[m.owner as usize];
            let at = self.by_qn[&ty.qn];
            let member = Member::Def(fi, mi);
            let name = m.name.as_str();
            let c = &mut self.classes[at];
            match m.level {
                RubyLevel::Instance => c.instance.entry(name).or_default().push(member),
                RubyLevel::Singleton => c.singleton.entry(name).or_default().push(member),
                RubyLevel::Both => {
                    c.instance.entry(name).or_default().push(member);
                    c.singleton.entry(name).or_default().push(member);
                }
                RubyLevel::IncluderSingleton => {
                    c.given.entry(name).or_default().push(member);
                }
                RubyLevel::Outer => {
                    let around = outer_name(&ty.qn).and_then(|o| self.by_qn.get(o));
                    if let Some(&o) = around {
                        self.classes[at].outer = Some(o);
                        let on = &mut self.classes[o].instance;
                        on.entry(name).or_default().push(member);
                    }
                }
                RubyLevel::Unowned => {}
            }
        }
        for v in &r.ivars {
            let at = self.by_qn[&r.types[v.owner as usize].qn];
            self.classes[at]
                .ivars
                .entry((v.name.as_str(), v.singleton))
                .or_default()
                .push(((fi, v.owner), v.at, v.value.as_deref()));
        }
    }

    /// Resolves what each class derives from and mixes in, then its order.
    fn link(&mut self) {
        let facts = self.facts;
        let mut links = Vec::with_capacity(self.classes.len());
        for c in &self.classes {
            let mut superclass: Option<Link<'a>> = None;
            let mut mixins = Vec::new();
            for &(fi, ti) in &c.decls {
                let Some(r) = ruby(&facts[fi]) else { continue };
                let ty = &r.types[ti as usize];
                // A class's own header sees the scopes around it.
                let around = (fi, ty.parent);
                if let Some(s) = &ty.superclass {
                    let to = self.constant(around, s).ok_or(s.as_str());
                    superclass = match superclass {
                        None => Some(to),
                        Some(had) if had == to => Some(to),
                        // Two classes of one path.
                        Some(_) => Some(Err("?")),
                    };
                }
                for (kind, name) in &ty.mixins {
                    let to = if name == "self" {
                        Ok(self.by_qn[&c.qn])
                    } else {
                        self.constant((fi, Some(ti)), name).ok_or(name.as_str())
                    };
                    mixins.push((*kind, to));
                }
            }
            links.push((superclass, mixins));
        }
        for (c, (s, m)) in self.classes.iter_mut().zip(links) {
            c.superclass = s;
            c.mixins = m;
        }
        self.order = (0..self.classes.len())
            .map(|c| {
                let mut out = Vec::new();
                self.linearize(c, &mut out, 0);
                out
            })
            .collect();
        self.below = vec![Vec::new(); self.classes.len()];
        for (c, order) in self.order.iter().enumerate() {
            for a in order.iter().flatten().filter(|a| **a != c) {
                self.below[*a].push(c);
            }
        }
    }

    /// The method order of an instance of `c`.
    fn linearize(&self, c: usize, out: &mut Vec<Link<'a>>, depth: usize) {
        if depth > MAX_DEPTH || out.len() > MAX_ANCESTORS || out.contains(&Ok(c)) {
            return;
        }
        let class = &self.classes[c];
        let mixed = |kind: RubyMixin| {
            class
                .mixins
                .iter()
                .rev()
                .filter(move |(k, _)| *k == kind)
                .map(|(_, l)| *l)
        };
        // Reserve the class's own place, so that a module mixing it in ends.
        let mut before = Vec::new();
        for l in mixed(RubyMixin::Prepend) {
            match l {
                Ok(m) if m != c => self.linearize(m, &mut before, depth + 1),
                Ok(_) => {}
                Err(_) => before.push(l),
            }
        }
        out.extend(before.into_iter().filter(|l| *l != Ok(c)));
        out.push(Ok(c));
        for l in mixed(RubyMixin::Include) {
            match l {
                Ok(m) => self.linearize(m, out, depth + 1),
                Err(_) => out.push(l),
            }
        }
        match class.superclass {
            Some(Ok(s)) => self.linearize(s, out, depth + 1),
            Some(l) => out.push(l),
            None => {}
        }
    }

    /// The type path `written` names in the scopes of `decl`.
    fn constant(&self, decl: (usize, Option<u32>), written: &str) -> Option<usize> {
        match self.name(decl, written)? {
            Named::Class(c) => Some(c),
            Named::Value(..) => None,
        }
    }

    fn named(&self, path: &str) -> Option<Named> {
        if let Some(&c) = self.by_qn.get(path) {
            return Some(Named::Class(c));
        }
        (self.consts.contains_key(path) || self.top_consts.contains_key(path))
            .then(|| Named::Value(path.to_string()))
    }

    /// What the constant path `written` names where `decl` is: its first
    /// name in the types around, what the innermost of them inherits, then
    /// at the top level.
    fn name(&self, (fi, ty): (usize, Option<u32>), written: &str) -> Option<Named> {
        let (top, path) = match written.strip_prefix("::") {
            Some(p) => (true, p),
            None => (false, written),
        };
        let (head, rest) = match path.split_once("::") {
            Some((h, r)) => (h, Some(r)),
            None => (path, None),
        };
        let r = ruby(&self.facts[fi])?;
        let mut found = None;
        if !top {
            let mut at = ty;
            while let Some(t) = at {
                let t = &r.types[t as usize];
                found = self.named(&format!("{}::{head}", t.qn));
                if found.is_some() {
                    break;
                }
                at = t.parent;
            }
            if found.is_none()
                && let Some(t) = ty
                && let Some(&c) = self.by_qn.get(&r.types[t as usize].qn)
            {
                found = self.inherited_constant(c, head);
            }
        }
        let mut found = found.or_else(|| self.named(head))?;
        for seg in rest.into_iter().flat_map(|r| r.split("::")) {
            let Named::Class(c) = found else { return None };
            found = self
                .named(&format!("{}::{seg}", self.classes[c].qn))
                .or_else(|| self.inherited_constant(c, seg))?;
        }
        Some(found)
    }

    /// Empty until [`Self::link`] has read every class's ancestors.
    fn inherited_constant(&self, c: usize, name: &str) -> Option<Named> {
        self.order
            .get(c)?
            .iter()
            .flatten()
            .find_map(|&a| self.named(&format!("{}::{name}", self.classes[a].qn)))
    }

    /// Whether an ancestor outside the tree may answer `name`.
    fn may_answer(written: &str, name: &str) -> bool {
        let written = written.trim_start_matches("::");
        RUBY_PLAIN_MIXINS
            .iter()
            .find(|(m, _)| *m == written)
            .is_none_or(|(_, names)| names.contains(&name))
    }

    /// The method `name` a value `on` answers with. `after`: past this class
    /// in the order (`super`).
    fn lookup(&self, on: Value, name: &str, after: Option<usize>) -> Option<Hit<'a>> {
        let mut doubtful = false;
        let mut skipping = after.is_some();
        for &l in &self.order[on.class] {
            let a = match l {
                Ok(a) => a,
                Err(written) => {
                    // A superclass outside the tree ends the order, so this is
                    // a module; including one gives the class object nothing
                    // unless the module says so.
                    doubtful |=
                        !on.object && !skipping && Self::may_answer(written, name);
                    continue;
                }
            };
            let class = &self.classes[a];
            if !on.object {
                if skipping {
                    skipping = Some(a) != after;
                    continue;
                }
                if let Some(m) = class.instance.get(name) {
                    return Some(Hit {
                        owner: a,
                        members: m.clone(),
                        doubtful,
                    });
                }
                continue;
            }
            // A module the class includes gives it what it extends its
            // includers with; a class, its own methods and what it extends.
            let given = class.module && a != on.class;
            if !given
                && !skipping
                && let Some(m) = class.singleton.get(name)
            {
                return Some(Hit {
                    owner: a,
                    members: m.clone(),
                    doubtful,
                });
            }
            if !given && Some(a) == after {
                skipping = false;
            }
            if skipping {
                continue;
            }
            if given && let Some(m) = class.given.get(name) {
                return Some(Hit {
                    owner: a,
                    members: m.clone(),
                    doubtful,
                });
            }
            let kind = if given {
                RubyMixin::ExtendIncluder
            } else {
                RubyMixin::Extend
            };
            let concern = class.mixins.iter().any(|(k, l)| {
                *k == RubyMixin::Extend
                    && matches!(l, Err(w) if w.ends_with("ActiveSupport::Concern"))
            });
            let class_methods = (given && concern)
                .then(|| self.by_qn.get(&format!("{}::ClassMethods", class.qn)))
                .flatten()
                .map(|c| Ok(*c));
            let extended = class
                .mixins
                .iter()
                .rev()
                .filter(|(k, _)| *k == kind)
                .map(|(_, l)| *l)
                .chain(class_methods);
            for l in extended {
                match l {
                    Ok(m) => {
                        for l in &self.order[m] {
                            match l {
                                Ok(k) => {
                                    if let Some(m) = self.classes[*k].instance.get(name) {
                                        return Some(Hit {
                                            owner: *k,
                                            members: m.clone(),
                                            doubtful,
                                        });
                                    }
                                }
                                Err(w) => doubtful |= Self::may_answer(w, name),
                            }
                        }
                    }
                    Err(w) => doubtful |= Self::may_answer(w, name),
                }
            }
        }
        None
    }

    /// Whether a class below `on`'s answers `name` itself.
    fn overridden(&self, on: Value, name: &str, from_test: bool) -> bool {
        !on.exact
            && self.below[on.class].iter().any(|&b| {
                let c = &self.classes[b];
                let own = if on.object { &c.singleton } else { &c.instance };
                own.get(name).is_some_and(|m| {
                    from_test
                        || m.iter().any(|m| match m {
                            Member::Def(fi, _) => !self.test[*fi],
                            _ => true,
                        })
                })
            })
    }

    /// The one `def` among what a class holds under a name: a `def` beside an
    /// `attr_reader` replaces it.
    fn one_def(members: &[Member<'a>]) -> Option<(usize, usize)> {
        let mut defs = members.iter().filter_map(|m| match m {
            Member::Def(f, m) => Some((*f, *m)),
            _ => None,
        });
        let one = defs.next()?;
        defs.next().is_none().then_some(one)
    }

    /// What the chain of names `chain` yields at `at`.
    fn value(&mut self, chain: &'a str, at: At, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut names = chain.split('.');
        let head = names.next()?;
        let mut v = if head == "self" {
            at.me?
        } else if let Some(local) = head.strip_prefix('%') {
            self.local(local, at, depth + 1)?
        } else if head.starts_with('@') {
            self.ivar(at.me?, head, depth + 1)?
        } else if head.starts_with(|c: char| c.is_uppercase() || c == ':') {
            self.constant_value(at.decl, head, depth + 1)?
        } else {
            self.result(at.me?, head, at, depth + 1)?
        };
        for n in names {
            v = self.result(v, n, at, depth + 1)?;
        }
        Some(v)
    }

    fn local(&mut self, name: &'a str, at: At, depth: usize) -> Option<Value> {
        let &(start, _, chain, built) = self
            .locals
            .get(&(at.decl.0, name))?
            .iter()
            .filter(|(s, e, ..)| *s <= at.byte && at.byte < *e)
            .min_by_key(|(s, e, ..)| (e - s, std::cmp::Reverse(*s)))?;
        if built {
            let c = self.constant(at.decl, chain)?;
            return self.construct(c, at, depth);
        }
        // Where it was bound: before the names its own range covers.
        let byte = start.saturating_sub(1);
        self.value(chain, At { byte, ..at }, depth)
    }

    fn constant_value(
        &mut self,
        decl: (usize, Option<u32>),
        written: &str,
        depth: usize,
    ) -> Option<Value> {
        let path = match self.name(decl, written)? {
            Named::Class(class) => {
                return Some(Value {
                    class,
                    object: true,
                    exact: true,
                });
            }
            Named::Value(path) => path,
        };
        let mut given: Vec<((usize, Option<u32>), &'a str)> = Vec::new();
        for ((fi, ti), v) in self.consts.get(&path).into_iter().flatten() {
            given.push(((*fi, Some(*ti)), (*v)?));
        }
        if given.is_empty() {
            for (fi, v) in self.top_consts.get(path.as_str()).into_iter().flatten() {
                given.push(((*fi, None), (*v)?));
            }
        }
        let mut out = Vec::new();
        for (decl, chain) in given {
            let me = decl.1.map(|ti| Value {
                class: self.class_of((decl.0, ti)),
                object: true,
                exact: true,
            });
            out.push(self.value(chain, At { decl, me, byte: 0 }, depth)?);
        }
        agreed(out)
    }

    /// What `@name` holds in `me`: every assignment of it in the classes an
    /// object of that class can be of must say the same.
    fn ivar(&mut self, me: Value, name: &str, depth: usize) -> Option<Value> {
        let mut classes: Vec<usize> =
            self.order[me.class].iter().flatten().copied().collect();
        if !me.exact {
            classes.extend(&self.below[me.class]);
        }
        let attr = &name[1..];
        if self.sets.contains(attr)
            && classes
                .iter()
                .any(|c| self.classes[*c].writable.contains(attr))
        {
            return None;
        }
        let all = classes.iter().flat_map(|&c| {
            self.classes[c]
                .ivars
                .iter()
                .filter(|((n, object), _)| *n == name && *object == me.object)
                .flat_map(|(_, w)| w.iter().copied())
        });
        // A test's own reopening says nothing of a class of the program.
        let (tests, own): (Vec<_>, Vec<_>) =
            all.partition(|((fi, _), ..)| self.test[*fi]);
        let mut writes = Vec::new();
        for (decl, at, chain) in if own.is_empty() { tests } else { own } {
            writes.push((decl, at, chain?));
        }
        let mut out = Vec::new();
        for ((fi, ti), byte, chain) in writes {
            let at = At {
                decl: (fi, Some(ti)),
                me: Some(me),
                byte,
            };
            out.push(self.value(chain, at, depth)?);
        }
        agreed(out)
    }

    fn construct(&mut self, class: usize, at: At, depth: usize) -> Option<Value> {
        let on = Value {
            class,
            object: true,
            exact: true,
        };
        self.result(on, "new", at, depth)
    }

    /// What `name` called on `on` returns.
    fn result(&mut self, on: Value, name: &str, at: At, depth: usize) -> Option<Value> {
        if depth > MAX_DEPTH {
            return None;
        }
        let Some(hit) = self.lookup(on, name, None) else {
            // What every object, or every class, answers.
            if name == "class" && !on.object {
                return Some(Value { object: true, ..on });
            }
            let singleton = name == "instance"
                && self.order[on.class].iter().any(
                    |l| matches!(l, Err(w) if w.trim_start_matches("::") == "Singleton"),
                );
            if on.object && (name == "new" || singleton) {
                return (!self.classes[on.class].module).then_some(Value {
                    object: false,
                    ..on
                });
            }
            // The object an `extension do` extends, by its class's name.
            if let Some(o) = self.classes[on.class].outer.filter(|_| !on.object) {
                let qn = self.classes[o].qn.as_str();
                if underscored(qn.rsplit("::").next().unwrap_or(qn)) == name {
                    return Some(Value {
                        class: o,
                        object: false,
                        exact: false,
                    });
                }
            }
            return RUBY_SAME_OBJECT.contains(&name).then_some(on);
        };
        if hit.doubtful || self.overridden(on, name, self.test[at.decl.0]) {
            return None;
        }
        if let Some((fi, mi)) = Self::one_def(&hit.members) {
            return self.returned(fi, mi, on, depth);
        }
        match hit.members.as_slice() {
            [Member::Attr, rest @ ..]
                if rest.iter().all(|m| matches!(m, Member::Attr)) =>
            {
                self.ivar(on, &format!("@{name}"), depth + 1)
            }
            [Member::Alias(old)] if *old != name => self.result(on, old, at, depth + 1),
            [Member::Forward(to, (fi, ti))] => {
                let at = At {
                    decl: (*fi, Some(*ti)),
                    me: Some(on),
                    byte: 0,
                };
                let to = self.value(to, at, depth + 1)?;
                self.result(to, name, at, depth + 1)
            }
            _ => None,
        }
    }

    fn returned(
        &mut self,
        fi: usize,
        mi: usize,
        on: Value,
        depth: usize,
    ) -> Option<Value> {
        let key = (fi, mi, on);
        if let Some(known) = self.results.get(&key) {
            return *known;
        }
        // A method whose result leads back to it settles nothing.
        self.results.insert(key, None);
        let m = &ruby(&self.facts[fi])?.methods[mi];
        let at = At {
            decl: (fi, Some(m.owner)),
            me: Some(on),
            byte: m.end_byte.saturating_sub(1),
        };
        let mut out = Vec::new();
        for chain in &m.returns {
            match self.value(chain, at, depth + 1) {
                Some(v) => out.push(v),
                None => return None,
            }
        }
        let v = agreed(out);
        self.results.insert(key, v);
        v
    }

    /// The type around `byte` of file `fi`, and `self` there.
    /// `block`: the site is in a block, which in a class body may run on any
    /// object.
    fn around(&self, fi: usize, byte: u32, block: bool) -> At {
        let r = ruby(&self.facts[fi]).expect("a Ruby file");
        let mut ty = r
            .types
            .partition_point(|t| t.start_byte <= byte)
            .checked_sub(1)
            .map(|i| i as u32);
        while let Some(t) = ty
            && r.types[t as usize].end_byte <= byte
        {
            ty = r.types[t as usize].parent;
        }
        // Nested `def`s are rare: the last one opened around the byte is
        // among the few before it.
        let last = r.methods.partition_point(|m| m.start_byte <= byte);
        let method = r.methods[..last]
            .iter()
            .enumerate()
            .rev()
            .take(4)
            .find(|(_, m)| byte < m.end_byte)
            .map(|(i, _)| i)
            .filter(|&i| Some(r.methods[i].owner) == ty);
        let me = ty.and_then(|t| {
            let object = match method.map(|m| r.methods[m].level) {
                Some(RubyLevel::Instance) => false,
                Some(RubyLevel::Singleton) => true,
                None if block => return None,
                // Code of the body itself.
                None => true,
                Some(RubyLevel::Outer) => {
                    let class = self.classes[self.class_of((fi, t))].outer?;
                    return Some(Value {
                        class,
                        object: false,
                        exact: false,
                    });
                }
                _ => return None,
            };
            Some(Value {
                class: self.class_of((fi, t)),
                object,
                exact: false,
            })
        });
        At {
            decl: (fi, ty),
            me,
            byte,
        }
    }

    /// The `def` a call of `name` on `on` runs, with whether it is doubtful.
    fn target(
        &mut self,
        on: Value,
        name: &str,
        after: Option<usize>,
        at: At,
        depth: usize,
    ) -> Option<((usize, usize), bool, usize)> {
        let hit = self.lookup(on, name, after)?;
        if let Some((fi, mi)) = Self::one_def(&hit.members) {
            // What a test adds to a class is no production call's.
            if self.test[fi] && !self.test[at.decl.0] {
                return None;
            }
            let below =
                after.is_none() && self.overridden(on, name, self.test[at.decl.0]);
            return Some(((fi, mi), hit.doubtful || below, hit.owner));
        }
        if depth > 3 || hit.doubtful {
            return None;
        }
        match hit.members.as_slice() {
            [Member::Alias(old)] if *old != name => {
                self.target(on, old, None, at, depth + 1)
            }
            [Member::Forward(to, (fi, ti))] => {
                let there = At {
                    decl: (*fi, Some(*ti)),
                    me: Some(on),
                    byte: 0,
                };
                let to = self.value(to, there, 0)?;
                self.target(to, name, None, at, depth + 1)
            }
            _ => None,
        }
    }

    fn call(&self, (fi, mi): (usize, usize), doubtful: bool) -> NsCall {
        let f = &self.facts[fi];
        let r = ruby(f).expect("a Ruby file");
        let m = &r.methods[mi];
        NsCall {
            qn: format!("{}::{}", r.types[m.owner as usize].qn, m.name),
            defs: vec![(f.file, m.start_byte)],
            doubtful,
        }
    }

    fn answers(&mut self) -> Answers {
        let facts = self.facts;
        let mut out = Vec::new();
        let mut built = Vec::new();
        let named: HashSet<&str> = facts
            .iter()
            .filter_map(ruby)
            .flat_map(|r| {
                let defs = r.methods.iter().map(|m| m.name.as_str());
                let types = r.types.iter();
                defs.chain(types.flat_map(|t| t.aliases.iter().map(|(n, _)| n.as_str())))
            })
            .collect();
        for (fi, f) in facts.iter().enumerate() {
            let Some(r) = ruby(f) else { continue };
            let receivers: HashMap<(u32, u32), &'a str> = r
                .receivers
                .iter()
                .map(|(b, len, c)| ((*b, *len), c.as_str()))
                .collect();
            for (ri, rf) in f.references.iter().enumerate() {
                if !named.contains(rf.name.as_str()) || !rf.context.is_empty() {
                    continue;
                }
                let hint = rf.receiver_hint.as_str();
                let at = self.around(fi, rf.site_byte, rf.loose_self);
                let mut after = None;
                let on = if hint.is_empty() || matches!(hint, "self" | "super") {
                    let Some(me) = at.me else { continue };
                    if hint == "super" {
                        // A module's `super` is its includer's to say.
                        if self.classes[me.class].module || rf.loose_self {
                            continue;
                        }
                        after = Some(me.class);
                    }
                    me
                } else if rf.typed_receiver {
                    let Some(c) = self.constant(at.decl, hint) else {
                        continue;
                    };
                    match self.construct(c, at, 0) {
                        Some(v) => v,
                        None => continue,
                    }
                } else {
                    let chain = receivers.get(&(rf.site_byte, hint.len() as u32));
                    let chain = match chain {
                        Some(c) => *c,
                        None if hint
                            .starts_with(|c: char| c.is_uppercase() || c == ':')
                            && !hint.contains('.') =>
                        {
                            hint
                        }
                        None => continue,
                    };
                    match self.value(chain, at, 0) {
                        Some(v) => v,
                        None => continue,
                    }
                };
                let Some((def, doubtful, owner)) =
                    self.target(on, &rf.name, after, at, 0)
                else {
                    continue;
                };
                let on_self = hint.is_empty() || matches!(hint, "self" | "super");
                // The file itself settles a call of the class's own method,
                // and the by-name lookup one that something may answer first.
                if on_self && (def.0 == fi && Some(owner) == at.me.map(|m| m.class)) {
                    continue;
                }
                if on_self && doubtful && !self.classes[on.class].module {
                    continue;
                }
                out.push((fi, ri, self.call(def, doubtful)));
            }
            for (byte, line, chain) in &r.built {
                let at = self.around(fi, *byte, false);
                let Some(v) = self.value(chain, at, 0).filter(|v| !v.object) else {
                    continue;
                };
                let Some((def, doubtful, _)) = self.target(v, "initialize", None, at, 0)
                else {
                    continue;
                };
                let call = self.call(def, doubtful);
                let r = RefRecord {
                    name: "initialize".to_string(),
                    receiver_hint: self.classes[v.class].qn.clone(),
                    site_line: *line,
                    site_byte: *byte,
                    typed_receiver: true,
                    ..Default::default()
                };
                built.push((fi, r, call));
            }
        }
        (out, built)
    }
}

/// What a constant path names.
enum Named {
    Class(usize),
    /// A constant holding a value, by its path.
    Value(String),
}

/// The one value `all` agree on.
fn agreed(all: Vec<Value>) -> Option<Value> {
    let first = *all.first()?;
    all.iter()
        .all(|v| (v.class, v.object) == (first.class, first.object))
        .then(|| Value {
            exact: all.iter().all(|v| v.exact),
            ..first
        })
}

/// `A::B` for `A::B::C`.
fn outer_name(qn: &str) -> Option<&str> {
    qn.rsplit_once("::").map(|(o, _)| o)
}

/// `UserAccount` as a method names it: `user_account`.
fn underscored(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}
