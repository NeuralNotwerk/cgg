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

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use cgg_core::facts::AnonymousBody;
use cgg_core::typescript::{
    TS_NONE, TsClass, TsFacts, TsObject, TsTest, TsType, TsValue,
};
use cgg_core::{DefRecord, DefVariant, FileFacts, Graph, NsCall};
use rayon::prelude::*;

use crate::class_scope::{BaseLinks, Kinship, Placed, key_stem};

/// Nesting followed of one type.
const TYPE_DEPTH: u32 = 12;
/// Types read of one written type: aliases may name each other.
const MAX_READ: u32 = 400;
/// Types followed of one union.
const MAX_UNION: usize = 24;
/// Bases followed of one class.
const MAX_BASES: usize = 64;
/// Files whose variable of a name an import may mean.
const MAX_NAMED: usize = 16;

const LANG: &str = "typescript";

/// The type arguments of a class or an alias; none in its own code, whose
/// parameters stand for their bounds.
type Args<'a> = Option<Arc<[Ty<'a>]>>;

#[derive(Clone, Debug, PartialEq)]
enum Ty<'a> {
    Unknown,
    Null,
    Primitive,
    /// `'a'`, `true`.
    Literal(&'a str),
    /// `Kind.A`, by the name written: a type only its spelling tells from
    /// another.
    Tag(&'a str),
    /// A class or interface of the tree by its key.
    Class(Arc<str>, Args<'a>),
    /// The class itself, whose static members are read.
    Static(Arc<str>),
    /// The class at a place of a file, which no other code names.
    Local(u32, u32, bool),
    /// A type a module outside the tree declares, by the name written.
    Outside(&'a str),
    /// A file of the tree, as `import * as` binds it.
    Module(u32),
    Array(Arc<Ty<'a>>),
    Set(Arc<Ty<'a>>),
    Map(Arc<(Ty<'a>, Ty<'a>)>),
    Promise(Arc<Ty<'a>>),
    /// What `values()` gives.
    Iter(Arc<Ty<'a>>),
    Record(Arc<Ty<'a>>),
    Tuple(Arc<[Ty<'a>]>),
    /// `[a, b]`, whose elements may change places.
    Mixed(Arc<[Ty<'a>]>),
    /// The fields the file at `.0` writes.
    Object(u32, &'a [(String, TsType)], Args<'a>),
    /// A function value, by what it returns.
    Function(Arc<Ty<'a>>),
    /// A function as the file at `.0` writes its type.
    Written(u32, &'a TsType, &'a [TsType], Args<'a>),
    /// A function that says what its argument is.
    Guard(Arc<Ty<'a>>),
    /// One of two or more known types.
    Union(Arc<[Ty<'a>]>),
    /// `A & B`.
    Both(Arc<[Ty<'a>]>),
    /// A member of a built-in value, or of a global (`Object.values`).
    Method(Arc<Ty<'a>>, &'a str),
    Global(&'a str),
}

impl<'a> Ty<'a> {
    /// What iterating a value of the type gives.
    fn element(&self) -> Ty<'a> {
        match self {
            Ty::Array(t) | Ty::Set(t) | Ty::Iter(t) => (**t).clone(),
            Ty::Map(kv) => Ty::Tuple(Arc::new([kv.0.clone(), kv.1.clone()])),
            Ty::Tuple(parts) | Ty::Mixed(parts) => same(parts),
            Ty::Union(parts) => union(parts.iter().map(Ty::element)),
            _ => Ty::Unknown,
        }
    }

    fn awaited(&self) -> Ty<'a> {
        match self {
            Ty::Promise(t) => t.awaited(),
            Ty::Union(parts) => union(parts.iter().map(Ty::awaited)),
            t => t.clone(),
        }
    }

    fn plain(&self) -> bool {
        matches!(self, Ty::Primitive | Ty::Literal(_))
    }

    fn listed(&self) -> bool {
        matches!(self, Ty::Array(_) | Ty::Tuple(_) | Ty::Mixed(_))
    }

    /// Whether every method of it is the language's.
    fn built_in(&self) -> bool {
        match self {
            Ty::Primitive
            | Ty::Literal(_)
            | Ty::Array(_)
            | Ty::Set(_)
            | Ty::Map(_)
            | Ty::Promise(_)
            | Ty::Iter(_)
            | Ty::Tuple(_)
            | Ty::Mixed(_) => true,
            Ty::Union(parts) => parts.iter().all(Ty::built_in),
            _ => false,
        }
    }
}

/// The one type all `parts` have.
fn same<'a>(parts: &[Ty<'a>]) -> Ty<'a> {
    let mut known = parts.iter().filter(|t| **t != Ty::Null);
    match known.next() {
        Some(t) if known.all(|o| o == t) => t.clone(),
        _ => Ty::Unknown,
    }
}

/// `A | B`: unknown where a part is.
fn union<'a>(parts: impl Iterator<Item = Ty<'a>>) -> Ty<'a> {
    let mut out: Vec<Ty<'a>> = Vec::new();
    for p in parts {
        let one = [p];
        let parts = match &one[0] {
            Ty::Unknown => return Ty::Unknown,
            Ty::Null => continue,
            Ty::Union(parts) => &parts[..],
            _ => &one[..],
        };
        for p in parts {
            if !out.contains(p) {
                out.push(p.clone());
            }
        }
        if out.len() > MAX_UNION {
            return Ty::Unknown;
        }
    }
    match out.len() {
        0 => Ty::Unknown,
        1 => out.swap_remove(0),
        _ => Ty::Union(out.into()),
    }
}

/// The parts of a union, or the one type.
fn parts<'t, 'a>(t: &'t Ty<'a>) -> &'t [Ty<'a>] {
    match t {
        Ty::Union(parts) => parts,
        t => std::slice::from_ref(t),
    }
}

enum Settled {
    Method(NsCall),
    BuiltIn,
    /// By the type's name.
    Outside(String),
}

/// What one file's values settle.
#[derive(Default)]
struct Read {
    calls: Vec<(usize, Settled)>,
    objects: Vec<AnonymousBody>,
}

/// Binds the calls of [`TsFacts::sites`] whose receiver's type is settled, and
/// those [`crate::js_statics`] tells apart.
pub fn settle(graph: &Graph, facts: &mut [FileFacts]) {
    let read = |t: &TsFacts| !t.sites.is_empty() || !t.objects.is_empty();
    let calls = |f: &FileFacts| f.typescript.as_deref().is_some_and(read);
    let twice = crate::js_statics::declared_twice(facts);
    if twice.is_empty() && !facts.iter().any(calls) {
        return;
    }
    let settled: Vec<Read> = {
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
                let mut out = match f.typescript.as_deref() {
                    Some(ts) if read(ts) => View::new(&tree, i, f, ts).read_all(),
                    _ => Read::default(),
                };
                let statics = statics.into_iter();
                out.calls
                    .extend(statics.map(|(ri, c)| (ri, Settled::Method(c))));
                out
            })
            .collect()
    };
    for (f, settled) in facts.iter_mut().zip(settled) {
        f.anonymous_bodies.extend(settled.objects);
        for (ri, to) in settled.calls {
            let outside = match to {
                Settled::Method(call) => {
                    f.references[ri].weak_receiver_type = false;
                    f.ns_calls.insert(ri, call);
                    f.ns_hidden.remove(&ri);
                    continue;
                }
                Settled::BuiltIn => "lib.es".to_string(),
                Settled::Outside(ty) => ty,
            };
            f.dep_receivers.insert(ri, outside);
        }
        // Nothing reads the values again.
        f.typescript = None;
    }
}

/// A class, by file and place in its [`TsFacts::classes`].
type At = (u32, u32);

/// (file, type name) -> its class.
type PlacedTypes<'a> = HashMap<(u32, &'a str), Option<Arc<str>>>;

struct Tree<'a> {
    facts: &'a [FileFacts],
    links: &'a BaseLinks,
    vocab: &'a crate::heads::WorkspaceVocab,
    /// The declarations of each class, by key. An interface that declares no
    /// method is one here alone.
    classes: HashMap<Arc<str>, Vec<At>>,
    /// (class key, member) -> the instance methods, by file and place.
    methods: HashMap<(&'a str, &'a str), Vec<At>>,
    /// Exported or not, the typed names of the files' own level.
    named: HashMap<&'a str, Vec<(u32, &'a TsType)>>,
    aliases: HashMap<&'a str, Vec<(u32, &'a TsType)>>,
    /// The names of the tree's functions and methods, without those of the
    /// methods it adds to a built-in type (`String.prototype.f = …`).
    names: HashSet<&'a str>,
    /// Every JS and TS definition by its name, read when first asked for.
    named_defs: OnceLock<HashMap<&'a str, Vec<At>>>,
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
            named_defs: OnceLock::new(),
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
                let key = out.place(f, &c.name).unwrap_or_else(|| key_of(i, &c.name));
                out.classes.entry(key).or_default().push((i, n as u32));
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

    /// Whether the import that binds `name` in the file at `file` leaves the
    /// tree; `None` when none binds it.
    fn outside(&self, file: u32, name: &str) -> Option<bool> {
        let (spec, _) = self.links.imported(file as usize, name)?;
        Some(!self.vocab.js_workspace(spec))
    }

    fn defs_named(&self, name: &str) -> &[At] {
        let all = self.named_defs.get_or_init(|| {
            let mut out: HashMap<&'a str, Vec<At>> = HashMap::new();
            for (i, f) in self.facts.iter().enumerate() {
                if matches!(f.language.as_str(), "typescript" | "javascript") {
                    for (n, d) in f.definitions.iter().enumerate() {
                        let at = (i as u32, n as u32);
                        out.entry(d.simple_name.as_str()).or_default().push(at);
                    }
                }
            }
            out
        });
        all.get(name).map_or(&[], Vec::as_slice)
    }
}

/// The key [`BaseLinks`] gives the class `name` of the file at `file`.
fn key_of(file: u32, name: &str) -> Arc<str> {
    Arc::from(format!("{file}#{name}"))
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
    placed: RefCell<PlacedTypes<'a>>,
    globals: RefCell<HashMap<&'a str, Ty<'a>>>,
    /// The types left to read of the one being read.
    left: Cell<u32>,
}

impl<'t, 'a> View<'t, 'a> {
    fn new(tree: &'t Tree<'a>, at: usize, file: &'a FileFacts, ts: &'a TsFacts) -> Self {
        View {
            tree,
            at: at as u32,
            file,
            ts,
            placed: RefCell::default(),
            globals: RefCell::default(),
            left: Cell::new(0),
        }
    }

    fn read_all(&self) -> Read {
        // Each value stands after those it is read off.
        let mut types: Vec<Ty> = Vec::with_capacity(self.ts.values.len());
        for v in &self.ts.values {
            let ty = self.value(v, &types);
            types.push(ty);
        }
        let objects = self.ts.objects.iter();
        Read {
            calls: self.calls(&types),
            objects: objects.filter_map(|o| self.object(o, &types)).collect(),
        }
    }

    fn calls(&self, types: &[Ty<'a>]) -> Vec<(usize, Settled)> {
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
            let ty = &types[s.on as usize];
            // Read by the propagation already, which knows no tests.
            let typed = (r.typed_receiver || r.retyped_receiver)
                && !r.weak_receiver_type
                && !params.contains(r.receiver_hint.as_str())
                && !self.told_by_test(s.on, ty, types)
                && !matches!(ty, Ty::Class(k, _) if !self.tree.links.declares(LANG, k));
            if typed || self.file.ns_calls.contains_key(&ri) {
                continue;
            }
            out.extend(self.settle(ty, &s.name).map(|s| (ri, s)));
        }
        out
    }

    /// Whether the value `on` has the type `ty` by a test alone.
    fn told_by_test(&self, on: u32, ty: &Ty<'a>, types: &[Ty<'a>]) -> bool {
        let mut v = on;
        while v != TS_NONE
            && let TsValue::Tested(of, ..) = &self.ts.values[v as usize]
        {
            v = *of;
        }
        v != on && *ty != Ty::Unknown && (v == TS_NONE || types[v as usize] != *ty)
    }

    /// What a call of the method `name` on a value of the type `ty` reaches.
    fn settle(&self, ty: &Ty<'a>, name: &str) -> Option<Settled> {
        let (parts, both) = match ty {
            Ty::Both(parts) => (&parts[..], true),
            ty => (parts(ty), false),
        };
        let mut found: Vec<NsCall> = Vec::new();
        // Another type may have the method, or give its own.
        let mut doubtful = false;
        for p in parts {
            let call = match p {
                Ty::Class(key, _) => self.method(key, name),
                _ => None,
            };
            match call {
                Some(c) if found.contains(&c) => {}
                Some(c) => found.push(c),
                None if both && matches!(p, Ty::Object(..)) => {}
                None if both
                    && matches!(p, Ty::Class(k, _) if self.closed_class(k, 0)) => {}
                None => doubtful = true,
            }
        }
        let mut found = found.into_iter();
        if let Some(mut call) = found.next() {
            for other in found {
                call.qn = format!("{}\n{}", call.qn, other.qn);
                call.defs.extend(other.defs);
                doubtful = true;
            }
            call.doubtful |= doubtful;
            return Some(Settled::Method(call));
        }
        if ty.built_in() {
            return self.tree.names.contains(name).then_some(Settled::BuiltIn);
        }
        let outside = parts.iter().find_map(|p| match p {
            Ty::Outside(n) => Some(*n),
            _ => None,
        })?;
        let apart = |p: &Ty| p.built_in() || matches!(p, Ty::Outside(_));
        (parts.iter().all(apart) && self.closed(name))
            .then(|| Settled::Outside(outside.to_string()))
    }

    /// Whether no method `name` of the tree can be one of a type outside it:
    /// each belongs to a class all of whose bases the tree declares.
    fn closed(&self, name: &str) -> bool {
        let tree = self.tree;
        let defs = tree.defs_named(name);
        !defs.is_empty()
            && defs.iter().all(|(file, def)| {
                let f = &tree.facts[*file as usize];
                let d = &f.definitions[*def as usize];
                if matches!(
                    d.variant,
                    DefVariant::FreeFunction | DefVariant::AsyncFunction
                ) {
                    return !d.signature_hint.contains(".prototype.");
                }
                f.language == LANG
                    && tree
                        .links
                        .def_key(f.file, d.start_byte)
                        .is_some_and(|key| self.closed_class(key, 0))
            })
    }

    fn closed_class(&self, key: &str, depth: u32) -> bool {
        let tree = self.tree;
        depth < 8
            && tree.classes.get(key).is_some_and(|at| {
                at.iter().all(|at| {
                    tree.class(*at).is_some_and(|c| {
                        c.bases.iter().all(|b| {
                            matches!(self.read_type(at.0, b, &None),
                                Ty::Class(k, _) if self.closed_class(&k, depth + 1))
                        })
                    })
                })
            })
    }

    /// The types the object literal `o` implements: those of the parameter
    /// it is given to.
    fn object(&self, o: &'a TsObject, types: &[Ty<'a>]) -> Option<AnonymousBody> {
        let arg = o.arg as usize;
        let (file, ty, args) = match &types[o.callee as usize] {
            Ty::Written(file, _, given, args) if !o.constructed => {
                (*file, given.get(arg)?, args.clone())
            }
            Ty::Static(key) if o.constructed => {
                let (file, given) = self.constructor(key, 0)?;
                (file, given.get(arg)?, Some(Arc::from([])))
            }
            _ => return None,
        };
        let mut ty = self.read_type(file, ty, &args);
        for key in &o.path {
            ty = match key.as_str() {
                "" => ty.element(),
                key => self.read(&ty, key),
            };
        }
        let mut bases: Vec<String> = Vec::new();
        for p in parts(&ty) {
            let own = [p.clone()];
            let each = match p {
                Ty::Both(parts) => &parts[..],
                _ => &own[..],
            };
            let names = each.iter().filter_map(|t| match t {
                Ty::Class(key, _) => Some(key_stem(key)),
                Ty::Outside(name) => Some(*name),
                _ => None,
            });
            bases.extend(names.map(str::to_string));
        }
        bases.sort();
        bases.dedup();
        (!bases.is_empty()).then(|| AnonymousBody {
            bases,
            members: o.members.clone(),
        })
    }

    /// What the constructor of the class `key`, or the one it inherits, is
    /// given, and the file that says so.
    fn constructor(&self, key: &str, depth: u32) -> Option<(u32, &'a [TsType])> {
        let at = self.tree.classes.get(key)?;
        for at in at {
            let class = self.tree.class(*at)?;
            if !class.given.is_empty() {
                return Some((at.0, &class.given));
            }
            for b in class.bases.iter().filter(|_| depth < 8) {
                if let Ty::Class(k, _) = self.read_type(at.0, b, &None)
                    && let Some(found) = self.constructor(&k, depth + 1)
                {
                    return Some(found);
                }
            }
        }
        None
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
            base = match tree.links.nearest_settled(LANG, key, declares) {
                Some(base) => Arc::from(base),
                None => self.nearest(key, &None, &declares)?.0,
            };
            &*base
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

    /// The nearest base of the class `key` that `takes` accepts, with the type
    /// arguments the bases on the way write.
    fn nearest(
        &self,
        key: &str,
        args: &Args<'a>,
        takes: &dyn Fn(&str) -> bool,
    ) -> Option<(Arc<str>, Args<'a>)> {
        let mut seen: HashSet<Arc<str>> = HashSet::from([Arc::from(key)]);
        let mut open: Vec<(Arc<str>, Args<'a>)> = vec![(Arc::from(key), args.clone())];
        let mut at = 0;
        while at < open.len() {
            let (key, args) = open[at].clone();
            at += 1;
            for decl in self.tree.classes.get(&key).into_iter().flatten() {
                for b in self.tree.class(*decl).map_or(&[][..], |c| &c.bases) {
                    let Ty::Class(k, a) = self.read_type(decl.0, b, &args) else {
                        continue;
                    };
                    if takes(&k) {
                        return Some((k, a));
                    }
                    if seen.len() < MAX_BASES && seen.insert(k.clone()) {
                        open.push((k, a));
                    }
                }
            }
        }
        None
    }

    fn value(&self, v: &'a TsValue, types: &[Ty<'a>]) -> Ty<'a> {
        let get = |v: &u32| match *v {
            TS_NONE => Ty::Unknown,
            v => types[v as usize].clone(),
        };
        match v {
            TsValue::Null => Ty::Null,
            TsValue::Of(ty) => self.read_type(self.at, ty, &None),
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
            TsValue::Index(on, at) => {
                let on = get(on);
                union(parts(&on).iter().map(|on| match (on, at) {
                    (Ty::Tuple(parts), Some(i)) => {
                        parts.get(*i as usize).cloned().unwrap_or(Ty::Unknown)
                    }
                    (Ty::Record(t), _) => (**t).clone(),
                    (t, _) if t.listed() => t.element(),
                    _ => Ty::Unknown,
                }))
            }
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
                let callee = get(callee);
                if let Ty::Written(file, ret, _, given) = callee {
                    return self.read_type(file, ret, &given);
                }
                let returns = |t: Ty<'a>| match t {
                    Ty::Written(file, ret, _, given) => {
                        Ty::Function(Arc::new(self.read_type(file, ret, &given)))
                    }
                    t => t,
                };
                let args: Vec<Ty> = args.iter().map(|a| returns(get(a))).collect();
                result(&callee, &args)
            }
            TsValue::New(ty, first) => match self.read_type(self.at, ty, &None) {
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
            TsValue::Param(of, arg, index) => {
                let mut of = get(of);
                if let Ty::Written(file, _, given, args) = &of
                    && *arg != TS_NONE
                {
                    let Some(ty) = given.get(*arg as usize) else {
                        return Ty::Unknown;
                    };
                    of = self.read_type(*file, ty, args);
                } else if *arg != TS_NONE {
                    return given(&of, *arg, *index);
                }
                match of {
                    Ty::Written(file, _, given, args) => given
                        .get(*index as usize)
                        .map_or(Ty::Unknown, |t| self.read_type(file, t, &args)),
                    _ => Ty::Unknown,
                }
            }
            TsValue::Tested(v, test, holds) => {
                let passes = match &**test {
                    TsTest::Passes(by) => get(by),
                    _ => Ty::Unknown,
                };
                self.tested(get(v), test, passes, *holds)
            }
            TsValue::Either(a, b) => match (get(a), get(b)) {
                (Ty::Null, t) | (t, Ty::Null) => t,
                // `xs ?? []`
                (a, b) => union([a, b].into_iter()),
            },
            TsValue::List(parts) => {
                let parts: Vec<Ty> = parts.iter().map(get).collect();
                Ty::Mixed(parts.into())
            }
        }
    }

    /// The type of a value of the type `was` where `test` holds or not.
    /// `passes` is that of the function the test calls.
    fn tested(
        &self,
        was: Ty<'a>,
        test: &'a TsTest,
        passes: Ty<'a>,
        holds: bool,
    ) -> Ty<'a> {
        let keep = |f: &dyn Fn(&Ty<'a>) -> bool| {
            let kept = parts(&was).iter().filter(|t| f(t)).cloned();
            match union(kept) {
                Ty::Unknown => was.clone(),
                t => t,
            }
        };
        match test {
            TsTest::Is(ty) => self.told(&was, self.read_type(self.at, ty, &None), holds),
            TsTest::Passes(_) => match passes {
                Ty::Guard(t) => self.told(&was, (*t).clone(), holds),
                _ => was,
            },
            TsTest::Array => match (&was, holds) {
                (Ty::Unknown, true) => Ty::Unknown,
                _ => keep(&|t| t.listed() == holds),
            },
            TsTest::Typeof(ty) => match (&**ty, holds) {
                ("object", true) => {
                    keep(&|t| !t.plain() && !matches!(t, Ty::Function(_) | Ty::Guard(_)))
                }
                ("function", true) => keep(&|t| !t.plain() && !t.listed()),
                ("function", false) => {
                    keep(&|t| !matches!(t, Ty::Function(_) | Ty::Written(..)))
                }
                ("string" | "number" | "boolean" | "symbol" | "bigint", true) => {
                    Ty::Primitive
                }
                ("string" | "number" | "boolean" | "symbol" | "bigint", false) => {
                    keep(&|t| !t.plain())
                }
                _ => was,
            },
            TsTest::Member(name, to) => {
                keep(&|t| match self.is_literal(&self.read(t, name), to) {
                    Some(is) => is == holds,
                    None => true,
                })
            }
            TsTest::Truthy(name) => keep(&|t| match self.read(t, name) {
                Ty::Literal(l) => !matches!(l, "false" | "0" | "''" | "``") == holds,
                _ => true,
            }),
        }
    }

    /// Whether a value of the type `ty` is the literal `to`, where that is
    /// certain.
    fn is_literal(&self, ty: &Ty<'a>, to: &str) -> Option<bool> {
        let enum_of = |n: &str| n.rsplit_once('.').map(|(e, _)| e.to_string());
        let one = |t: &Ty| match t {
            Ty::Literal(l) if !to.contains('.') || to.starts_with(['\'', '`']) => {
                Some(*l == to)
            }
            Ty::Tag(l) if *l == to => Some(true),
            Ty::Tag(l) if enum_of(l) == enum_of(to) => Some(false),
            _ => None,
        };
        let mut all = parts(ty).iter().map(one);
        let first = all.next()??;
        all.all(|t| t == Some(first)).then_some(first)
    }

    /// `was` where the value is a `ty`, or is none.
    fn told(&self, was: &Ty<'a>, ty: Ty<'a>, holds: bool) -> Ty<'a> {
        if ty == Ty::Unknown {
            return if holds { ty } else { was.clone() };
        }
        // `x is A & { open: true }`, some of it unread, of an `A`.
        if let (true, Ty::Both(of)) = (holds, &ty)
            && of.contains(&Ty::Unknown)
            && of.contains(was)
        {
            return was.clone();
        }
        let is = |t: &Ty<'a>| parts(&ty).iter().any(|of| self.is_a(t, of));
        let kept: Vec<Ty> = parts(was)
            .iter()
            .filter(|t| is(t) == holds)
            .cloned()
            .collect();
        match (holds, kept.is_empty()) {
            (_, false) => union(kept.into_iter()),
            (true, true) => ty,
            (false, true) => Ty::Unknown,
        }
    }

    fn is_a(&self, ty: &Ty<'a>, of: &Ty<'a>) -> bool {
        match (ty, of) {
            (Ty::Class(a, _), Ty::Class(b, _)) => {
                self.tree.links.kinship(LANG, a, b) == Kinship::Ancestor
            }
            (a, b) => a == b,
        }
    }

    /// The type `ty`, as the file at `file` writes it; `args` are those of
    /// the class or alias it stands in.
    fn read_type(&self, file: u32, ty: &'a TsType, args: &Args<'a>) -> Ty<'a> {
        self.left.set(MAX_READ);
        self.lower(file, ty, args, 0)
    }

    fn lower(&self, file: u32, ty: &'a TsType, args: &Args<'a>, depth: u32) -> Ty<'a> {
        let left = self.left.get();
        if depth > TYPE_DEPTH || left == 0 {
            return Ty::Unknown;
        }
        self.left.set(left - 1);
        let low = |t: &'a TsType| self.lower(file, t, args, depth + 1);
        match ty {
            TsType::Unknown => Ty::Unknown,
            TsType::Primitive => Ty::Primitive,
            TsType::Literal(l) => Ty::Literal(l),
            TsType::Array(t) => array(low(t)),
            TsType::Tuple(parts) => Ty::Tuple(parts.iter().map(low).collect()),
            TsType::Object(fields) => Ty::Object(file, fields, args.clone()),
            TsType::Function(ret, given) => Ty::Written(file, ret, given, args.clone()),
            TsType::Guard(t) => Ty::Guard(Arc::new(low(t))),
            TsType::Union(parts) => union(parts.iter().map(low)),
            TsType::Both(parts) => {
                let parts: Vec<Ty> = parts.iter().map(low).collect();
                match parts.iter().all(|t| *t == Ty::Unknown) {
                    true => Ty::Unknown,
                    false => Ty::Both(parts.into()),
                }
            }
            TsType::Param(i, bound) => match args {
                Some(given) => given.get(*i as usize).cloned().unwrap_or(Ty::Unknown),
                None => low(bound),
            },
            TsType::Named(name, written) => {
                let given: Vec<Ty> = written.iter().map(low).collect();
                self.named(file, name, given, depth)
            }
        }
    }

    fn named(&self, file: u32, name: &'a str, args: Vec<Ty<'a>>, depth: u32) -> Ty<'a> {
        let f = &self.tree.facts[file as usize];
        let Some(ts) = f.typescript.as_deref() else {
            return Ty::Unknown;
        };
        let alias = |file: u32, t: &'a TsType, args: Vec<Ty<'a>>| {
            self.lower(file, t, &Some(args.into()), depth + 1)
        };
        if let Some((_, t)) = ts.aliases.iter().find(|(n, _)| n == name) {
            return alias(file, t, args);
        }
        let own = |n: &str| {
            ts.type_names
                .binary_search_by(|o| o.as_str().cmp(n))
                .is_ok()
        };
        let head = name.split('.').next().unwrap_or(name);
        // An alias another file of the tree declares. Before the classes, as
        // a namespace of its name counts as one.
        let known = self
            .tree
            .aliases
            .get(name.rsplit('.').next().unwrap_or(name));
        let known = known.map_or(&[][..], Vec::as_slice);
        let mut unread = false;
        if !known.is_empty() && own(head) && self.tree.outside(file, head) != Some(true) {
            let of = |file: usize, n: &str| {
                !n.contains('.') && known.iter().any(|(f, _)| *f as usize == file)
            };
            match self.exported(file, name, &of) {
                Found::At(at, _) => {
                    let mut here = known.iter().filter(|(f, _)| *f == at);
                    if let (Some((_, t)), None) = (here.next(), here.next()) {
                        return alias(at, t, args);
                    }
                }
                Found::Nowhere => {}
                Found::Unread => unread = true,
            }
        }
        if let Some(key) = self.placed(file, name) {
            let args = self.defaults(&key, args, depth);
            return Ty::Class(key, Some(args.into()));
        }
        if own(head) {
            if self.tree.outside(file, head) == Some(true) {
                // What an alias outside the tree makes of a type of the tree
                // is not known (`Mocked<A>`).
                let apart = |t: &Ty| t.plain() || matches!(t, Ty::Outside(_));
                return match args.iter().all(apart) {
                    true => Ty::Outside(name),
                    false => Ty::Unknown,
                };
            }
            if unread
                && let [(at, t)] = known
                && *at != file
                && self.tree.outside(file, name) == Some(false)
            {
                return alias(*at, t, args);
            }
            return match name.contains('.') {
                true => Ty::Tag(name),
                false => Ty::Unknown,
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

    /// The interface without a method `name` is in the file at `file`.
    fn placed_interface(&self, file: u32, name: &str) -> Option<Arc<str>> {
        let classes = &self.tree.classes;
        let own = key_of(file, name);
        if classes.contains_key(&own) {
            return Some(own);
        }
        let head = name.split('.').next().unwrap_or(name);
        if self.tree.outside(file, head) != Some(false) {
            return None;
        }
        let holds = |f: usize, n: &str| classes.contains_key(&key_of(f as u32, n));
        match self.exported(file, name, &holds) {
            Found::At(file, name) => Some(key_of(file, &name)),
            _ => None,
        }
    }

    /// `args`, and what the class `key` says of those left out.
    fn defaults(&self, key: &str, mut args: Vec<Ty<'a>>, depth: u32) -> Vec<Ty<'a>> {
        // `new C()` infers its own.
        if matches!(args.as_slice(), [Ty::Unknown]) {
            return args;
        }
        for at in self.tree.classes.get(key).into_iter().flatten() {
            let given = self.tree.class(*at).map_or(&[][..], |c| &c.defaults);
            for t in given.iter().skip(args.len()) {
                let so_far = Some(Arc::from(args.as_slice()));
                args.push(self.lower(at.0, t, &so_far, depth + 1));
            }
        }
        args
    }

    /// The file and the name in it that the path `written` (`list`,
    /// `ns.list`) of the file at `file` leads to by its import, of those
    /// `holds` takes.
    fn exported(
        &self,
        file: u32,
        written: &str,
        holds: &dyn Fn(usize, &str) -> bool,
    ) -> Found {
        let links = self.tree.links;
        let mut path: Vec<&str> = written.split('.').collect();
        let Some((spec, name)) = links.imported(file as usize, path[0]) else {
            return Found::Unread;
        };
        let files = links.modules(LANG, file as usize, spec, name);
        if files.is_empty() {
            return Found::Unread;
        }
        match name {
            Some(name) => path[0] = name,
            None => {
                path.remove(0);
            }
        }
        let mut unread: Vec<String> = Vec::new();
        match links.exported(LANG, &files, &path, &mut unread, holds) {
            Some((file, name)) => Found::At(file as u32, name),
            // A package of the tree, whose entry file is not known here.
            None if unread.iter().any(|s| self.tree.vocab.js_workspace(s)) => {
                Found::Unread
            }
            None => Found::Nowhere,
        }
    }

    fn placed(&self, file: u32, name: &'a str) -> Option<Arc<str>> {
        if let Some(known) = self.placed.borrow().get(&(file, name)) {
            return known.clone();
        }
        let placed = self
            .tree
            .place(&self.tree.facts[file as usize], name)
            .or_else(|| self.placed_interface(file, name));
        self.placed
            .borrow_mut()
            .insert((file, name), placed.clone());
        placed
    }

    /// The value of a name the file's scopes do not bind.
    fn global(&self, name: &'a str) -> Ty<'a> {
        if let Some(known) = self.globals.borrow().get(name) {
            return known.clone();
        }
        let ty = self.read_global(name);
        self.globals.borrow_mut().insert(name, ty.clone());
        ty
    }

    fn read_global(&self, name: &'a str) -> Ty<'a> {
        if let Some(key) = self.placed(self.at, name) {
            return Ty::Static(key);
        }
        let own = &self.ts.type_names;
        if own.binary_search_by(|n| n.as_str().cmp(name)).is_err() {
            return match name {
                "Object" | "Array" | "Promise" => Ty::Global(name),
                _ => Ty::Unknown,
            };
        }
        if let Some(ty) = self.named_in(self.at, name) {
            return ty;
        }
        let links = self.tree.links;
        let Some((spec, taken)) = links.imported(self.at as usize, name) else {
            return Ty::Unknown;
        };
        if self.tree.outside(self.at, name) == Some(true) {
            return Ty::Unknown;
        }
        if taken.is_none() {
            // `import * as ns`.
            return match links.modules(LANG, self.at as usize, spec, None).as_slice() {
                [one] => Ty::Module(*one as u32),
                _ => Ty::Unknown,
            };
        }
        let holds = |file: usize, name: &str| {
            let of = self.tree.named.get(name).into_iter().flatten();
            of.into_iter().any(|(f, _)| *f as usize == file)
        };
        match self.exported(self.at, name, &holds) {
            Found::At(file, name) => return self.named_there(file, &name),
            Found::Nowhere => return Ty::Unknown,
            Found::Unread => {}
        }
        // What every file of the tree with such a name agrees on.
        let Some(of) = self.tree.named.get(name).filter(|v| v.len() <= MAX_NAMED) else {
            return Ty::Unknown;
        };
        let mut types = of
            .iter()
            .filter(|(file, _)| *file != self.at)
            .map(|(file, t)| self.read_type(*file, t, &Some(Arc::from([]))));
        match types.next() {
            Some(t) if types.all(|o| o == t) => t,
            _ => Ty::Unknown,
        }
    }

    /// The type of the variable or function `name` of the file at `file`,
    /// unknown when its declarations differ.
    fn named_in(&self, file: u32, name: &str) -> Option<Ty<'a>> {
        let of = self.tree.named.get(name)?;
        // In the order of the files.
        let from = of.partition_point(|(f, _)| *f < file);
        let mut of = of[from..].iter().take_while(|(f, _)| *f == file);
        let (_, first) = of.next()?;
        Some(match of.next() {
            None => self.read_type(file, first, &Some(Arc::from([]))),
            Some(_) => Ty::Unknown,
        })
    }

    fn named_there(&self, file: u32, name: &str) -> Ty<'a> {
        self.named_in(file, name).unwrap_or(Ty::Unknown)
    }

    /// `on.name`.
    fn read(&self, on: &Ty<'a>, name: &'a str) -> Ty<'a> {
        let there = |(file, ty): (u32, &'a TsType)| {
            self.read_type(file, ty, &Some(Arc::from([])))
        };
        match on {
            Ty::Class(key, args) => {
                let own = self.declared(key, name).map(|m| (m, args.clone()));
                let inherited = || {
                    let declares = |k: &str| self.declared(k, name).is_some();
                    let (base, args) = self.nearest(key, args, &declares)?;
                    Some((self.declared(&base, name)?, args))
                };
                own.or_else(inherited)
                    .map_or(Ty::Unknown, |((file, ty), args)| {
                        self.read_type(file, ty, &args)
                    })
            }
            Ty::Static(key) => self
                .tree
                .classes
                .get(key)
                .and_then(|of| self.member(of, name, true))
                .map_or(Ty::Unknown, there),
            Ty::Local(file, class, is_static) => self
                .member(&[(*file, *class)], name, *is_static)
                .map_or(Ty::Unknown, there),
            Ty::Module(file) => {
                let links = self.tree.links;
                let from = [*file as usize];
                let holds = |file: usize, name: &str| {
                    let of = self.tree.named.get(name).into_iter().flatten();
                    of.into_iter().any(|(f, _)| *f as usize == file)
                };
                match links.exported(LANG, &from, &[name], &mut Vec::new(), &holds) {
                    Some((file, name)) => self.named_there(file as u32, &name),
                    None => links
                        .class_exported(LANG, *file as usize, name)
                        .map_or(Ty::Unknown, |key| Ty::Static(Arc::from(key))),
                }
            }
            Ty::Object(file, fields, args) => fields
                .iter()
                .find(|(n, _)| n == name)
                .map_or(Ty::Unknown, |(_, t)| self.read_type(*file, t, args)),
            Ty::Union(parts) => union(parts.iter().map(|p| self.read(p, name))),
            Ty::Both(parts) => {
                // One part declares it, and no part is unknown.
                let open =
                    |t: &Ty| !matches!(t, Ty::Class(..) | Ty::Object(..) | Ty::Record(_));
                if parts.iter().any(open) {
                    return Ty::Unknown;
                }
                let mut known = parts
                    .iter()
                    .map(|p| self.read(p, name))
                    .filter(|t| *t != Ty::Unknown);
                match (known.next(), known.next()) {
                    (Some(t), None) => t,
                    _ => Ty::Unknown,
                }
            }
            Ty::Record(t) => (**t).clone(),
            Ty::Unknown
            | Ty::Null
            | Ty::Tag(_)
            | Ty::Function(_)
            | Ty::Written(..)
            | Ty::Guard(_)
            | Ty::Method(..) => Ty::Unknown,
            _ if matches!(name, "length" | "size") && on.built_in() => Ty::Primitive,
            on => Ty::Method(Arc::new(on.clone()), name),
        }
    }
}

/// Where a name an import binds leads.
enum Found {
    /// The file, and the name there.
    At(u32, String),
    /// The module was found, and exports nothing of the name that is asked
    /// for.
    Nowhere,
    /// The module, or one of the tree it hands on, was not found.
    Unread,
}

fn array<'a>(t: Ty<'a>) -> Ty<'a> {
    Ty::Array(Arc::new(t))
}

/// What `entries()` gives.
fn pairs<'a>(k: Ty<'a>, v: Ty<'a>) -> Ty<'a> {
    Ty::Iter(Arc::new(Ty::Tuple(Arc::new([k, v]))))
}

/// Parameter `index` of the function that is argument `arg` of a call of
/// `callee`.
fn given<'a>(callee: &Ty<'a>, arg: u32, index: u32) -> Ty<'a> {
    let Ty::Method(on, name) = callee else {
        return Ty::Unknown;
    };
    let on = match &**on {
        Ty::Mixed(parts) | Ty::Tuple(parts) => array(same(parts)),
        t => t.clone(),
    };
    match (&on, *name, arg, index) {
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

/// What a call of `callee` gives.
fn result<'a>(callee: &Ty<'a>, args: &[Ty<'a>]) -> Ty<'a> {
    let (on, name) = match callee {
        Ty::Function(t) => return (**t).clone(),
        Ty::Method(on, name) => (&**on, *name),
        _ => return Ty::Unknown,
    };
    let first = args.first();
    let returned = || match first {
        Some(Ty::Function(t)) => (**t).clone(),
        _ => Ty::Unknown,
    };
    match (on, name) {
        // With an argument it may give back what it is handed, or asked for.
        (Ty::Outside(_), _) if args.is_empty() => on.clone(),
        (Ty::Array(t), _) => match name {
            "at" | "pop" | "shift" => (**t).clone(),
            // `x is B` makes the element a `B`.
            "find" | "findLast" | "filter" => {
                let of = match first {
                    Some(Ty::Function(_)) => (**t).clone(),
                    Some(Ty::Guard(t)) => (**t).clone(),
                    _ => return Ty::Unknown,
                };
                match (name, of) {
                    ("filter", Ty::Unknown) => Ty::Unknown,
                    ("filter", of) => array(of),
                    (_, of) => of,
                }
            }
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
            "join" | "includes" | "indexOf" | "push" | "some" | "every" => Ty::Primitive,
            _ => Ty::Unknown,
        },
        (Ty::Mixed(parts), "map" | "filter" | "slice" | "find" | "concat") => {
            match same(parts) {
                Ty::Unknown => Ty::Unknown,
                t => result(&Ty::Method(Arc::new(array(t)), name), args),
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
        (Ty::Global(of), _) => match (*of, name, first) {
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
            ("Promise", "all", Some(Ty::Mixed(parts))) => {
                Ty::Promise(Arc::new(Ty::Tuple(parts.iter().map(Ty::awaited).collect())))
            }
            _ => Ty::Unknown,
        },
        _ => Ty::Unknown,
    }
}
