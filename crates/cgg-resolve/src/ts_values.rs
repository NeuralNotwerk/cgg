//! TypeScript: a method called on a value typed by the declarations it is
//! read through (`xs[0].run()`, `for (const x of this.items) x.run()`,
//! `m.get(k)!.run()`, `xs.forEach(x => x.run())`, `t.run()` with
//! `T extends A`).
//!
//! `cgg_lang::ts_values` records each such value by the values it is read
//! off. [`settle`] follows them: the fields and results the tree's classes
//! and interfaces declare, and what arrays, sets, maps, promises and records
//! give of their type arguments. A type name is the class the scope that
//! writes it leads to (`class_scope`), and `Map` the built-in one only where
//! nothing of the name is declared or imported there. The class found has its
//! own method, or the nearest settled base's, bound through
//! [`FileFacts::ns_calls`]; a string or an array has none of the tree's
//! ([`FileFacts::dep_receivers`]). A value whose type is not settled leaves
//! its call as it was.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cgg_core::typescript::{TS_NONE, TsClass, TsFacts, TsType, TsValue};
use cgg_core::{DefRecord, DefVariant, FileFacts, Graph, NsCall};
use rayon::prelude::*;

use crate::class_scope::{BaseLinks, Placed};

/// Nesting followed of one type.
const TYPE_DEPTH: u32 = 12;
/// Files whose variable of a name an import may mean.
const MAX_NAMED: usize = 16;

const LANG: &str = "typescript";

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Null,
    Primitive,
    /// A class or interface of the tree by its key, with its arguments;
    /// none for the class around the code, whose parameters stand for their
    /// bounds.
    Class(Arc<str>, Option<Arc<[Ty]>>),
    /// The class itself, whose static members are read.
    Static(Arc<str>),
    /// The class at a place of a file, which no other code names.
    Local(u32, u32, bool),
    Array(Arc<Ty>),
    Set(Arc<Ty>),
    Map(Arc<(Ty, Ty)>),
    Promise(Arc<Ty>),
    /// What `values()` gives.
    Iter(Arc<Ty>),
    Record(Arc<Ty>),
    Tuple(Arc<[Ty]>),
    /// `[a, b]`, whose elements may change places.
    Mixed(Arc<[Ty]>),
    Object(Arc<[(String, Ty)]>),
    Function(Arc<Ty>),
    Guard,
    /// A member of a built-in value, or of a global (`Object.values`).
    Method(Arc<Ty>, Arc<str>),
    Global(Arc<str>),
}

impl Ty {
    /// What iterating a value of the type gives.
    fn element(&self) -> Ty {
        match self {
            Ty::Array(t) | Ty::Set(t) | Ty::Iter(t) => (**t).clone(),
            Ty::Map(kv) => Ty::Tuple(Arc::new([kv.0.clone(), kv.1.clone()])),
            Ty::Tuple(parts) | Ty::Mixed(parts) => same(parts),
            _ => Ty::Unknown,
        }
    }

    fn awaited(&self) -> Ty {
        match self {
            Ty::Promise(t) => t.awaited(),
            t => t.clone(),
        }
    }

    /// Whether every method of it is the language's.
    fn built_in(&self) -> bool {
        matches!(
            self,
            Ty::Primitive
                | Ty::Array(_)
                | Ty::Set(_)
                | Ty::Map(_)
                | Ty::Promise(_)
                | Ty::Iter(_)
                | Ty::Tuple(_)
                | Ty::Mixed(_)
        )
    }
}

/// The one type all `parts` have.
fn same(parts: &[Ty]) -> Ty {
    let mut known = parts.iter().filter(|t| **t != Ty::Null);
    match known.next() {
        Some(t) if known.all(|o| o == t) => t.clone(),
        _ => Ty::Unknown,
    }
}

enum Settled {
    Method(NsCall),
    BuiltIn,
}

/// Binds the calls of [`TsFacts::sites`] whose receiver's type is settled, and
/// those [`crate::js_statics`] tells apart.
pub fn settle(graph: &Graph, facts: &mut [FileFacts]) {
    let calls =
        |f: &FileFacts| f.typescript.as_ref().is_some_and(|t| !t.sites.is_empty());
    let twice = crate::js_statics::declared_twice(facts);
    if twice.is_empty() && !facts.iter().any(calls) {
        return;
    }
    let settled: Vec<Vec<(usize, Settled)>> = {
        let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
        let Some(links) = BaseLinks::read(facts, &vocab) else {
            return;
        };
        let tree = Tree::build(facts, &links, &vocab);
        let statics = crate::js_statics::calls(facts, &links, &twice);
        facts
            .par_iter()
            .zip(statics)
            .enumerate()
            .map(|(i, (f, statics))| {
                let mut out = match &f.typescript {
                    Some(ts) if !ts.sites.is_empty() => {
                        View::new(&tree, i, f, ts).calls()
                    }
                    _ => Vec::new(),
                };
                out.extend(statics.into_iter().map(|(ri, c)| (ri, Settled::Method(c))));
                out
            })
            .collect()
    };
    for (f, settled) in facts.iter_mut().zip(settled) {
        for (ri, to) in settled {
            match to {
                Settled::Method(call) => {
                    f.references[ri].weak_receiver_type = false;
                    f.ns_calls.insert(ri, call);
                    f.ns_hidden.remove(&ri);
                }
                Settled::BuiltIn => {
                    f.dep_receivers.insert(ri, "lib.es".to_string());
                }
            }
        }
        // Nothing reads the values again.
        f.typescript = None;
    }
}

/// A class, by file and place in its [`TsFacts::classes`].
type At = (u32, u32);

struct Tree<'a> {
    facts: &'a [FileFacts],
    links: &'a BaseLinks,
    vocab: &'a crate::heads::WorkspaceVocab,
    /// The declarations of each class, by key.
    classes: HashMap<Arc<str>, Vec<At>>,
    /// (class key, member) -> the instance methods, by file and place.
    methods: HashMap<(&'a str, &'a str), Vec<At>>,
    /// Exported or not, the typed names of the files' own level.
    named: HashMap<&'a str, Vec<(u32, &'a TsType)>>,
    aliases: HashMap<&'a str, Vec<(u32, &'a TsType)>>,
    /// The names of the tree's functions and methods, without those of the
    /// methods it adds to a built-in type (`String.prototype.f = …`).
    names: HashSet<&'a str>,
}

impl<'a> Tree<'a> {
    fn build(
        facts: &'a [FileFacts],
        links: &'a BaseLinks,
        vocab: &'a crate::heads::WorkspaceVocab,
    ) -> Self {
        let mut out = Tree {
            facts,
            links,
            vocab,
            classes: HashMap::new(),
            methods: HashMap::new(),
            named: HashMap::new(),
            aliases: HashMap::new(),
            names: HashSet::new(),
        };
        let mut added = HashSet::new();
        for (i, f) in facts.iter().enumerate() {
            let i = i as u32;
            if matches!(f.language.as_str(), "typescript" | "javascript") {
                for d in &f.definitions {
                    let mut path = d.qualified_name.split('.');
                    // `String.prototype.f = …` is recorded as `f`.
                    let mut to = d.signature_hint.split(".prototype.");
                    if path.next().is_some_and(built_in_type)
                        || to.next().is_some_and(built_in_type) && to.next().is_some()
                        // A value of the built-in type may be one of a
                        // class of the tree under it.
                        || d.base_types.iter().any(|b| {
                            built_in_type(b.split('<').next().unwrap_or(b).trim())
                        })
                    {
                        added.insert(d.simple_name.as_str());
                    } else {
                        out.names.insert(d.simple_name.as_str());
                    }
                }
            }
            if f.language != LANG {
                continue;
            }
            for (n, d) in f.definitions.iter().enumerate().filter(|(_, d)| {
                !matches!(
                    d.variant,
                    DefVariant::StaticMethod
                        | DefVariant::Constructor
                        | DefVariant::Property
                        | DefVariant::FreeFunction
                        | DefVariant::AsyncFunction
                        | DefVariant::NamedClosure
                        | DefVariant::NamedLambda
                )
            }) {
                if let Some(key) = links.def_key(f.file, d.start_byte) {
                    let at = (key, d.simple_name.as_str());
                    out.methods.entry(at).or_default().push((i, n as u32));
                }
            }
            let Some(ts) = &f.typescript else { continue };
            for (n, c) in ts.classes.iter().enumerate().filter(|(_, c)| c.top) {
                if let Some(key) = out.place(f, &c.name) {
                    out.classes.entry(key).or_default().push((i, n as u32));
                }
            }
            for (name, ty) in &ts.values_named {
                out.named.entry(name).or_default().push((i, ty));
            }
            for (name, ty) in &ts.aliases {
                out.aliases.entry(name).or_default().push((i, ty));
            }
        }
        out.names.retain(|n| !added.contains(n));
        out
    }

    /// The one class `name` is where `f` writes it.
    fn place(&self, f: &FileFacts, name: &str) -> Option<Arc<str>> {
        match self.links.place(LANG, f.file, None, "", name) {
            Placed::Classes(keys) => match keys.as_slice() {
                [one] => Some(Arc::from(one.as_str())),
                _ => None,
            },
            _ => None,
        }
    }

    fn class(&self, at: At) -> Option<&'a TsClass> {
        let ts = self.facts[at.0 as usize].typescript.as_ref()?;
        ts.classes.get(at.1 as usize)
    }
}

/// Whether `name` is a type whose members the language gives.
fn built_in_type(name: &str) -> bool {
    matches!(
        name,
        "Array"
            | "ReadonlyArray"
            | "String"
            | "Number"
            | "Boolean"
            | "Set"
            | "Map"
            | "ReadonlySet"
            | "ReadonlyMap"
            | "WeakMap"
            | "Promise"
            | "PromiseLike"
            | "Iterator"
            | "Iterable"
            | "IterableIterator"
            | "Generator"
            | "AsyncIterable"
            | "AsyncIterator"
            | "AsyncIterableIterator"
            | "AsyncGenerator"
            | "Object"
    )
}

/// One file as its values are read.
struct View<'t, 'a> {
    tree: &'t Tree<'a>,
    at: u32,
    file: &'a FileFacts,
    ts: &'a TsFacts,
    /// (file, type name) -> its class.
    placed: RefCell<HashMap<(u32, &'a str), Option<Arc<str>>>>,
    heads: RefCell<Option<crate::heads::FileHeads>>,
}

impl<'t, 'a> View<'t, 'a> {
    fn new(tree: &'t Tree<'a>, at: usize, file: &'a FileFacts, ts: &'a TsFacts) -> Self {
        View {
            tree,
            at: at as u32,
            file,
            ts,
            placed: RefCell::default(),
            heads: RefCell::default(),
        }
    }

    fn calls(&self) -> Vec<(usize, Settled)> {
        // Each value stands after those it is read off.
        let mut types: Vec<Ty> = Vec::with_capacity(self.ts.values.len());
        for v in &self.ts.values {
            let ty = self.value(v, &types);
            types.push(ty);
        }
        // A chain's calls all start at one byte; two of one name cannot be
        // told apart.
        let mut refs: HashMap<(u32, &str), Option<usize>> = HashMap::new();
        for (i, r) in self.file.references.iter().enumerate() {
            if r.receiver_hint.is_empty() || r.property_read {
                continue;
            }
            refs.entry((r.site_byte, r.name.as_str()))
                .and_modify(|v| *v = None)
                .or_insert(Some(i));
        }
        let params: HashSet<&str> =
            self.ts.type_params.iter().map(String::as_str).collect();
        let mut out = Vec::new();
        for s in &self.ts.sites {
            let Some(Some(ri)) = refs.get(&(s.site_byte, s.name.as_str())).copied()
            else {
                continue;
            };
            let r = &self.file.references[ri];
            // Read by the propagation already.
            let typed = (r.typed_receiver || r.retyped_receiver)
                && !r.weak_receiver_type
                && !params.contains(r.receiver_hint.as_str());
            if typed || self.file.ns_calls.contains_key(&ri) {
                continue;
            }
            let ty = &types[s.on as usize];
            let settled = match ty {
                Ty::Class(key, _) => self.method(key, &s.name).map(Settled::Method),
                ty if ty.built_in() && self.tree.names.contains(s.name.as_str()) => {
                    Some(Settled::BuiltIn)
                }
                _ => None,
            };
            out.extend(settled.map(|s| (ri, s)));
        }
        out
    }

    /// The method `name` of the class `key`, or of the nearest base that
    /// declares it.
    fn method(&self, key: &str, name: &str) -> Option<NsCall> {
        let tree = self.tree;
        let declares = |k: &str| {
            tree.methods.contains_key(&(k, name)) || self.declared(k, name).is_some()
        };
        let base;
        let on = if declares(key) {
            key
        } else {
            base = tree.links.nearest_settled(LANG, key, declares)?;
            base.as_str()
        };
        let defs = tree.methods.get(&(on, name))?.iter().map(|(file, def)| {
            let f = &tree.facts[*file as usize];
            (f, &f.definitions[*def as usize])
        });
        let defs: Vec<(&FileFacts, &DefRecord)> = defs.collect();
        // Several are an interface's overloads.
        let (file, d) = *defs.first()?;
        defs.iter()
            .all(|(f, o)| f.file == file.file && o.qualified_name == d.qualified_name)
            .then(|| {
                let at = defs.iter().map(|(f, d)| (f.file, d.start_byte)).collect();
                NsCall::new(d.qualified_name.clone(), at)
            })
    }

    /// The declared type of the member `name` of the class `key` itself.
    fn declared(&self, key: &str, name: &str) -> Option<(u32, &'a TsType)> {
        self.member(self.tree.classes.get(key)?, name, false)
    }

    fn member(
        &self,
        of: &[At],
        name: &str,
        is_static: bool,
    ) -> Option<(u32, &'a TsType)> {
        let mut found: Option<(u32, &'a TsType)> = None;
        for at in of {
            let class = self.tree.class(*at)?;
            for m in &class.members {
                if m.name == name && m.is_static == is_static {
                    match found {
                        None => found = Some((at.0, &m.ty)),
                        // Overloads that give the same.
                        Some((f, ty)) if f == at.0 && *ty == m.ty => {}
                        Some((f, _)) => return Some((f, &TsType::Unknown)),
                    }
                }
            }
        }
        found
    }

    fn value(&self, v: &'a TsValue, types: &[Ty]) -> Ty {
        let get = |v: &u32| match *v {
            TS_NONE => Ty::Unknown,
            v => types[v as usize].clone(),
        };
        match v {
            TsValue::Null => Ty::Null,
            TsValue::Of(ty) => self.lower(self.at, ty, None, 0),
            TsValue::Global(name) => self.global(name),
            TsValue::This(class, is_static) => match self.ts.classes[*class as usize] {
                ref c if c.top => match (self.placed(self.at, &c.name), is_static) {
                    (Some(key), true) => Ty::Static(key),
                    (Some(key), false) => Ty::Class(key, None),
                    (None, _) => Ty::Local(self.at, *class, *is_static),
                },
                _ => Ty::Local(self.at, *class, *is_static),
            },
            TsValue::Member(on, name) => self.read(&get(on), name),
            TsValue::Index(on, at) => match (get(on), at) {
                (Ty::Tuple(parts), Some(i)) => {
                    parts.get(*i as usize).cloned().unwrap_or(Ty::Unknown)
                }
                (Ty::Record(t), _) => (*t).clone(),
                (t @ (Ty::Array(_) | Ty::Tuple(_) | Ty::Mixed(_)), _) => t.element(),
                _ => Ty::Unknown,
            },
            TsValue::Element(on) => get(on).element(),
            TsValue::Part(on, at) => match get(on) {
                Ty::Tuple(parts) | Ty::Mixed(parts) => {
                    parts.get(*at as usize).cloned().unwrap_or(Ty::Unknown)
                }
                t => t.element(),
            },
            TsValue::Copy(on) => array(get(on).element()),
            TsValue::Await(on) => get(on).awaited(),
            TsValue::Call(callee, args) => {
                let args: Vec<Ty> = args.iter().map(get).collect();
                self.result(&get(callee), &args)
            }
            TsValue::New(ty, first) => match self.lower(self.at, ty, None, 0) {
                Ty::Set(t) if *t == Ty::Unknown => {
                    Ty::Set(Arc::new(get(first).element()))
                }
                Ty::Map(kv) if *kv == (Ty::Unknown, Ty::Unknown) => {
                    match get(first).element() {
                        Ty::Tuple(p) if p.len() == 2 => {
                            Ty::Map(Arc::new((p[0].clone(), p[1].clone())))
                        }
                        _ => Ty::Map(kv),
                    }
                }
                t => t,
            },
            TsValue::Function(ret) => Ty::Function(Arc::new(get(ret))),
            TsValue::Promised(v) => Ty::Promise(Arc::new(get(v).awaited())),
            TsValue::Guard => Ty::Guard,
            TsValue::Param(callee, arg, index) => given(&get(callee), *arg, *index),
            TsValue::Either(a, b) => match (get(a), get(b)) {
                (Ty::Null, t) | (t, Ty::Null) => t,
                (a, b) if a == b => a,
                // `xs ?? []`
                (Ty::Array(t), Ty::Unknown) | (Ty::Unknown, Ty::Array(t))
                    if *t == Ty::Unknown =>
                {
                    Ty::Unknown
                }
                _ => Ty::Unknown,
            },
            TsValue::List(parts) => {
                let parts: Vec<Ty> = parts.iter().map(get).collect();
                Ty::Mixed(parts.into())
            }
        }
    }

    /// The type `ty`, as the file at `file` writes it; `args` are those of
    /// the class or alias it stands in, none in its own code.
    fn lower(&self, file: u32, ty: &'a TsType, args: Option<&[Ty]>, depth: u32) -> Ty {
        if depth > TYPE_DEPTH {
            return Ty::Unknown;
        }
        let low = |t: &'a TsType| self.lower(file, t, args, depth + 1);
        match ty {
            TsType::Unknown => Ty::Unknown,
            TsType::Primitive => Ty::Primitive,
            TsType::Array(t) => array(low(t)),
            TsType::Tuple(parts) => Ty::Tuple(parts.iter().map(low).collect()),
            TsType::Object(fields) => {
                Ty::Object(fields.iter().map(|(n, t)| (n.clone(), low(t))).collect())
            }
            TsType::Function(t) => Ty::Function(Arc::new(low(t))),
            TsType::Param(i, bound) => match args {
                Some(given) => given.get(*i as usize).cloned().unwrap_or(Ty::Unknown),
                None => low(bound),
            },
            TsType::Named(name, written) => {
                let given: Vec<Ty> = written.iter().map(low).collect();
                self.named(file, name, &given, depth)
            }
        }
    }

    fn named(&self, file: u32, name: &'a str, args: &[Ty], depth: u32) -> Ty {
        let f = &self.tree.facts[file as usize];
        let Some(ts) = f.typescript.as_ref() else {
            return Ty::Unknown;
        };
        let own = ts
            .type_names
            .binary_search_by(|n| n.as_str().cmp(name))
            .is_ok();
        if let Some((_, t)) = ts.aliases.iter().find(|(n, _)| n == name) {
            return self.lower(file, t, Some(args), depth + 1);
        }
        if let Some(key) = self.placed(file, name) {
            return Ty::Class(key, Some(args.into()));
        }
        if own {
            // An alias another file of the tree declares.
            return match self.tree.aliases.get(name).map(Vec::as_slice) {
                Some([(of, t)]) if *of != file && !self.outside(file, name) => {
                    self.lower(*of, t, Some(args), depth + 1)
                }
                _ => Ty::Unknown,
            };
        }
        let arg = |i: usize| args.get(i).cloned().unwrap_or(Ty::Unknown);
        match name {
            "Array" | "ReadonlyArray" => array(arg(0)),
            "Set" | "ReadonlySet" => Ty::Set(Arc::new(arg(0))),
            "Map" | "ReadonlyMap" | "WeakMap" => Ty::Map(Arc::new((arg(0), arg(1)))),
            "Promise" | "PromiseLike" => Ty::Promise(Arc::new(arg(0).awaited())),
            "Iterable"
            | "IterableIterator"
            | "Iterator"
            | "Generator"
            | "AsyncIterable"
            | "AsyncIterableIterator"
            | "AsyncGenerator" => Ty::Iter(Arc::new(arg(0))),
            "Record" => Ty::Record(Arc::new(arg(1))),
            "Awaited" => arg(0).awaited(),
            "Readonly" | "NonNullable" | "Required" | "Partial" => arg(0),
            _ => Ty::Unknown,
        }
    }

    fn placed(&self, file: u32, name: &'a str) -> Option<Arc<str>> {
        if let Some(known) = self.placed.borrow().get(&(file, name)) {
            return known.clone();
        }
        let placed = self.tree.place(&self.tree.facts[file as usize], name);
        self.placed
            .borrow_mut()
            .insert((file, name), placed.clone());
        placed
    }

    /// Whether the import that binds `name` in the file at `file` leaves the
    /// tree, or cannot be told.
    fn outside(&self, file: u32, name: &str) -> bool {
        let read = |h: &crate::heads::FileHeads| {
            h.binding(name).is_none_or(|(_, external, _)| external)
        };
        let f = &self.tree.facts[file as usize];
        if file != self.at {
            return read(&crate::heads::FileHeads::build(f, self.tree.vocab));
        }
        let mut heads = self.heads.borrow_mut();
        read(
            heads.get_or_insert_with(|| {
                crate::heads::FileHeads::build(f, self.tree.vocab)
            }),
        )
    }

    /// The value of a name the file's scopes do not bind.
    fn global(&self, name: &'a str) -> Ty {
        if let Some(key) = self.placed(self.at, name) {
            return Ty::Static(key);
        }
        let own = &self.ts.type_names;
        if own.binary_search_by(|n| n.as_str().cmp(name)).is_err() {
            return match name {
                "Object" | "Array" | "Promise" => Ty::Global(Arc::from(name)),
                _ => Ty::Unknown,
            };
        }
        // Imported: what every file of the tree with such a name agrees on.
        let Some(of) = self
            .tree
            .named
            .get(name)
            .filter(|v| v.len() <= MAX_NAMED && !self.outside(self.at, name))
        else {
            return Ty::Unknown;
        };
        let mut types = of
            .iter()
            .filter(|(file, _)| *file != self.at)
            .map(|(file, t)| self.lower(*file, t, Some(&[]), 0));
        match types.next() {
            Some(t) if types.all(|o| o == t) => t,
            _ => Ty::Unknown,
        }
    }

    /// `on.name`.
    fn read(&self, on: &Ty, name: &str) -> Ty {
        match on {
            Ty::Class(key, args) => {
                let found = self
                    .declared(key, name)
                    .map(|m| (m, args.as_deref()))
                    .or_else(|| {
                        let base = self.tree.links.nearest_settled(LANG, key, |k| {
                            self.declared(k, name).is_some()
                        })?;
                        // A base's own type parameters are not followed.
                        self.declared(&base, name).map(|m| (m, Some(&[][..])))
                    });
                found.map_or(Ty::Unknown, |((file, ty), args)| {
                    self.lower(file, ty, args, 0)
                })
            }
            Ty::Static(key) => self
                .tree
                .classes
                .get(key)
                .and_then(|of| self.member(of, name, true))
                .map_or(Ty::Unknown, |(file, ty)| self.lower(file, ty, Some(&[]), 0)),
            Ty::Local(file, class, is_static) => self
                .member(&[(*file, *class)], name, *is_static)
                .map_or(Ty::Unknown, |(file, ty)| self.lower(file, ty, Some(&[]), 0)),
            Ty::Object(fields) => fields
                .iter()
                .find(|(n, _)| n == name)
                .map_or(Ty::Unknown, |(_, t)| t.clone()),
            Ty::Record(t) => (**t).clone(),
            Ty::Unknown | Ty::Null | Ty::Function(_) | Ty::Guard | Ty::Method(..) => {
                Ty::Unknown
            }
            _ if matches!(name, "length" | "size") => Ty::Primitive,
            on => Ty::Method(Arc::new(on.clone()), Arc::from(name)),
        }
    }

    /// What a call of `callee` gives.
    fn result(&self, callee: &Ty, args: &[Ty]) -> Ty {
        let (on, name) = match callee {
            Ty::Function(t) => return (**t).clone(),
            Ty::Method(on, name) => (&**on, &**name),
            _ => return Ty::Unknown,
        };
        let first = args.first();
        let returned = || match first {
            Some(Ty::Function(t)) => (**t).clone(),
            _ => Ty::Unknown,
        };
        match (on, name) {
            (Ty::Array(t), _) => match name {
                "at" | "pop" | "shift" => (**t).clone(),
                "find" | "findLast" if keeps(first) => (**t).clone(),
                "filter" if keeps(first) => on.clone(),
                "slice" | "reverse" | "sort" | "toSorted" | "toReversed" | "splice"
                | "toSpliced" | "fill" | "copyWithin" => on.clone(),
                "concat" if args.iter().all(|a| a == on || *a == **t) => on.clone(),
                "map" => array(returned()),
                "flatMap" => match returned() {
                    Ty::Array(t) => Ty::Array(t),
                    Ty::Unknown | Ty::Mixed(_) | Ty::Tuple(_) => array(Ty::Unknown),
                    t => array(t),
                },
                "flat" if args.is_empty() => match &**t {
                    Ty::Array(t) => Ty::Array(t.clone()),
                    _ => array(Ty::Unknown),
                },
                "values" => Ty::Iter(t.clone()),
                "keys" => Ty::Iter(Arc::new(Ty::Primitive)),
                "entries" => pairs(Ty::Primitive, (**t).clone()),
                "join" | "includes" | "indexOf" | "push" | "some" | "every" => {
                    Ty::Primitive
                }
                _ => Ty::Unknown,
            },
            (Ty::Mixed(parts), "map" | "filter" | "slice" | "find" | "concat") => {
                match same(parts) {
                    Ty::Unknown => Ty::Unknown,
                    t => self
                        .result(&Ty::Method(Arc::new(array(t)), Arc::from(name)), args),
                }
            }
            (Ty::Set(t), "values" | "keys") => Ty::Iter(t.clone()),
            (Ty::Map(kv), "get") => kv.1.clone(),
            (Ty::Map(kv), "values") => Ty::Iter(Arc::new(kv.1.clone())),
            (Ty::Map(kv), "keys") => Ty::Iter(Arc::new(kv.0.clone())),
            (Ty::Map(kv), "entries") => pairs(kv.0.clone(), kv.1.clone()),
            (Ty::Set(_), "add") | (Ty::Map(_), "set") => on.clone(),
            (Ty::Promise(_), "then") if args.len() == 1 => match returned() {
                Ty::Unknown => Ty::Unknown,
                t => Ty::Promise(Arc::new(t.awaited())),
            },
            (Ty::Promise(_), "finally") => on.clone(),
            (Ty::Global(of), _) => match (&**of, name, first) {
                ("Object", "values", Some(Ty::Record(t))) => Ty::Array(t.clone()),
                ("Object", "entries", Some(Ty::Record(t))) => {
                    match pairs(Ty::Primitive, (**t).clone()) {
                        Ty::Iter(t) => Ty::Array(t),
                        _ => Ty::Unknown,
                    }
                }
                ("Object", "freeze", Some(t)) => t.clone(),
                ("Array", "from", Some(t)) => match args.get(1) {
                    None => array(t.element()),
                    Some(Ty::Function(r)) => array((**r).clone()),
                    Some(_) => Ty::Unknown,
                },
                ("Promise", "resolve", Some(t)) => Ty::Promise(Arc::new(t.awaited())),
                ("Promise", "all", Some(Ty::Array(t))) => {
                    Ty::Promise(Arc::new(array(t.awaited())))
                }
                ("Promise", "all", Some(Ty::Mixed(parts))) => Ty::Promise(Arc::new(
                    Ty::Tuple(parts.iter().map(Ty::awaited).collect()),
                )),
                _ => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }
}

fn array(t: Ty) -> Ty {
    Ty::Array(Arc::new(t))
}

/// What `entries()` gives.
fn pairs(k: Ty, v: Ty) -> Ty {
    Ty::Iter(Arc::new(Ty::Tuple(Arc::new([k, v]))))
}

/// Whether `filter(test)` keeps the element type: `x is B` makes it `B`,
/// and a function named by itself may say so.
fn keeps(test: Option<&Ty>) -> bool {
    matches!(test, Some(Ty::Function(_)))
}

/// Parameter `index` of the function that is argument `arg` of a call of
/// `callee`.
fn given(callee: &Ty, arg: u32, index: u32) -> Ty {
    let Ty::Method(on, name) = callee else {
        return Ty::Unknown;
    };
    let on = match &**on {
        Ty::Mixed(parts) | Ty::Tuple(parts) => array(same(parts)),
        t => t.clone(),
    };
    match (&on, &**name, arg, index) {
        (
            Ty::Array(t),
            "forEach" | "map" | "filter" | "find" | "findIndex" | "findLast"
            | "findLastIndex" | "some" | "every" | "flatMap",
            0,
            0,
        )
        | (Ty::Array(t), "sort" | "toSorted", 0, 0 | 1)
        | (Ty::Array(t), "reduce" | "reduceRight", 0, 1)
        | (Ty::Set(t), "forEach", 0, 0 | 1)
        | (Ty::Promise(t), "then", 0, 0) => (**t).clone(),
        (Ty::Array(_), "forEach" | "map" | "filter" | "flatMap", 0, 1) => Ty::Primitive,
        (Ty::Array(_), "reduce" | "reduceRight", 0, 2) => Ty::Primitive,
        (Ty::Map(kv), "forEach", 0, 0) => kv.1.clone(),
        (Ty::Map(kv), "forEach", 0, 1) => kv.0.clone(),
        _ => Ty::Unknown,
    }
}
