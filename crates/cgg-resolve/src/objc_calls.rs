//! Objective-C messages, by the class of the receiver and the whole selector.
//!
//! The by-name resolvers know a method by its first keyword and a receiver
//! by its text, so `[self.store save:x]` reached every `save…` of the tree,
//! and an inherited `[self m]` nothing. This pass reads each message again:
//! the receiver's class from the declarations (locals, parameters, instance
//! variables, properties, method results), then the method on that class, its
//! categories and its superclasses, across files. Classes and protocols are
//! one namespace per program; where a tree declares a class more than once,
//! the declaration nearest the caller is meant.
//!
//! What it settles replaces what the other passes bound at the site:
//!
//! * a class of the tree (`self`, `super`, a declared type, `[Foo m]`): the
//!   method found, `high` when there is one and no subclass overrides it
//!   below `self`; no edge when the class answers with a synthesized
//!   accessor or the search leaves the tree;
//! * `id<P>`: the requirement (`high`) and its adopters' methods (`medium`);
//! * a class from outside: only a category of a class from outside can add
//!   the method, since no such class derives from one of the tree.
//!
//! Swift classes and methods marked `@objc` are among them
//! ([`crate::swift_objc`]), and a Swift call through a value of an
//! Objective-C class, or of the class, reaches the method it names.
//!
//! A receiver of unknown type keeps the by-name candidates that have the
//! message's selector.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::objc::{ObjcExpr, ObjcMember, ObjcSend, ObjcType};
use cgg_core::stdlib::{
    OBJC_ROOT_CLASSES, OBJC_SAME_TYPE_SELECTORS, objc_shared_instance,
};
use cgg_core::{DefVariant, FileFacts, OBJC_SELECTOR_RECEIVER};

use crate::swift_objc::{Bridge, Names, first_word, names};

/// `(class method, selector)`.
type Slot<'a> = (bool, &'a str);

#[derive(Default)]
struct Class<'a> {
    supers: Vec<(FileId, &'a str)>,
    /// Files with a main `@implementation`.
    homes: Vec<FileId>,
    /// Files with any declaration of it.
    seen_in: Vec<FileId>,
    adopts: Vec<&'a str>,
    methods: HashMap<Slot<'a>, Vec<(FileId, CallableId)>>,
    returns: HashMap<Slot<'a>, Vec<(FileId, &'a ObjcType)>>,
    members: HashMap<&'a str, Vec<(FileId, &'a ObjcMember)>>,
    /// Instance variable -> the property it stores.
    synthesized: HashMap<&'a str, &'a str>,
}

impl Class<'_> {
    /// Declared here, not only extended by a category.
    fn declared(&self) -> bool {
        !self.supers.is_empty() || !self.homes.is_empty()
    }
}

#[derive(Default)]
struct Protocol<'a> {
    extends: Vec<&'a str>,
    requires: HashMap<Slot<'a>, (Option<CallableId>, &'a ObjcType)>,
}

/// The slots of a class by the first word of the selector.
type ByWord<'a> = HashMap<&'a str, HashMap<&'a str, Vec<Slot<'a>>>>;

/// What a receiver is.
#[derive(Clone, Debug)]
enum Value<'a> {
    Instance(&'a str),
    ClassObject(&'a str),
    /// The class (empty for `id`) and the protocols of `id<P>`.
    Adopts(&'a str, &'a [String]),
    Unknown,
}

enum Found {
    Methods(Vec<CallableId>, bool),
    /// The class answers, with nothing the tree writes a body for.
    NoBody,
    /// No class of the tree, nor a category it can have, has the method.
    Outside,
    Unknown,
}

struct Program<'a> {
    classes: HashMap<&'a str, Class<'a>>,
    protocols: HashMap<&'a str, Protocol<'a>>,
    subclasses: HashMap<&'a str, BTreeSet<&'a str>>,
    adopters: HashMap<&'a str, BTreeSet<&'a str>>,
    subprotocols: HashMap<&'a str, BTreeSet<&'a str>>,
    /// Methods that categories add to classes from outside the tree.
    extensions: HashMap<&'a str, Vec<(bool, CallableId)>>,
    /// Type names that are no Objective-C class of the tree, and mean
    /// something in it.
    foreign: HashSet<&'a str>,
    paths: HashMap<FileId, Vec<String>>,
    /// Classes Swift declares: some of what they answer is not known.
    swift: HashSet<&'a str>,
    /// Declarations of what Swift writes the body of.
    bodiless: Vec<CallableId>,
}

/// The entries nearest `from` by directory.
fn nearest<'x, T>(
    paths: &HashMap<FileId, Vec<String>>,
    items: &'x [(FileId, T)],
    from: FileId,
) -> Vec<&'x (FileId, T)> {
    if items.len() < 2 {
        return items.iter().collect();
    }
    let shared = |f: FileId| -> usize {
        if f == from {
            return usize::MAX;
        }
        match (paths.get(&f), paths.get(&from)) {
            (Some(a), Some(b)) => a.iter().zip(b).take_while(|(x, y)| x == y).count(),
            _ => 0,
        }
    };
    let near: Vec<usize> = items.iter().map(|(f, _)| shared(*f)).collect();
    let best = near.iter().copied().max().unwrap_or(0);
    items
        .iter()
        .zip(near)
        .filter(|(_, n)| *n == best)
        .map(|(i, _)| i)
        .collect()
}

/// `setName:` for `name`.
fn sets(selector: &str, name: &str) -> bool {
    let Some(rest) = selector
        .strip_prefix("set")
        .and_then(|s| s.strip_suffix(':'))
    else {
        return false;
    };
    let (mut a, mut b) = (rest.chars(), name.chars());
    match (a.next(), b.next()) {
        (Some(x), Some(y)) => x == y.to_ascii_uppercase() && a.as_str() == b.as_str(),
        _ => false,
    }
}

/// `init`, `initWith…:`.
fn is_init(selector: &str) -> bool {
    selector
        .strip_prefix("init")
        .is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_lowercase()))
}

impl<'a> Program<'a> {
    fn build(graph: &Graph, facts: &'a [FileFacts], bridge: &'a Bridge) -> Self {
        let mut at: HashMap<(FileId, u32), CallableId> = HashMap::new();
        for c in graph.callables.values() {
            if c.language == "objc" {
                at.entry((c.file, c.start_byte)).or_insert(c.id);
            }
        }
        let mut p = Program {
            classes: HashMap::new(),
            protocols: HashMap::new(),
            subclasses: HashMap::new(),
            adopters: HashMap::new(),
            subprotocols: HashMap::new(),
            extensions: HashMap::new(),
            foreign: HashSet::new(),
            paths: HashMap::new(),
            swift: HashSet::new(),
            bodiless: Vec::new(),
        };
        for (name, file, above) in &bridge.classes {
            let c = p.classes.entry(name).or_default();
            c.homes.push(*file);
            c.seen_in.push(*file);
            if let Some(above) = above {
                c.supers.push((*file, above));
                p.subclasses.entry(above).or_default().insert(name);
            }
            p.swift.insert(name);
        }
        p.foreign.extend(bridge.declared.iter().map(String::as_str));
        // What Swift writes the body of, a header may only declare.
        let mut in_swift: HashSet<(&str, Slot)> = HashSet::new();
        for m in &bridge.methods {
            let slot = (m.class_side, m.selector.as_str());
            let c = p.classes.entry(&m.owner).or_default();
            c.returns
                .entry(slot)
                .or_default()
                .push((m.file, &m.returns));
            c.methods.entry(slot).or_default().push((m.file, m.id));
            in_swift.insert((&m.owner, slot));
        }
        for (file, m) in &bridge.members {
            let c = p.classes.entry(&m.owner).or_default();
            c.members.entry(&m.name).or_default().push((*file, m));
        }
        for f in facts {
            if f.language == "swift" {
                p.foreign
                    .extend(f.classes.iter().map(|c| c.class_qn.as_str()));
                p.foreign
                    .extend(f.declared_types.iter().map(String::as_str));
            }
            let Some(o) = f.objc.as_deref() else { continue };
            let path = graph
                .files
                .get(&f.file)
                .map(|r| r.path_in_tree().into_owned())
                .unwrap_or_default();
            let mut dirs: Vec<String> = path.split('/').map(str::to_string).collect();
            dirs.pop();
            p.paths.insert(f.file, dirs);
            p.foreign.extend(o.aliases.iter().map(String::as_str));
            for v in &f.view_refs {
                let protocol = match v.kind.as_str() {
                    cgg_lang::plugins::objc::OBJC_CLASS_KIND => false,
                    cgg_lang::plugins::objc::OBJC_PROTOCOL_KIND => true,
                    _ => continue,
                };
                let name = v.name.as_str();
                let adopts = v.detail.lines().filter_map(|l| l.strip_prefix("adopts "));
                if protocol {
                    let q = p.protocols.entry(name).or_default();
                    for a in adopts {
                        q.extends.push(a);
                        p.subprotocols.entry(a).or_default().insert(name);
                    }
                    continue;
                }
                let c = p.classes.entry(name).or_default();
                c.seen_in.push(f.file);
                for a in adopts {
                    c.adopts.push(a);
                    p.adopters.entry(a).or_default().insert(name);
                }
                for s in v.detail.lines().filter_map(|l| l.strip_prefix("super ")) {
                    c.supers.push((f.file, s));
                    p.subclasses.entry(s).or_default().insert(name);
                }
            }
            for (name, superclass) in &o.implemented {
                let c = p.classes.entry(name).or_default();
                if !superclass.is_empty() {
                    c.supers.push((f.file, superclass));
                    p.subclasses.entry(superclass).or_default().insert(name);
                }
                c.homes.push(f.file);
                c.seen_in.push(f.file);
            }
            for (class, ivar, property) in &o.synthesized {
                p.classes
                    .entry(class)
                    .or_default()
                    .synthesized
                    .insert(ivar, property);
            }
            for m in &o.members {
                // A protocol's are kept under its name.
                p.classes
                    .entry(&m.owner)
                    .or_default()
                    .members
                    .entry(&m.name)
                    .or_default()
                    .push((f.file, m));
            }
            let bodies: HashSet<u32> = match in_swift.is_empty() {
                true => HashSet::new(),
                false => f
                    .definitions
                    .iter()
                    .filter(|d| d.has_body)
                    .map(|d| d.start_byte)
                    .collect(),
            };
            for m in &o.methods {
                let slot = (m.class_side, m.selector.as_str());
                let mut id = at.get(&(f.file, m.start_byte)).copied();
                if !m.protocol
                    && in_swift.contains(&(m.owner.as_str(), slot))
                    && !bodies.contains(&m.start_byte)
                {
                    p.bodiless.extend(id.take());
                }
                if m.protocol {
                    let q = p.protocols.entry(&m.owner).or_default();
                    let e = q.requires.entry(slot).or_insert((id, &m.returns));
                    e.0 = e.0.or(id);
                    continue;
                }
                let c = p.classes.entry(&m.owner).or_default();
                c.returns
                    .entry(slot)
                    .or_default()
                    .push((f.file, &m.returns));
                if let Some(id) = id {
                    c.methods.entry(slot).or_default().push((f.file, id));
                }
            }
        }
        for c in p.classes.values().filter(|c| !c.declared()) {
            for ((side, selector), ids) in &c.methods {
                p.extensions
                    .entry(selector)
                    .or_default()
                    .extend(ids.iter().map(|(_, id)| (*side, *id)));
            }
        }
        for v in p.extensions.values_mut() {
            v.sort_unstable_by_key(|(_, id)| *id);
        }
        p
    }

    fn superclass(&self, c: &Class<'a>, from: FileId) -> Option<&'a str> {
        nearest(&self.paths, &c.supers, from).first().map(|s| s.1)
    }

    /// Whether `class` answers `slot` with an accessor the compiler writes,
    /// or declares it where no body is in the tree.
    fn answers(c: &Class, (side, selector): Slot) -> bool {
        c.returns.contains_key(&(side, selector))
            || c.members.values().flatten().any(|(_, m)| {
                m.property
                    && m.class_side == side
                    && (sets(selector, &m.name)
                        || selector == m.getter
                        || m.getter.is_empty() && selector == m.name)
            })
    }

    /// The method `slot` runs on `class`, from its superclass up with
    /// `above`.
    fn lookup(&self, class: &'a str, slot: Slot<'a>, from: FileId, above: bool) -> Found {
        let mut cur = class;
        let mut seen = HashSet::new();
        let mut skip = above;
        let mut open = false;
        while seen.insert(cur) {
            let Some(c) = self.classes.get(cur) else {
                break;
            };
            if !skip {
                if let Some(all) = c.methods.get(&slot) {
                    let near = nearest(&self.paths, all, from);
                    let sure = near.len() == all.len()
                        || near.iter().any(|(f, _)| *f == from)
                        || self.imports_class(c, from);
                    return Found::Methods(near.iter().map(|m| m.1).collect(), sure);
                }
                if Self::answers(c, slot) {
                    return Found::NoBody;
                }
            }
            if !c.declared() {
                break;
            }
            skip = false;
            open |= self.swift.contains(cur);
            match self.superclass(c, from) {
                Some(s) => cur = s,
                // An `@implementation` whose `@interface` is not in the tree.
                None => return Found::Unknown,
            }
        }
        match open {
            true => Found::Unknown,
            false => self.outside(cur, slot),
        }
    }

    /// The methods of `class` a Swift call `name(labels)` names, its own
    /// before its superclasses', and whether one selector is certain.
    fn named(
        &self,
        class: &'a str,
        class_side: bool,
        name: &str,
        labels: &[&str],
        by_word: &mut ByWord<'a>,
    ) -> Option<(Vec<CallableId>, bool)> {
        let mut cur = class;
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            let c = self.classes.get(cur)?;
            let starting = by_word.entry(cur).or_insert_with(|| {
                let mut by: HashMap<&str, Vec<Slot>> = HashMap::new();
                for slot in c.returns.keys() {
                    let first = slot.1.split(':').next().unwrap_or("");
                    by.entry(first_word(first)).or_default().push(*slot);
                }
                by
            });
            let mut found: Vec<(&str, Names)> = starting
                .get(first_word(name))
                .into_iter()
                .flatten()
                .filter(|(side, _)| *side == class_side)
                .map(|(_, s)| (*s, names(s, name, labels)))
                .filter(|(_, n)| *n != Names::No)
                .collect();
            if found.iter().any(|(_, n)| *n == Names::Whole) {
                found.retain(|(_, n)| *n == Names::Whole);
            }
            if let [(selector, how)] = found.as_slice() {
                // One without a body here is another program's.
                let ids = c.methods.get(&(class_side, *selector))?;
                let ids = ids.iter().map(|(_, id)| *id).collect();
                return Some((ids, *how == Names::Whole));
            }
            if !found.is_empty() {
                return None;
            }
            cur = c.supers.first()?.1;
        }
        None
    }

    /// Whether `from` sits beside a declaration of `c`, which several files
    /// hold.
    fn imports_class(&self, c: &Class, from: FileId) -> bool {
        let dir = self.paths.get(&from);
        dir.is_some() && c.seen_in.iter().any(|f| self.paths.get(f) == dir)
    }

    /// The method on `class`, which the tree does not declare.
    fn outside(&self, class: &str, (side, selector): Slot<'a>) -> Found {
        if self.foreign.contains(class) {
            return Found::Unknown;
        }
        let root = OBJC_ROOT_CLASSES.contains(&class);
        // A class object is an instance of the root class too.
        if root
            && side
            && let Some(ids) = self
                .classes
                .get(class)
                .and_then(|c| c.methods.get(&(false, selector)))
        {
            return Found::Methods(ids.iter().map(|i| i.1).collect(), true);
        }
        if root {
            return Found::Outside;
        }
        // Its own superclasses are not known, but none is of the tree.
        let ids: Vec<CallableId> = self
            .extensions
            .get(selector)
            .into_iter()
            .flatten()
            .filter(|(s, _)| *s == side || side)
            .map(|(_, id)| *id)
            .collect();
        if ids.is_empty() {
            Found::Outside
        } else {
            Found::Methods(ids, false)
        }
    }

    /// The declared type of the member `name` of `class`: an instance
    /// variable (`ivar`) or a property.
    fn member(
        &self,
        class: &'a str,
        name: &str,
        ivar: bool,
        from: FileId,
    ) -> Option<&'a ObjcType> {
        let mut cur = class;
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            let c = self.classes.get(cur)?;
            let on = |c: &Class<'a>, n: &str| {
                let all = c.members.get(n)?;
                nearest(&self.paths, all, from).first().map(|m| &m.1.ty)
            };
            let of = |n: &str| on(c, n);
            let adopted = || {
                let mut of = c.adopts.iter().filter_map(|p| self.classes.get(p));
                of.find_map(|p| on(p, name))
            };
            let found = of(name).or_else(adopted).or_else(|| {
                if !ivar {
                    return None;
                }
                let stored = c.synthesized.get(name).copied();
                of(stored.or_else(|| name.strip_prefix('_'))?)
            });
            if found.is_some() {
                return found;
            }
            cur = self.superclass(c, from)?;
        }
        None
    }

    /// The declared result of `slot` on `class`.
    fn returns(
        &self,
        class: &'a str,
        slot: Slot<'a>,
        from: FileId,
    ) -> Option<&'a ObjcType> {
        let mut cur = class;
        let mut seen = HashSet::new();
        while seen.insert(cur) {
            let c = self.classes.get(cur)?;
            if let Some(all) = c.returns.get(&slot) {
                return nearest(&self.paths, all, from).first().map(|r| r.1);
            }
            let declared = c.adopts.iter().find_map(|p| {
                self.protocols
                    .get(p)
                    .and_then(|p| p.requires.get(&slot))
                    .map(|r| r.1)
            });
            if declared.is_some() {
                return declared;
            }
            cur = self.superclass(c, from)?;
        }
        None
    }

    /// `ty` as a value, seen from an instance of `class` (empty: none).
    fn read(ty: &'a ObjcType, class: &'a str, class_side: bool) -> Value<'a> {
        match ty {
            ObjcType::Named(n) => Value::Instance(n),
            ObjcType::Adopts(c, p) => Value::Adopts(c, p),
            ObjcType::Instance if !class.is_empty() => Value::Instance(class),
            ObjcType::SelfType if !class.is_empty() && class_side => {
                Value::ClassObject(class)
            }
            ObjcType::SelfType if !class.is_empty() => Value::Instance(class),
            _ => Value::Unknown,
        }
    }

    fn value(
        &self,
        e: &'a ObjcExpr,
        s: &'a ObjcSend,
        f: &'a FileFacts,
        globals: &HashMap<&'a str, &'a ObjcType>,
    ) -> Value<'a> {
        let class = s.class.as_str();
        match e {
            ObjcExpr::SelfObject | ObjcExpr::Super if class.is_empty() => Value::Unknown,
            ObjcExpr::SelfObject | ObjcExpr::Super if s.class_side => {
                Value::ClassObject(class)
            }
            ObjcExpr::SelfObject | ObjcExpr::Super => Value::Instance(class),
            ObjcExpr::Typed(t) => Self::read(t, class, s.class_side),
            ObjcExpr::Name(n) => {
                if let Some(t) = globals.get(n.as_str()) {
                    return Self::read(t, "", false);
                }
                if !class.is_empty()
                    && let Some(t) = self.member(class, n, true, f.file)
                {
                    return Self::read(t, class, false);
                }
                let known = self.classes.contains_key(n.as_str());
                // A type name: not a constant, a macro or a variable.
                let written = n.starts_with(|c: char| c.is_ascii_uppercase())
                    && n.contains(|c: char| c.is_ascii_lowercase());
                if known || written && !self.foreign.contains(n.as_str()) {
                    Value::ClassObject(n)
                } else {
                    Value::Unknown
                }
            }
            ObjcExpr::Send(r, selector) => {
                let on = self.value(r, s, f, globals);
                let same = OBJC_SAME_TYPE_SELECTORS.contains(&selector.as_str());
                match on {
                    Value::ClassObject(c) if same => {
                        if selector.starts_with("alloc") || selector == "new" {
                            Value::Instance(c)
                        } else {
                            on
                        }
                    }
                    Value::Instance(c) if selector == "class" => Value::ClassObject(c),
                    Value::Unknown => Value::Unknown,
                    _ if same => on,
                    Value::Instance(_) if is_init(selector) => on,
                    Value::Instance(c) => self.result(c, (false, selector), f.file),
                    Value::ClassObject(c) => self.result(c, (true, selector), f.file),
                    Value::Adopts(c, ps) => {
                        let own = self.result(c, (false, selector), f.file);
                        if !matches!(own, Value::Unknown) {
                            return own;
                        }
                        self.above(ps)
                            .iter()
                            .find_map(|p| {
                                let p = self.protocols.get(p)?;
                                p.requires.get(&(false, selector.as_str()))
                            })
                            .map_or(Value::Unknown, |r| Self::read(r.1, "", false))
                    }
                }
            }
            ObjcExpr::Dot(r, name) => match self.value(r, s, f, globals) {
                Value::Instance(c) => self.result(c, (false, name), f.file),
                Value::ClassObject(c) => self.result(c, (true, name), f.file),
                Value::Adopts(c, ps) => {
                    let own = self.result(c, (false, name), f.file);
                    if !matches!(own, Value::Unknown) {
                        return own;
                    }
                    let above = self.above(ps);
                    let mut of =
                        above.iter().map(|p| self.result(p, (false, name), f.file));
                    of.find(|v| !matches!(v, Value::Unknown))
                        .unwrap_or(Value::Unknown)
                }
                Value::Unknown => Value::Unknown,
            },
            ObjcExpr::Unknown => Value::Unknown,
        }
    }

    /// What `slot` answers on `class`: a property's type or a method's
    /// declared result.
    fn result(&self, class: &'a str, slot: Slot<'a>, from: FileId) -> Value<'a> {
        self.returns(class, slot, from)
            .or_else(|| self.member(class, slot.1, false, from))
            .map(|t| Self::read(t, class, false))
            // `[NSBundle mainBundle]`, of a class the tree does not declare.
            .or_else(|| {
                let ours = self.classes.get(class).is_some_and(Class::declared);
                let shared = slot.0 && !ours && !self.foreign.contains(class);
                (shared && objc_shared_instance(class, slot.1))
                    .then_some(Value::Instance(class))
            })
            .unwrap_or(Value::Unknown)
    }

    /// `protocols` and those they extend.
    fn above(&self, protocols: &'a [String]) -> Vec<&'a str> {
        let mut out: Vec<&str> = protocols.iter().map(String::as_str).collect();
        let mut i = 0;
        while i < out.len() {
            if let Some(p) = self.protocols.get(out[i]) {
                for e in &p.extends {
                    if !out.contains(e) {
                        out.push(e);
                    }
                }
            }
            i += 1;
        }
        out
    }

    /// `class`'s subclasses, transitively.
    fn below(&self, class: &'a str) -> Vec<&'a str> {
        let mut out = vec![class];
        let mut i = 0;
        while i < out.len() {
            for s in self.subclasses.get(out[i]).into_iter().flatten() {
                if !out.contains(s) {
                    out.push(s);
                }
            }
            i += 1;
        }
        out.remove(0);
        out
    }

    /// The methods adopters of `protocols` answer `selector` with.
    fn adopted(
        &self,
        protocols: &'a [String],
        selector: &'a str,
        from: FileId,
    ) -> Vec<CallableId> {
        let mut named: Vec<&str> = protocols.iter().map(String::as_str).collect();
        let mut i = 0;
        while i < named.len() {
            for s in self.subprotocols.get(named[i]).into_iter().flatten() {
                if !named.contains(s) {
                    named.push(s);
                }
            }
            i += 1;
        }
        let mut classes: BTreeSet<&str> = BTreeSet::new();
        for p in named {
            for c in self.adopters.get(p).into_iter().flatten() {
                if classes.insert(c) {
                    classes.extend(self.below(c));
                }
            }
        }
        let mut out = Vec::new();
        for c in classes {
            if let Found::Methods(ids, _) = self.lookup(c, (false, selector), from, false)
            {
                out.extend(ids);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// What to put at a site.
enum Verdict {
    /// These, in place of what was bound by name.
    Edges(Vec<(CallableId, bool)>),
    /// These, and the by-name candidates of this selector.
    Filter(Vec<(CallableId, bool)>),
}

/// Rebinds the Objective-C messages of the run (see the module
/// documentation). Returns the sites that lost their only edge.
pub fn settle(
    graph: &mut Graph,
    facts: &[FileFacts],
    fanout_cap: usize,
) -> Vec<AuditUnresolvedCall> {
    if !facts
        .iter()
        .any(|f| f.language == "objc" && f.objc.is_some())
    {
        return Vec::new();
    }
    let bridge = Bridge::build(graph, facts);
    let mut program = Program::build(graph, facts, &bridge);
    let from_swift = swift_calls(&program, facts);
    let bodiless = std::mem::take(&mut program.bodiless);
    // The whole selector of each method, by callable.
    let mut selector_of: HashMap<CallableId, Slot> = HashMap::new();
    let mut by_span: HashMap<(FileId, u32, u32), CallableId> = HashMap::new();
    {
        let mut at: HashMap<(FileId, u32), CallableId> = HashMap::new();
        // A C++ member of an `.mm` file sends messages too.
        let sources: HashSet<FileId> = facts
            .iter()
            .filter(|f| f.language == "objc")
            .map(|f| f.file)
            .collect();
        for c in graph.callables.values().filter(|c| {
            c.language == "objc" || c.language == "cpp" && sources.contains(&c.file)
        }) {
            at.entry((c.file, c.start_byte)).or_insert(c.id);
            by_span.insert((c.file, c.start_byte, c.end_byte), c.id);
        }
        for f in facts {
            for m in f.objc.iter().flat_map(|o| &o.methods) {
                if let Some(id) = at.get(&(f.file, m.start_byte)) {
                    selector_of.insert(*id, (m.class_side, m.selector.as_str()));
                }
            }
        }
    }

    struct Site<'a> {
        file: usize,
        send: &'a ObjcSend,
        verdict: Verdict,
        /// Edges the site had, and whether the file's own pass bound one.
        had: usize,
        in_file: bool,
    }
    let mut sites: Vec<Site> = Vec::new();
    let mut site_at: HashMap<(FileId, u32), usize> = HashMap::new();
    // Selector values keep the methods of the whole selector.
    let mut values: HashMap<(FileId, u32), &str> = HashMap::new();
    for (fi, f) in facts.iter().enumerate() {
        let Some(o) = f.objc.as_deref().filter(|_| f.language == "objc") else {
            continue;
        };
        let globals: HashMap<&str, &ObjcType> =
            o.globals.iter().map(|(n, t)| (n.as_str(), t)).collect();
        if !o.selectors.is_empty() {
            let written: HashSet<u32> = f
                .references
                .iter()
                .filter(|r| r.receiver_hint == OBJC_SELECTOR_RECEIVER)
                .map(|r| r.site_byte)
                .collect();
            values.extend(
                o.selectors
                    .iter()
                    .filter(|(b, _)| written.contains(b))
                    .map(|(b, s)| ((f.file, *b), s.as_str())),
            );
        }
        for s in &o.sends {
            if s.selector.is_empty() {
                continue;
            }
            let verdict = verdict(&program, f, s, &globals, fanout_cap);
            site_at.insert((f.file, s.site_byte), sites.len());
            sites.push(Site {
                file: fi,
                send: s,
                verdict,
                had: 0,
                in_file: false,
            });
        }
    }

    let mut edges = std::mem::take(&mut graph.edges);
    let callables = &graph.callables;
    // An instance method of the selector, where the receiver is unknown,
    // before a class method.
    let mut instance: HashSet<usize> = HashSet::new();
    let site_of = |e: &CallEdge| -> Option<(usize, CallableId)> {
        let src = callables.get(&e.src)?;
        let dst = callables.get(&e.dst)?;
        if dst.language != "objc" || e.via != Via::Direct {
            return None;
        }
        let i = *site_at.get(&(src.file, e.site_byte))?;
        let first = sites[i].send.selector.split(':').next().unwrap_or("");
        (dst.simple_name == first).then_some((i, e.dst))
    };
    let mut touched: Vec<(usize, bool)> = Vec::new();
    for e in &edges {
        if let Some((i, dst)) = site_of(e) {
            touched.push((i, e.resolver.as_str() == "intra-file"));
            if selector_of
                .get(&dst)
                .is_some_and(|(side, s)| !side && *s == sites[i].send.selector)
            {
                instance.insert(i);
            }
        }
    }
    let mut kept: HashSet<usize> = HashSet::new();
    edges.retain(|e| {
        let Some((i, dst)) = site_of(e) else {
            // A selector value names methods of the whole selector.
            // (tagged a reference later on).
            if values.is_empty() {
                return true;
            }
            let Some(src) = callables.get(&e.src) else {
                return true;
            };
            return values
                .get(&(src.file, e.site_byte))
                .zip(selector_of.get(&e.dst))
                .is_none_or(|(want, (_, has))| want == has);
        };
        let keep = match &sites[i].verdict {
            Verdict::Edges(_) => false,
            Verdict::Filter(more) => {
                !more.iter().any(|m| m.0 == dst)
                    && selector_of.get(&dst).is_none_or(|(side, s)| {
                        *s == sites[i].send.selector && !(*side && instance.contains(&i))
                    })
            }
        };
        if keep {
            kept.insert(i);
        }
        keep
    });
    for (i, in_file) in touched {
        sites[i].had += 1;
        sites[i].in_file |= in_file;
    }

    let resolver = ResolverId::new("objc-calls");
    let mut lost = Vec::new();
    let mut spans: Option<(usize, crate::spans::SpanIndex)> = None;
    for (i, site) in sites.iter().enumerate() {
        let f = &facts[site.file];
        let targets: &[(CallableId, bool)] = match &site.verdict {
            Verdict::Edges(v) | Verdict::Filter(v) => v,
        };
        let bound = kept.contains(&i) || !targets.is_empty();
        if targets.is_empty() && (bound || !site.in_file) {
            continue;
        }
        if spans.as_ref().is_none_or(|(at, _)| *at != site.file) {
            spans = Some((site.file, crate::spans::SpanIndex::build(&f.definitions)));
        }
        let src = spans
            .as_ref()
            .and_then(|(_, x)| x.enclosing(&f.definitions, site.send.site_byte))
            .map(|d| &f.definitions[d])
            .and_then(|d| by_span.get(&(f.file, d.start_byte, d.end_byte)))
            .copied()
            .or_else(|| {
                let m = f.module_scope.as_ref()?;
                by_span.get(&(f.file, m.start_byte, m.end_byte)).copied()
            });
        if !bound {
            lost.push(AuditUnresolvedCall {
                src,
                file: f.file,
                site_line: site.send.site_line,
                site_byte: site.send.site_byte,
                name: site
                    .send
                    .selector
                    .split(':')
                    .next()
                    .unwrap_or("")
                    .to_string(),
                receiver_hint: String::new(),
                reason: UnresolvedReason::NoCandidateCrossFile,
                receiver_provenance: Default::default(),
                candidates: Default::default(),
                name_screen_applied: None,
            });
            continue;
        }
        let Some(src) = src else { continue };
        for &(dst, sure) in targets {
            edges.push(CallEdge {
                src,
                dst,
                site_line: site.send.site_line,
                site_byte: site.send.site_byte,
                confidence: if sure {
                    Confidence::High
                } else {
                    Confidence::Medium
                },
                via: Via::Direct,
                resolver: resolver.clone(),
                weight: 1,
                uncertain: (!sure).then_some(Uncertainty::Candidates),
                removed: false,
            });
        }
    }
    graph.edges = edges;
    for id in bodiless {
        if let Some(c) = graph.callables.get_mut(&id) {
            c.attributes.push(cgg_core::AMBIENT_DECLARATION.to_string());
        }
    }
    add_swift_calls(graph, facts, from_swift);
    lost
}

/// A Swift call of a method of an Objective-C class.
struct SwiftCall {
    file: usize,
    site_line: u32,
    site_byte: u32,
    dst: CallableId,
    sure: bool,
    /// A bare name: a member comes before a function of the name.
    bare: bool,
}

/// The Swift calls whose receiver, or what they construct, is a class
/// Objective-C declares, by the one selector they name on it.
fn swift_calls<'a>(program: &Program<'a>, facts: &'a [FileFacts]) -> Vec<SwiftCall> {
    let mut out = Vec::new();
    let mut by_word = ByWord::new();
    // The one type each stored property is declared with.
    let mut fields: HashMap<(&str, &str), Option<&str>> = HashMap::new();
    for t in facts
        .iter()
        .filter(|f| f.language == "swift")
        .flat_map(|f| &f.field_types)
    {
        let ty = t.type_name.trim_end_matches(['?', '!']);
        let had = fields.entry((&t.owner, &t.field)).or_insert(Some(ty));
        if *had != Some(ty) {
            *had = None;
        }
    }
    for (fi, f) in facts.iter().enumerate() {
        if f.language != "swift" {
            continue;
        }
        let mut written: Option<HashSet<(u32, &str)>> = None;
        let spans = crate::spans::SpanIndex::build(&f.definitions);
        for r in f.references.iter().filter(|r| !r.value_ref) {
            let hint = r.receiver_hint.trim_end_matches(['?', '!']);
            // `self.kit.go()`, and `kit.go()` where no local may hide it.
            let own = hint
                .strip_prefix("self.")
                .map(|h| h.trim_end_matches(['?', '!']));
            let held = || {
                let at = spans.enclosing(&f.definitions, r.site_byte)?;
                let caller = &f.definitions[at];
                let path = caller.qualified_name.strip_suffix(&caller.simple_name)?;
                fields
                    .get(&(path.strip_suffix('.')?, own.unwrap_or(hint)))?
                    .as_ref()
            };
            let ours = |class: &str| {
                let known = program.classes.get_key_value(class);
                known.map(|(n, _)| *n).filter(|n| {
                    program.classes[n].declared()
                        && (!program.foreign.contains(n) || program.swift.contains(n))
                })
            };
            let bare = hint.is_empty() && r.name.starts_with(char::is_lowercase);
            let mut field = false;
            let (class, of_class, name) = if bare || matches!(hint, "self" | "super") {
                // An inherited method, of the instance or of the class.
                let Some(caller) = spans.enclosing(&f.definitions, r.site_byte) else {
                    continue;
                };
                let caller = &f.definitions[caller];
                let mut path = caller.qualified_name.rsplit('.');
                path.next();
                let Some(class) = path.next().and_then(ours) else {
                    continue;
                };
                let above = (hint == "super")
                    .then(|| program.classes[class].supers.first().map(|s| s.1));
                let Some(class) = above.unwrap_or(Some(class)) else {
                    continue;
                };
                let of_class = caller.variant == DefVariant::StaticMethod;
                (class, of_class, r.name.as_str())
            } else if hint.is_empty() {
                let Some(class) = ours(&r.name) else {
                    continue;
                };
                (class, false, "init")
            } else {
                let Some(class) = ours(hint).or_else(|| {
                    field = true;
                    ours(held()?)
                }) else {
                    continue;
                };
                // `Foo.make()` is written on the class.
                let of_class = !field && !r.typed_receiver && {
                    let written = written.get_or_insert_with(|| {
                        let w = f.written_receivers.iter();
                        w.map(|(at, n, _)| (*at, n.as_str())).collect()
                    });
                    !written.contains(&(r.site_byte, r.name.as_str()))
                };
                (class, of_class, r.name.as_str())
            };
            let mut labels: Vec<&str> = r.arg_labels.iter().map(String::as_str).collect();
            if labels.is_empty() {
                labels.resize(r.arity.unwrap_or(0) as usize, "_");
            }
            if let Some((ids, sure)) =
                program.named(class, of_class, name, &labels, &mut by_word)
            {
                let told = !r.weak_receiver_type && (!field || own.is_some());
                let sure = sure && told && ids.len() == 1;
                out.extend(ids.into_iter().map(|dst| SwiftCall {
                    file: fi,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    dst,
                    sure,
                    bare,
                }));
            }
        }
    }
    out
}

/// Adds the edges of `calls` whose site has none but to a function that a
/// member hides.
fn add_swift_calls(graph: &mut Graph, facts: &[FileFacts], calls: Vec<SwiftCall>) {
    if calls.is_empty() {
        return;
    }
    let sites: HashSet<(FileId, u32)> = calls
        .iter()
        .map(|c| (facts[c.file].file, c.site_byte))
        .collect();
    let mut bound: HashSet<(FileId, u32)> = HashSet::new();
    let mut by_span: HashMap<(FileId, u32, u32), CallableId> = HashMap::new();
    for c in graph.callables.values().filter(|c| c.language == "swift") {
        by_span.insert((c.file, c.start_byte, c.end_byte), c.id);
    }
    let hiding: HashSet<(FileId, u32)> = calls
        .iter()
        .filter(|c| c.bare && c.sure)
        .map(|c| (facts[c.file].file, c.site_byte))
        .collect();
    let callables = &graph.callables;
    graph.edges.retain(|e| {
        let Some(src) = callables.get(&e.src) else {
            return true;
        };
        let at = (src.file, e.site_byte);
        if !sites.contains(&at) {
            return true;
        }
        let function = callables
            .get(&e.dst)
            .is_some_and(|d| d.language == "swift" && d.qualified_name == d.simple_name);
        if function && hiding.contains(&at) {
            return false;
        }
        bound.insert(at);
        true
    });
    let resolver = ResolverId::new("objc-calls");
    let mut spans: Option<(usize, crate::spans::SpanIndex)> = None;
    for c in calls {
        let f = &facts[c.file];
        if bound.contains(&(f.file, c.site_byte)) {
            continue;
        }
        if spans.as_ref().is_none_or(|(at, _)| *at != c.file) {
            spans = Some((c.file, crate::spans::SpanIndex::build(&f.definitions)));
        }
        let within = spans
            .as_ref()
            .and_then(|(_, x)| x.enclosing(&f.definitions, c.site_byte))
            .map(|d| &f.definitions[d])
            .map(|d| (d.start_byte, d.end_byte))
            .or_else(|| f.module_scope.as_ref().map(|m| (m.start_byte, m.end_byte)));
        let Some(src) = within.and_then(|(s, e)| by_span.get(&(f.file, s, e))) else {
            continue;
        };
        graph.edges.push(CallEdge {
            src: *src,
            dst: c.dst,
            site_line: c.site_line,
            site_byte: c.site_byte,
            confidence: if c.sure {
                Confidence::High
            } else {
                Confidence::Medium
            },
            via: Via::Direct,
            resolver: resolver.clone(),
            weight: 1,
            uncertain: (!c.sure).then_some(Uncertainty::Candidates),
            removed: false,
        });
    }
}

fn verdict<'a>(
    program: &Program<'a>,
    f: &'a FileFacts,
    s: &'a ObjcSend,
    globals: &HashMap<&'a str, &'a ObjcType>,
    fanout_cap: usize,
) -> Verdict {
    let selector = s.selector.as_str();
    let value = program.value(&s.receiver, s, f, globals);
    let above = s.receiver == ObjcExpr::Super;
    let on_self = matches!(
        s.receiver,
        ObjcExpr::SelfObject | ObjcExpr::Typed(ObjcType::SelfType)
    );
    let (class, slot) = match value {
        Value::Unknown => return Verdict::Filter(Vec::new()),
        Value::Instance(c) => (c, (false, selector)),
        Value::ClassObject(c) => (c, (true, selector)),
        Value::Adopts(c, protocols) => {
            if !c.is_empty()
                && let Found::Methods(ids, sure) =
                    program.lookup(c, (false, selector), f.file, false)
            {
                return found(ids, sure);
            }
            let required = program.above(protocols).iter().find_map(|p| {
                program
                    .protocols
                    .get(p)?
                    .requires
                    .get(&(false, selector))?
                    .0
            });
            let mut ids = program.adopted(protocols, selector, f.file);
            if ids.len() > fanout_cap && fanout_cap > 0 {
                ids.clear();
            }
            let required = required.into_iter().map(|r| (r, true));
            if ids.is_empty() {
                // No class says it adopts them: one may all the same.
                let known = required.len() > 0;
                if known || c.is_empty() {
                    return Verdict::Filter(required.collect());
                }
                (c, (false, selector))
            } else {
                return Verdict::Edges(
                    required
                        .chain(ids.into_iter().map(|i| (i, false)))
                        .collect(),
                );
            }
        }
    };
    let mut overriding: Vec<CallableId> = Vec::new();
    if on_self {
        for b in program.below(class) {
            if let Some(ids) = program.classes.get(b).and_then(|c| c.methods.get(&slot)) {
                overriding.extend(ids.iter().map(|i| i.1));
            }
        }
        if overriding.len() > fanout_cap {
            overriding.clear();
        }
    }
    match program.lookup(class, slot, f.file, above) {
        Found::Methods(mut ids, sure) => {
            let sure = sure && overriding.is_empty();
            ids.extend(overriding);
            ids.sort_unstable();
            ids.dedup();
            if ids.len() > fanout_cap.max(1) {
                return Verdict::Filter(Vec::new());
            }
            found(ids, sure)
        }
        Found::Unknown => Verdict::Filter(Vec::new()),
        Found::NoBody | Found::Outside => found(overriding, false),
    }
}

fn found(ids: Vec<CallableId>, sure: bool) -> Verdict {
    let one = ids.len() == 1;
    Verdict::Edges(ids.into_iter().map(|i| (i, sure && one)).collect())
}
