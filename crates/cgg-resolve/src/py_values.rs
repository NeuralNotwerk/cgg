//! Python: a method called on a value no name of a class stands beside
//! (`xs[0].run()`, `for x in repo.all(): x.run()`, `with store() as s:
//! s.run()`), typed by the annotations and constructions it is read
//! through.
//!
//! `cgg_lang::py_values` records each such value by the values it is read
//! off. [`settle`] follows them: names through the modules that import
//! them, attributes and methods through the classes that declare them, and
//! what the built-in collections give of their type arguments
//! ([`cgg_core::stdlib::python_types`]). A class of the tree settles the
//! call on the method it declares or inherits
//! ([`FileFacts::ns_calls`]). A value that can only come from outside the
//! tree makes it a [`FileFacts::dep_receivers`] entry, which no method of
//! the tree is called on. Every other call stays as it was: most values of
//! a Python program are not annotated, and one whose type is not settled
//! is not known to be anything.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path};
use std::sync::{Arc, OnceLock};

use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{FileId, ResolverId};
use cgg_core::py_types::{
    PY_NONE, PyBound, PyFunction, PyHeld, PyType, PyValue, PyValues,
};
use cgg_core::stdlib::python_types as std_types;
use cgg_core::stdlib::python_types::{PyBuiltin, PyGives, PyMeans};
use cgg_core::{DefRecord, FileFacts, NsCall, classify_test_file};
use rayon::prelude::*;

/// How many modules a name is followed through, and how many values one is
/// read off in other files.
const MAX_HOPS: u8 = 6;
/// How deep a type that is followed nests.
const ARG_DEPTH: usize = 4;
/// Classes one inherits from.
const MAX_BASES: usize = 64;
/// Types a value may be one of.
const MAX_ANY: usize = 5;
/// Values followed to one that is not known.
const MAX_DEEP: usize = 8;
/// Values of a field made from the field itself.
const MAX_MADE: usize = 16;

/// A class, by its module and its place in [`PyValues::classes`].
type Class = (u32, u32);
type Args = Arc<[Ty]>;
/// The class of an object, and its type arguments where they are known.
type Of = (Class, Option<Args>);

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Null,
    Instance(Class, Option<Args>),
    Type(Class),
    /// A function, and what it is read off.
    Function(u32, u32, Option<Of>),
    /// Any of these, each known.
    Any(Args),
    /// What `TypeVar("T")` gives, and a type written with it.
    Variable,
    Parameter(Arc<str>),
    /// A module or package of the tree, by its dotted path.
    Module(Arc<str>),
    /// A module, class or function outside the tree, by its path.
    OutsideName(Arc<str>),
    /// A value from outside the tree.
    Outside(Arc<Outside>),
    OutsideMember(Arc<Outside>),
    /// A value of a built-in type, by its name in [`std_types`].
    Std(&'static str, Args),
    StdMember(Arc<Ty>, Arc<str>),
    /// A built-in function or type.
    Builtin(PyBuiltin),
    Tuple(Args),
    /// What `await` and `with` give of it.
    Awaited(Arc<Ty>),
    Manager(Arc<Ty>),
    /// `Self`, before the class is known.
    Own,
}

#[derive(Clone, Debug, PartialEq)]
struct Outside {
    /// The type, or what the value is read off.
    path: Arc<str>,
    /// Built by a call of the type: no subclass's.
    exact: bool,
    /// Read off an attribute of another: what the program puts there is
    /// its own.
    read: bool,
}

/// A type, and whether nothing can make it another.
#[derive(Clone, Debug, PartialEq)]
struct Val {
    ty: Ty,
    sure: bool,
}

/// The methods of other classes that may run for a call of a class's.
enum Others {
    None,
    These(Vec<(FileId, u32)>),
    TooMany,
}

const UNKNOWN: Val = Val {
    ty: Ty::Unknown,
    sure: true,
};

fn sure(ty: Ty) -> Val {
    Val { ty, sure: true }
}

fn none() -> Args {
    Arc::from([])
}

fn plain_value(kind: &'static str) -> Ty {
    Ty::Std(kind, none())
}

fn depth(ty: &Ty) -> usize {
    1 + match ty {
        Ty::Std(_, args) | Ty::Tuple(args) | Ty::Any(args) => {
            args.iter().map(depth).max()
        }
        Ty::Instance(_, Some(args)) => args.iter().map(depth).max(),
        Ty::Awaited(t) | Ty::Manager(t) | Ty::StdMember(t, _) => Some(depth(t)),
        _ => None,
    }
    .unwrap_or(0)
}

fn bounded(ty: Ty) -> Ty {
    match ty {
        ty if depth(&ty) <= ARG_DEPTH => ty,
        Ty::Instance(c, _) => Ty::Instance(c, None),
        _ => Ty::Unknown,
    }
}

fn of_one(kind: &'static str, element: Ty) -> Ty {
    bounded(Ty::Std(kind, [element].into()))
}

fn of_two(kind: &'static str, key: Ty, value: Ty) -> Ty {
    bounded(Ty::Std(kind, [key, value].into()))
}

/// Whether nothing of the tree, nor anything unknown, is in a value.
fn plain(ty: &Ty) -> bool {
    match ty {
        Ty::Null | Ty::Outside(_) | Ty::OutsideName(_) => true,
        Ty::Std(_, args) | Ty::Tuple(args) | Ty::Any(args) => args.iter().all(plain),
        _ => false,
    }
}

/// Whether nothing, or only that a library gave it, is known of a value.
fn is_vague(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown | Ty::OutsideMember(_) => true,
        Ty::Outside(o) => !o.exact,
        _ => false,
    }
}

/// Whether a value is of a class of the tree, or may be.
fn is_ours(ty: &Ty) -> bool {
    match ty {
        Ty::Instance(..) => true,
        Ty::Any(of) => of.iter().any(is_ours),
        _ => false,
    }
}

/// The type of several values, or each of their types; `None` says nothing.
fn agreed(of: impl IntoIterator<Item = Val>) -> Val {
    let mut out: Vec<Ty> = Vec::new();
    let mut all_sure = true;
    for v in of {
        let several = match &v.ty {
            Ty::Null => continue,
            Ty::Unknown => return UNKNOWN,
            Ty::Any(of) => of.clone(),
            _ => [v.ty.clone()].into(),
        };
        all_sure &= v.sure;
        for ty in several.iter() {
            if out.contains(ty) {
                continue;
            }
            // One class, of what is not known in one of them.
            if let Ty::Instance(c, args) = ty
                && let Some(o) = out.iter_mut().find(|o| {
                    matches!(o, Ty::Instance(o, of)
                        if o == c && (of.is_none() || args.is_none()))
                })
            {
                *o = Ty::Instance(*c, None);
                continue;
            }
            out.push(ty.clone());
        }
        if out.len() > MAX_ANY {
            return UNKNOWN;
        }
    }
    let ty = match out.len() {
        0 => return sure(Ty::Null),
        1 => out.remove(0),
        _ => Ty::Any(out.into()),
    };
    Val { ty, sure: all_sure }
}

/// Whether a type parameter is in it.
fn is_open(ty: &Ty) -> bool {
    match ty {
        Ty::Parameter(_) => true,
        Ty::Std(_, args)
        | Ty::Tuple(args)
        | Ty::Any(args)
        | Ty::Instance(_, Some(args)) => args.iter().any(is_open),
        Ty::Awaited(t) | Ty::Manager(t) => is_open(t),
        _ => false,
    }
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

fn head(path: &str) -> &str {
    path.split('.').next().unwrap_or(path)
}

/// `orig` under the module `spec`.
fn joined(spec: &str, orig: &str) -> String {
    let dot = if spec.ends_with('.') { "" } else { "." };
    format!("{spec}{dot}{orig}")
}

struct Module<'a> {
    facts: &'a FileFacts,
    values: Option<&'a PyValues>,
    /// `pkg/reg.py` and `pkg/reg/__init__.py` are `pkg.reg`.
    path: Vec<String>,
    /// The directory it is in.
    dir: Vec<String>,
    bound: HashMap<&'a str, Vec<&'a PyBound>>,
    /// The functions of each class, by name.
    methods: Vec<HashMap<&'a str, Vec<u32>>>,
    /// A test file.
    test: bool,
    /// The definitions by where they start.
    by_start: OnceLock<HashMap<u32, &'a DefRecord>>,
}

/// What a class has in its line of bases.
#[derive(Clone, Debug, PartialEq)]
enum Base {
    Class(Class),
    Outside(Arc<str>),
    Std(Ty),
    /// A `Protocol`: a class with its methods need not name it.
    Shape,
    Unknown,
}

struct World<'a> {
    modules: Vec<Module<'a>>,
    by_last: HashMap<String, Vec<u32>>,
    /// Names of the tree's directories and modules.
    names: HashSet<String>,
    packages: HashSet<Vec<String>>,
    /// Attributes some file assigns on an object that is not its own.
    assigned: HashSet<&'a str>,
    /// Names some file assigns on what it imports (`module.name = …`): the
    /// file, and there the values of `module` and of what it is given.
    patched: HashMap<&'a str, Vec<(u32, u32, u32)>>,
    /// The classes that declare a function, by its name.
    declaring: HashMap<&'a str, Vec<Class>>,
    /// Names of functions outside every class.
    functions: HashSet<&'a str>,
    /// What each class inherits from, in the order its members are looked
    /// up.
    lines: HashMap<Class, Arc<[Base]>>,
    /// The classes derived from each.
    below: HashMap<Class, Vec<Class>>,
    /// What a class and those derived from it have in their lines that is
    /// no class of the tree.
    lent: HashMap<Class, Vec<Base>>,
}

fn components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(str::to_string),
            _ => None,
        })
        .collect()
}

/// What a call gets.
enum Settled {
    To(NsCall),
    Outside(String),
    /// What type propagation found is only one of what it may be.
    Doubtful,
}

/// The calls only what a file does with its values makes certain: not those
/// of a field of `self` whose class is written where it is set, by a call of
/// a name (`self.store = Store()`) or an annotation.
pub(crate) fn newly_certain(facts: &[FileFacts]) -> HashSet<(FileId, u32)> {
    let mut out = HashSet::new();
    for f in facts {
        let Some(values) = f.py_values.as_ref() else {
            continue;
        };
        let value = |v: u32| values.values.get(v as usize);
        let written = |on: u32| -> bool {
            let on = match value(on) {
                Some(PyValue::Given(_, on)) => *on,
                _ => on,
            };
            let Some(PyValue::Member(of, name)) = value(on) else {
                return false;
            };
            let Some(PyValue::This(c)) = value(*of) else {
                return false;
            };
            let class = values.classes.get(*c as usize);
            let mut held = class
                .into_iter()
                .flat_map(|c| &c.fields)
                .filter(|f| f.name == *name)
                .peekable();
            held.peek().is_some()
                && held.all(|f| match &f.is {
                    PyHeld::Written(_) => true,
                    PyHeld::Value(v) => matches!(
                        value(*v),
                        Some(PyValue::Call(of, _))
                            if matches!(value(*of), Some(PyValue::Name(_)))
                    ),
                })
        };
        let known: HashSet<u32> = values
            .sites
            .iter()
            .filter(|s| written(s.on))
            .map(|s| s.site_byte)
            .collect();
        let sites = f.ns_calls.keys().filter_map(|i| f.references.get(*i));
        out.extend(
            sites
                .filter(|r| !known.contains(&r.site_byte))
                .map(|r| (f.file, r.site_byte)),
        );
    }
    out
}

/// Settles the calls of [`PyValues::sites`].
///
/// `fanout_cap`: how many methods a call may be given where a derived class
/// answers it too.
pub fn settle(facts: &mut [FileFacts], fanout_cap: usize) {
    let any = |f: &FileFacts| f.py_values.as_ref().is_some_and(|v| !v.sites.is_empty());
    if !facts.iter().any(any) {
        return;
    }
    let settled: Vec<Vec<(usize, Settled)>> = {
        let mut world = World::build(facts);
        world.inherit();
        let at: HashMap<_, _> = world
            .modules
            .iter()
            .enumerate()
            .map(|(i, m)| (m.facts.file, i as u32))
            .collect();
        facts
            .par_iter()
            .map(|f| match at.get(&f.file) {
                Some(m) => Eval::new(&world, *m).run(fanout_cap),
                None => Vec::new(),
            })
            .collect()
    };
    for (f, settled) in facts.iter_mut().zip(settled) {
        for (ri, to) in settled {
            match to {
                Settled::To(call) => {
                    f.references[ri].weak_receiver_type = false;
                    f.ns_calls.insert(ri, call);
                }
                Settled::Outside(path) => {
                    f.dep_receivers.insert(ri, path);
                }
                Settled::Doubtful => f.references[ri].weak_receiver_type = true,
            }
        }
    }
}

/// Classes looked at for one `Protocol`, and those that may fit it: more
/// have its methods by chance (`def run(self)`).
const MAX_DECLARING: usize = 2000;
const MAX_FITTING: usize = 64;

/// `Via::Dynamic` edges from the methods of a `Protocol` to those of the
/// classes that have its every method and do not name it: any of them may
/// be passed for it. Those that name it are the inheritance pass's.
pub fn protocol_fanout(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let names_one =
        |t: &PyType| matches!(t, PyType::Named(n, _) if last(n) == "Protocol");
    let any = |f: &FileFacts| {
        let classes = f.py_values.iter().flat_map(|v| &v.classes);
        classes.into_iter().any(|c| c.bases.iter().any(names_one))
    };
    if !facts.iter().any(any) {
        return Vec::new();
    }
    let mut world = World::build(facts);
    world.inherit();
    let method = |(m, c): Class, name: &str| {
        let found = world.modules[m as usize].methods[c as usize].get(name)?;
        let f = world.function(m, *found.last()?)?;
        let declares = |d: &String| matches!(d.as_str(), "abstractmethod" | "overload");
        let file = world.modules[m as usize].facts.file;
        Some(((file, f.start_byte), f.decorators.iter().any(declares)))
    };
    // What a class has under a name, its own or a base's.
    let has = |c: Class, name: &str| {
        let line = world.lines.get(&c)?;
        line.iter().find_map(|b| match b {
            Base::Class(b) => method(*b, name),
            _ => None,
        })
    };
    let mut pairs: Vec<((FileId, u32), (FileId, u32))> = Vec::new();
    for (m, module) in world.modules.iter().enumerate() {
        for (c, methods) in module.methods.iter().enumerate() {
            let shape = (m as u32, c as u32);
            if methods.is_empty() || !world.is_protocol(shape) {
                continue;
            }
            let mut names: Vec<&str> = methods.keys().copied().collect();
            names.sort_unstable();
            // The classes that declare the rarest, and those below them.
            let rarest = names.iter().map(|n| &world.declaring[n]);
            let Some(rarest) = rarest.min_by_key(|c| c.len()) else {
                continue;
            };
            let mut classes: Vec<Class> = rarest.clone();
            for c in rarest {
                classes.extend(world.below.get(c).into_iter().flatten());
            }
            classes.sort_unstable();
            classes.dedup();
            if classes.len() > MAX_DECLARING {
                continue;
            }
            let mut fitting = Vec::new();
            for class in classes {
                let test = world.modules[class.0 as usize].test && !module.test;
                let line = world.lines.get(&class).map_or(&[][..], |l| l);
                if test
                    || world.is_protocol(class)
                    || line.contains(&Base::Class(shape))
                    || !names.iter().all(|n| has(class, n).is_some())
                {
                    continue;
                }
                fitting.push(class);
                if fitting.len() > MAX_FITTING {
                    break;
                }
            }
            if fitting.len() > MAX_FITTING {
                continue;
            }
            for (class, n) in fitting
                .iter()
                .flat_map(|c| names.iter().map(move |n| (c, n)))
            {
                if let (Some((from, _)), Some((to, false))) =
                    (method(shape, n), has(*class, n))
                {
                    pairs.push((from, to));
                }
            }
        }
    }
    pairs.sort_unstable();
    pairs.dedup();
    let wanted: HashSet<_> = pairs.iter().flat_map(|(a, b)| [*a, *b]).collect();
    let at: HashMap<_, _> = graph
        .callables
        .values()
        .filter(|c| !c.synthetic && wanted.contains(&(c.file, c.start_byte)))
        .map(|c| ((c.file, c.start_byte), c))
        .collect();
    let resolver = ResolverId::new("dispatch:protocol");
    let edges = pairs.iter().filter_map(|(from, to)| {
        let (from, to) = (at.get(from)?, at.get(to)?);
        Some(CallEdge {
            src: from.id,
            dst: to.id,
            site_line: from.start_line,
            site_byte: from.start_byte,
            confidence: Confidence::Low,
            via: Via::Dynamic,
            resolver: resolver.clone(),
            weight: 1,
            uncertain: None,
            removed: false,
        })
    });
    edges.collect()
}

impl<'a> World<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut out = World {
            modules: Vec::new(),
            by_last: HashMap::new(),
            names: HashSet::new(),
            packages: HashSet::new(),
            assigned: HashSet::new(),
            patched: HashMap::new(),
            declaring: HashMap::new(),
            functions: HashSet::new(),
            lines: HashMap::new(),
            below: HashMap::new(),
            lent: HashMap::new(),
        };
        for f in facts.iter().filter(|f| f.language == "python") {
            let mut path = components(Path::new(&*f.path_in_tree()));
            let file = path.pop().unwrap_or_default();
            let stem = file.rsplit_once('.').map_or(file.as_str(), |(s, _)| s);
            let dir = path.clone();
            out.names.extend(path.iter().cloned());
            out.names.insert(stem.to_string());
            if stem == "__init__" {
                out.packages.insert(dir.clone());
            } else {
                path.push(stem.to_string());
            }
            let test =
                classify_test_file(Path::new(&*f.path_below_root()), "python").is_some();
            let values = f.py_values.as_deref();
            let at = out.modules.len() as u32;
            let mut methods = Vec::new();
            let mut bound: HashMap<&str, Vec<&PyBound>> = HashMap::new();
            if let Some(v) = values {
                methods.resize_with(v.classes.len(), HashMap::new);
                for (i, d) in v.functions.iter().enumerate() {
                    let Some(c) = d.class else {
                        out.functions.insert(&d.name);
                        continue;
                    };
                    let of: &mut HashMap<&str, Vec<u32>> = &mut methods[c as usize];
                    let of = of.entry(&d.name).or_default();
                    if of.is_empty() {
                        out.declaring.entry(&d.name).or_default().push((at, c));
                    }
                    of.push(i as u32);
                }
                for (name, b) in &v.bound {
                    bound.entry(name).or_default().push(b);
                }
                out.assigned.extend(v.assigned.iter().map(String::as_str));
                for (name, on, value) in &v.patched {
                    let of = out.patched.entry(name).or_default();
                    of.push((at, *on, *value));
                }
            }
            if let Some(l) = path.last() {
                out.by_last.entry(l.clone()).or_default().push(at);
            }
            out.modules.push(Module {
                facts: f,
                values,
                path,
                dir,
                bound,
                methods,
                test,
                by_start: OnceLock::new(),
            });
        }
        out
    }

    fn inherit(&mut self) {
        let lines: Vec<HashMap<Class, Arc<[Base]>>> = (0..self.modules.len() as u32)
            .into_par_iter()
            .map(|m| {
                let mut eval = Eval::new(self, m);
                let classes = self.modules[m as usize].methods.len() as u32;
                (0..classes).map(|c| ((m, c), eval.line((m, c)))).collect()
            })
            .collect();
        for of in &lines {
            for (c, line) in of {
                for b in line.iter() {
                    let Base::Class(b) = b else { continue };
                    if b != c {
                        self.below.entry(*b).or_default().push(*c);
                    }
                    let outer = line.iter().filter(|b| !matches!(b, Base::Class(_)));
                    let lent = self.lent.entry(*b).or_default();
                    for o in outer {
                        if !lent.contains(o) {
                            lent.push(o.clone());
                        }
                    }
                }
            }
        }
        self.lines = lines.into_iter().flatten().collect();
    }

    /// The modules `spec` may name from `importer`, the nearest where the
    /// tree has several.
    fn find(&self, importer: u32, spec: &str) -> Option<u32> {
        let from = &self.modules[importer as usize];
        let level = spec.chars().take_while(|c| *c == '.').count();
        let rest = spec[level..].split('.').filter(|s| !s.is_empty());
        let mut path: Vec<&str> = Vec::new();
        if level > 0 {
            let up = from.dir.len().checked_sub(level - 1)?;
            path.extend(from.dir[..up].iter().map(String::as_str));
        }
        path.extend(rest);
        let mut best: Option<(usize, u32)> = None;
        let mut tie = false;
        for &m in self.by_last.get(*path.last()?).into_iter().flatten() {
            let module = &self.modules[m as usize];
            let above = module.path.len().checked_sub(path.len());
            let fits = above.is_some_and(|a| {
                let a = &a;
                module.path[*a..].iter().zip(&path).all(|(a, b)| a == b)
                    && (level == 0 || *a == 0)
                    // What a package holds is not imported by its last name.
                    && (*a == 0 || !self.packages.contains(&module.path[..*a]))
            });
            if !fits {
                continue;
            }
            let shared = module
                .path
                .iter()
                .zip(&from.path)
                .take_while(|(a, b)| a == b)
                .count();
            match best {
                Some((s, _)) if s > shared => {}
                Some((s, _)) if s == shared => tie = true,
                _ => (best, tie) = (Some((shared, m)), false),
            }
        }
        best.filter(|_| !tie).map(|(_, m)| m)
    }

    /// Whether nothing of the tree is called so.
    fn is_outside(&self, spec: &str) -> bool {
        !spec.starts_with('.') && !spec.is_empty() && !self.names.contains(head(spec))
    }

    /// Whether the last part of `name` is the class's own.
    fn is_named(&self, (m, c): Class, name: &str) -> bool {
        let class = self.modules[m as usize].values;
        class
            .and_then(|v| v.classes.get(c as usize))
            .is_some_and(|c| c.path.rsplit('.').next() == name.rsplit('.').next())
    }

    /// Whether `name`, as the module `m` writes it, is a class of the tree.
    fn declares(&self, m: u32, name: &str) -> bool {
        let bound = |m: u32, name: &str| {
            let bound = self.modules[m as usize].bound.get(name);
            bound.into_iter().flatten()
        };
        bound(m, name).any(|b| match b {
            PyBound::Class(_) => true,
            PyBound::Import(spec, orig) if !orig.is_empty() => {
                let from = self.find(m, spec);
                from.is_some_and(|from| {
                    bound(from, orig).any(|b| matches!(b, PyBound::Class(_)))
                })
            }
            _ => false,
        })
    }

    /// Whether `c` names `Protocol` among its bases.
    fn is_protocol(&self, (m, c): Class) -> bool {
        let class = self.modules[m as usize].values;
        let class = class.and_then(|v| v.classes.get(c as usize));
        class.is_some_and(|c| {
            let mut bases = c.bases.iter();
            bases.any(|b| matches!(b, PyType::Named(n, _) if last(n) == "Protocol"))
                && !self.declares(m, "Protocol")
        })
    }

    fn function(&self, m: u32, f: u32) -> Option<&'a PyFunction> {
        self.modules[m as usize].values?.functions.get(f as usize)
    }
}

/// What a class has under a name.
enum Member {
    /// These functions of one class.
    Functions(Class, Vec<u32>),
    Field(Val),
    /// Nothing, and whether a base outside the tree may lend it, and
    /// whether anything else may.
    None {
        outside: bool,
        open: bool,
    },
}

struct Eval<'w, 'a> {
    world: &'w World<'a>,
    at: u32,
    /// Values of any module, by module and place.
    memo: HashMap<(u32, u32), Val>,
    /// The values made from their own field that are being read:
    /// `self.up = self.up.up` asks for `up` again.
    making: HashSet<(u32, u32)>,
    /// Those that may be one that is not known, or one that is.
    partly: HashMap<(u32, u32), bool>,
    /// Those of the file its sites are on that are constructed.
    built: HashMap<u32, bool>,
    reads: HashMap<(u32, &'w str), u32>,
    names: HashMap<(u32, String), Option<Val>>,
    lines: HashMap<Class, Arc<[Base]>>,
    params: HashMap<Class, Arc<[Arc<str>]>>,
    had: HashMap<(Class, &'w str), bool>,
    hops: Cell<u8>,
    /// Whether [`MAX_HOPS`] cut short what is being read.
    cut: bool,
    /// The names and values it did cut short, with the hops made by then.
    /// They are read again where fewer have been made.
    cut_names: HashMap<(u32, String), u8>,
    cut_values: HashMap<(u32, u32), u8>,
    /// The next member is read off `self`.
    on_self: bool,
}

impl<'w, 'a> Eval<'w, 'a> {
    fn new(world: &'w World<'a>, at: u32) -> Self {
        Eval {
            world,
            at,
            memo: HashMap::new(),
            making: HashSet::new(),
            partly: HashMap::new(),
            built: HashMap::new(),
            reads: HashMap::new(),
            names: HashMap::new(),
            lines: HashMap::new(),
            params: HashMap::new(),
            had: HashMap::new(),
            hops: Cell::new(0),
            cut: false,
            cut_names: HashMap::new(),
            cut_values: HashMap::new(),
            on_self: false,
        }
    }

    fn run(mut self, fanout_cap: usize) -> Vec<(usize, Settled)> {
        let mut out = Vec::new();
        let world = self.world;
        let module = &world.modules[self.at as usize];
        let (f, Some(values)) = (module.facts, module.values) else {
            return out;
        };
        let known = |name: &str| {
            world.declaring.contains_key(name) || world.functions.contains(name)
        };
        let mut sites: HashMap<(u32, &str), Vec<(u32, bool)>> = HashMap::new();
        for s in values.sites.iter().filter(|s| known(&s.name)) {
            let at = sites.entry((s.site_byte, &s.name)).or_default();
            at.push((s.on, s.checked));
        }
        sites.retain(|_, on| on.iter().any(|(v, _)| *v != PY_NONE));
        if sites.is_empty() {
            return out;
        }
        // The calls of one name that start together (`b.add(1).add(2)`)
        // are recorded outermost first, as the sites are.
        // In order: what is read first can decide what the rest finds.
        let mut refs: BTreeMap<(u32, &str), Vec<usize>> = BTreeMap::new();
        for (i, r) in f.references.iter().enumerate() {
            let key = (r.site_byte, r.name.as_str());
            if !r.value_ref
                && !r.property_read
                && r.receiver_hint != cgg_core::VALUE_REF_HINT
                && r.receiver_hint != cgg_core::STRING_REF_HINT
                && sites.contains_key(&key)
            {
                refs.entry(key).or_default().push(i);
            }
        }
        // The sites type propagation settled: each is read as the type it
        // declares, as before.
        let typed: HashSet<(u32, &str)> = f
            .written_receivers
            .iter()
            .map(|(at, name, _)| (*at, name.as_str()))
            .collect();
        let mut others = HashMap::new();
        for (key, at) in refs {
            let on = &sites[&key];
            if on.len() != at.len() {
                continue;
            }
            for (ri, (v, checked)) in at.iter().zip(on) {
                let r = &f.references[*ri];
                let declared = r.typed_receiver && !r.weak_receiver_type;
                if *v == PY_NONE || declared && !checked || f.ns_calls.contains_key(ri) {
                    continue;
                }
                let written = *v;
                let v = self.value(self.at, written);
                let guessed = typed.contains(&key) && !r.weak_receiver_type;
                if v.ty == Ty::Unknown {
                    if guessed && self.is_partly_known(self.at, written, 0) {
                        out.push((*ri, Settled::Doubtful));
                    }
                    continue;
                }
                // A check tells more than a declaration only where it names
                // a class derived from the declared one.
                let of = r.receiver_hint.as_str();
                // A class by its name is read where names are.
                let named = matches!(
                    values.values.get(written as usize),
                    Some(PyValue::Name(_) | PyValue::Import(..))
                );
                let is_class = |t: &Ty| matches!(t, Ty::Type(_));
                if named
                    && match &v.ty {
                        Ty::Any(of) => of.iter().any(is_class),
                        t => is_class(t),
                    }
                {
                    continue;
                }
                if let Ty::Any(any) = &v.ty {
                    if declared && *checked {
                        continue;
                    }
                    let all = any.clone();
                    let exact = self.is_constructed(written);
                    let any =
                        self.any_of(&all, key.1, exact, fanout_cap)
                            .map(|s| match s {
                                Settled::To(mut call) => {
                                    call.doubtful |= !v.sure;
                                    Settled::To(call)
                                }
                                s => s,
                            });
                    // Of one of them no such method is known.
                    let any = any.or_else(|| {
                        let sure_one = match values.values.get(written as usize) {
                            // A name that is a class in one place.
                            Some(PyValue::Call(..) | PyValue::Made(..)) => true,
                            // Given just before the call.
                            Some(PyValue::Given(or, _)) => {
                                let or = self.value(self.at, *or).ty;
                                self.is_a(&or, of)
                            }
                            _ => all.iter().all(|t| self.is_a(t, of)),
                        };
                        let doubt = guessed && !sure_one;
                        doubt.then_some(Settled::Doubtful)
                    });
                    out.extend(any.map(|s| (*ri, s)));
                    continue;
                }
                if declared && !self.narrows(&v, of)
                    || *checked && typed.contains(&key) && self.widens(&v, of)
                {
                    continue;
                }
                let mut to = self.settled(&v, key.1);
                if let Some(Settled::To(call)) = &mut to
                    && let Ty::Instance(c, _) | Ty::Type(c) = v.ty
                    // A `Protocol` read off a guess is no nearer to what runs.
                    && (!typed.contains(&key)
                        // Typed as another: `x: Base = Derived()`.
                        || !world.is_named(c, of) && self.is_another(c, of)
                        || r.weak_receiver_type && world.is_protocol(c))
                    && !self.is_constructed(written)
                {
                    let others = others
                        .entry((c, key.1))
                        .or_insert_with(|| self.implementations(c, key.1, fanout_cap));
                    match others {
                        Others::None => {}
                        Others::These(defs) => {
                            call.defs = defs.clone();
                            call.doubtful = true;
                        }
                        // The declaration alone would hide that any of them
                        // may run.
                        Others::TooMany => continue,
                    }
                }
                out.extend(to.map(|s| (*ri, s)));
            }
        }
        out.sort_unstable_by_key(|(ri, _)| *ri);
        out
    }

    /// What a call of `name` may run on an object of any of these types.
    /// `exact`: of no class derived from them.
    fn any_of(
        &mut self,
        of: &[Ty],
        name: &'w str,
        exact: bool,
        cap: usize,
    ) -> Option<Settled> {
        let mut all: Option<NsCall> = None;
        let mut outside = None;
        // One inherited by all of them is what runs.
        let mut shared = true;
        for ty in of {
            if matches!(ty, Ty::OutsideName(_)) {
                shared = false;
                continue;
            }
            let mut call = match self.settled(&sure(ty.clone()), name)? {
                Settled::To(call) => call,
                Settled::Outside(p) => {
                    shared = false;
                    outside.get_or_insert(p);
                    continue;
                }
                Settled::Doubtful => return None,
            };
            if let Ty::Instance(c, _) = ty
                && !exact
                && !call.defs.is_empty()
            {
                match self.implementations(*c, name, cap) {
                    Others::None => {}
                    Others::These(defs) => {
                        call.defs = defs;
                        call.doubtful = true;
                    }
                    Others::TooMany => return None,
                }
            }
            shared &= !call.doubtful && !call.defs.is_empty();
            match &mut all {
                None => all = Some(call),
                Some(a) if a.defs.is_empty() => *a = call,
                Some(a) => a.defs.extend(call.defs),
            }
        }
        let Some(mut all) = all else {
            return outside.map(Settled::Outside);
        };
        let mut seen = HashSet::new();
        all.defs.retain(|d| seen.insert(*d));
        all.doubtful = !shared || all.defs.len() > 1;
        (all.defs.len() <= cap.max(MAX_ANY)).then_some(Settled::To(all))
    }

    /// Whether a value may be one that is not known, or one that is.
    fn is_partly_known(&mut self, m: u32, v: u32, deep: usize) -> bool {
        if deep > MAX_DEEP {
            return false;
        }
        // Every read of a name is a value of its own.
        let v = self.first_read(m, v);
        if let Some(is) = self.partly.get(&(m, v)) {
            return *is;
        }
        // Not through itself.
        self.partly.insert((m, v), false);
        let is = self.may_be_unknown(m, v, deep);
        self.partly.insert((m, v), is);
        is
    }

    fn may_be_unknown(&mut self, m: u32, v: u32, deep: usize) -> bool {
        let world = self.world;
        let values = world.modules[m as usize].values;
        let Some(value) = values.and_then(|p| p.values.get(v as usize)) else {
            return false;
        };
        match value {
            PyValue::Either(of) => self.some_known(m, of, deep),
            PyValue::Name(name) => {
                let bound = world.modules[m as usize].bound.get(name.as_str());
                let of: Option<Vec<u32>> = bound.and_then(|b| {
                    b.iter()
                        .filter(|b| !matches!(b, PyBound::Before(_)))
                        .map(|b| match b {
                            PyBound::Value(v) => Some(*v),
                            _ => None,
                        })
                        .collect()
                });
                of.is_some_and(|of| self.some_known(m, &of, deep))
            }
            PyValue::Member(on, name) => {
                if let Ty::Instance(c, _) = self.value(m, *on).ty {
                    for b in self.line(c).iter() {
                        let Base::Class((m, c)) = b else { continue };
                        let class = world.modules[*m as usize].values;
                        let class = class.and_then(|v| v.classes.get(*c as usize));
                        let fields = class.map_or(&[][..], |c| &c.fields);
                        let of: Vec<&PyHeld> = fields
                            .iter()
                            .filter(|f| f.name == *name)
                            .map(|f| &f.is)
                            .collect();
                        if of.is_empty() {
                            continue;
                        }
                        let of: Option<Vec<u32>> = of
                            .into_iter()
                            .map(|is| match is {
                                PyHeld::Value(v) => Some(*v),
                                PyHeld::Written(_) => None,
                            })
                            .collect();
                        return of.is_some_and(|of| self.some_known(*m, &of, deep));
                    }
                }
                self.is_partly_known(m, *on, deep + 1)
            }
            PyValue::Given(or, of) => {
                let on = match is_ours(&self.value(m, *or).ty) {
                    true => or,
                    false => of,
                };
                self.is_partly_known(m, *on, deep + 1)
            }
            PyValue::Except(on, _)
            | PyValue::Augmented(on)
            | PyValue::Call(on, _)
            | PyValue::Index(on, _)
            | PyValue::Slice(on)
            | PyValue::Element(on)
            | PyValue::AsyncElement(on)
            | PyValue::Await(on)
            | PyValue::Entered(on)
            | PyValue::AsyncEntered(on)
            | PyValue::Part(on, _) => self.is_partly_known(m, *on, deep + 1),
            _ => false,
        }
    }

    /// Whether some of these values are known and some are not.
    fn some_known(&mut self, m: u32, of: &[u32], deep: usize) -> bool {
        let (mut known, mut unknown) = (false, false);
        for v in of {
            match self.value(m, *v).ty {
                Ty::Null => {}
                Ty::Unknown if self.is_partly_known(m, *v, deep + 1) => return true,
                Ty::Unknown => unknown = true,
                _ => known = true,
            }
        }
        known && unknown
    }

    /// Whether an object of `ty` is one of the class named `declared`.
    fn is_a(&mut self, ty: &Ty, declared: &str) -> bool {
        matches!(ty, Ty::Instance(c, _) if self.world.is_named(*c, declared))
            || self.narrows(&sure(ty.clone()), declared)
    }

    /// Whether `on` is of a class derived from the one named `declared`.
    fn narrows(&mut self, on: &Val, declared: &str) -> bool {
        let Ty::Instance(c, _) = on.ty else {
            return false;
        };
        let world = self.world;
        self.line(c).iter().skip(1).any(|b| match b {
            Base::Class(c) => world.is_named(*c, declared),
            _ => false,
        })
    }

    /// Whether the class named `declared` is the one `on` is of, or derives
    /// from it.
    fn widens(&self, on: &Val, declared: &str) -> bool {
        let Ty::Instance(c, _) = on.ty else {
            return false;
        };
        let below = self.world.below.get(&c).map_or(&[][..], Vec::as_slice);
        self.world.is_named(c, declared)
            || below.iter().any(|b| self.world.is_named(*b, declared))
    }

    /// What a call of `name` on `on` gets.
    fn settled(&mut self, on: &Val, name: &'w str) -> Option<Settled> {
        match &on.ty {
            Ty::Instance(c, _) | Ty::Type(c) => {
                let (member, doubt) = self.member(&(*c, None), name, true);
                match member {
                    Member::Functions((m, _), found) => {
                        let module = &self.world.modules[m as usize];
                        let of = |i: &u32| self.world.function(m, *i);
                        let found: Vec<&PyFunction> =
                            found.iter().filter_map(of).collect();
                        let has = |f: &PyFunction, d: &[&str]| {
                            f.decorators.iter().any(|x| d.contains(&x.as_str()))
                        };
                        if found
                            .iter()
                            .any(|f| has(f, &["property", "cached_property", "setter"]))
                        {
                            return None;
                        }
                        // The one that is not a declaration for a checker.
                        let mut run: Vec<_> =
                            found.iter().filter(|f| !has(f, &["overload"])).collect();
                        if run.is_empty() {
                            run = found.iter().collect();
                        }
                        let defs = run.iter().map(|f| (module.facts.file, f.start_byte));
                        let defs: Vec<_> = defs.collect();
                        let by_start = module.by_start.get_or_init(|| {
                            let defs = module.facts.definitions.iter().rev();
                            defs.map(|d| (d.start_byte, d)).collect()
                        });
                        let qn = &by_start.get(&defs[0].1)?.qualified_name;
                        let mut call = NsCall::new(qn.clone(), defs);
                        call.doubtful = doubt || !on.sure || call.defs.len() > 1;
                        Some(Settled::To(call))
                    }
                    Member::None {
                        outside,
                        open: false,
                    } if on.sure
                        && matches!(on.ty, Ty::Instance(..))
                        && !self.had_below(*c, name) =>
                    {
                        let line = self.line(*c);
                        let lent = line.iter().find_map(|b| match b {
                            Base::Outside(p) => Some(head(p).to_string()),
                            _ => None,
                        });
                        match lent.filter(|_| outside) {
                            Some(p) => Some(Settled::Outside(p)),
                            None => Some(Settled::To(NsCall::new(
                                name.to_string(),
                                Vec::new(),
                            ))),
                        }
                    }
                    _ => None,
                }
            }
            // An attribute is read once: what is behind it may be the
            // program's.
            Ty::OutsideMember(o) if o.read => None,
            Ty::Outside(o) | Ty::OutsideMember(o) => {
                let exact = o.exact && matches!(on.ty, Ty::Outside(_));
                let lent = exact || !self.exposed(name, |b| !matches!(b, Base::Std(_)));
                lent.then(|| Settled::Outside(head(&o.path).to_string()))
            }
            Ty::Std(kind, _) => {
                // An abstract one may be a class of the tree.
                let concrete = matches!(
                    *kind,
                    "str"
                        | "bytes"
                        | "int"
                        | "float"
                        | "bool"
                        | "list"
                        | "set"
                        | "dict"
                        | "tuple"
                );
                let lent = concrete
                    && !self.exposed(name, |b| match b {
                        Base::Std(Ty::Std(k, _)) => k == kind,
                        Base::Std(_) => *kind == "tuple",
                        _ => true,
                    });
                lent.then(|| Settled::Outside("builtins".to_string()))
            }
            Ty::Tuple(_) if !self.exposed(name, |_| true) => {
                Some(Settled::Outside("builtins".to_string()))
            }
            _ => None,
        }
    }

    /// What else may run for `name` on an object declared to be `of`: the
    /// methods of the classes derived from it, and with a `Protocol` those
    /// of the classes that have its every method. They stand beside the
    /// method `of` has, or in its place where that only declares (a
    /// `Protocol`'s, an `@abstractmethod`).
    fn implementations(&mut self, of: Class, name: &'w str, cap: usize) -> Others {
        let world = self.world;
        let from_test = world.modules[self.at as usize].test;
        let (Member::Functions(owner, found), _) = self.member(&(of, None), name, true)
        else {
            return Others::None;
        };
        let is = |f: &PyFunction, d: &[&str]| {
            f.decorators.iter().any(|x| d.contains(&x.as_str()))
        };
        let shape = world.is_protocol(owner);
        let declared = |f: &PyFunction| shape || is(f, &["abstractmethod"]);
        let at = |(m, _): Class, of: &[u32]| -> Vec<(FileId, u32)> {
            let file = world.modules[m as usize].facts.file;
            of.iter()
                .filter_map(|f| world.function(m, *f))
                .filter(|f| !is(f, &["overload", "abstractmethod"]))
                .map(|f| (file, f.start_byte))
                .collect()
        };
        let has = |line: &[Base], n: &str| {
            line.iter().any(|b| match b {
                Base::Class((m, c)) => {
                    world.modules[*m as usize].methods[*c as usize].contains_key(n)
                }
                _ => false,
            })
        };
        let wanted = &world.modules[owner.0 as usize].methods[owner.1 as usize];
        let answers = |c: &Class| {
            let line = world.lines.get(c).map_or(&[][..], |l| l);
            line.contains(&Base::Class(of))
                // What a base that is not known (a parameter) has is not
                // known to be missing.
                || shape
                    && (line.contains(&Base::Unknown)
                        || wanted.keys().all(|n| has(line, n)))
        };
        let mut functions = found.iter().filter_map(|f| world.function(owner.0, *f));
        let runs = !functions.all(declared);
        // Overrides are told by their bases; nothing but this call tells
        // of a `Protocol`'s implementations.
        let above = if shape { Others::TooMany } else { Others::None };
        let mut defs: Vec<(FileId, u32)> = Vec::new();
        for c in world.declaring.get(name).into_iter().flatten() {
            let module = &world.modules[c.0 as usize];
            if *c == owner || module.test && !from_test || world.is_protocol(*c) {
                continue;
            }
            // What a class only lends to one derived from it runs too.
            let below = world.below.get(c).map_or(&[][..], Vec::as_slice);
            if answers(c) || shape && below.iter().any(answers) {
                defs.extend(at(*c, &module.methods[c.1 as usize][name]));
            }
            if defs.len() > cap {
                return above;
            }
        }
        if defs.is_empty() {
            return Others::None;
        }
        if runs {
            defs.extend(at(owner, &found));
        }
        match defs.len() <= cap {
            true => Others::These(defs),
            false => above,
        }
    }

    /// The first value that reads the name `v` does; `v` for any other.
    fn first_read(&mut self, m: u32, v: u32) -> u32 {
        let world = self.world;
        let values = world.modules[m as usize].values;
        match values.and_then(|p| p.values.get(v as usize)) {
            Some(PyValue::Name(n)) => *self.reads.entry((m, n)).or_insert(v),
            _ => v,
        }
    }

    fn is_constructed(&mut self, v: u32) -> bool {
        let v = self.first_read(self.at, v);
        if let Some(is) = self.built.get(&v) {
            return *is;
        }
        let is = self.constructed(self.at, v, 0);
        self.built.insert(v, is);
        is
    }

    /// Whether `v` is an object some code here constructs, or a class by its
    /// name, so of no class derived from the one it names.
    fn constructed(&mut self, m: u32, v: u32, depth: u8) -> bool {
        let module = &self.world.modules[m as usize];
        let Some(values) = module.values.filter(|_| depth < 4) else {
            return false;
        };
        match values.values.get(v as usize) {
            Some(PyValue::Call(callee, _)) => {
                matches!(self.value(m, *callee).ty, Ty::Type(_))
            }
            Some(PyValue::Made(..)) => true,
            Some(PyValue::Given(or, of)) => {
                let of = match is_vague(&self.value(m, *of).ty) {
                    true => or,
                    false => of,
                };
                self.constructed(m, *of, depth + 1)
            }
            Some(PyValue::Either(of)) => {
                of.iter().all(|v| self.constructed(m, *v, depth + 1))
            }
            Some(PyValue::Name(n)) => module.bound.get(n.as_str()).is_some_and(|b| {
                b.iter().all(|b| match b {
                    PyBound::Value(v) | PyBound::Before(v) => {
                        self.constructed(m, *v, depth + 1)
                    }
                    _ => false,
                })
            }),
            Some(PyValue::Member(on, name)) => {
                let c = match self.value(m, *on).ty {
                    Ty::Instance(c, _) => c,
                    // `shapes.Square`, `Outer.Inner`
                    Ty::Module(_) | Ty::Type(_) => return true,
                    _ => return false,
                };
                let world = self.world;
                let line = self.line(c);
                let held = line.iter().find_map(|b| {
                    let Base::Class((m, c)) = b else { return None };
                    let class = world.modules[*m as usize]
                        .values?
                        .classes
                        .get(*c as usize)?;
                    let mut held = class.fields.iter().filter(|f| f.name == *name);
                    held.next().map(|f| (*m, f, held.next().is_none()))
                });
                match held {
                    Some((m, f, true)) => match f.is {
                        PyHeld::Value(v) => self.constructed(m, v, depth + 1),
                        PyHeld::Written(_) => false,
                    },
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether a class of the tree that has `name` also has a base that
    /// `counts`: something outside may hand out one of its objects.
    fn exposed(&self, name: &str, counts: impl Fn(&Base) -> bool) -> bool {
        let owners = self.world.declaring.get(name);
        let mut lent = owners
            .into_iter()
            .flatten()
            .filter_map(|c| self.world.lent.get(c))
            .flatten();
        lent.any(|b| *b != Base::Shape && counts(b))
    }

    /// Whether a class derived from `of` has `name`.
    fn had_below(&mut self, of: Class, name: &'w str) -> bool {
        let world = self.world;
        let below = world.below.get(&of).map_or(&[][..], Vec::as_slice);
        if below.is_empty() {
            return false;
        }
        *self.had.entry((of, name)).or_insert_with(|| {
            let declares = |b: &Base| match b {
                Base::Class((m, c)) => {
                    world.modules[*m as usize].methods[*c as usize].contains_key(name)
                }
                _ => false,
            };
            below
                .iter()
                .filter_map(|c| world.lines.get(c))
                .any(|line| line.iter().any(declares))
        })
    }

    // ---- names ----

    /// What `name` is in the module `m`; `None` where nothing binds it.
    fn lookup(&mut self, m: u32, name: &str) -> Option<Val> {
        let key = (m, name.to_string());
        let hops = self.hops.get();
        if let Some(v) = self.names.get(&key) {
            let cut = self.cut_names.get(&key);
            if cut.is_none_or(|at| hops >= *at) {
                self.cut |= cut.is_some();
                return v.clone();
            }
        }
        if hops >= MAX_HOPS {
            self.cut = true;
            return Some(UNKNOWN);
        }
        self.cut_names.remove(&key);
        let cut = std::mem::take(&mut self.cut);
        // Not through itself.
        self.names.insert(key.clone(), Some(UNKNOWN));
        self.hops.set(hops + 1);
        let v = self.look_up(m, name);
        self.hops.set(hops);
        if self.cut {
            self.cut_names.insert(key.clone(), hops);
        }
        self.cut |= cut;
        self.names.insert(key, v.clone());
        v
    }

    fn look_up(&mut self, m: u32, name: &str) -> Option<Val> {
        let world = self.world;
        let module = &world.modules[m as usize];
        let Some(values) = module.values else {
            return Some(UNKNOWN);
        };
        if let Some(bound) = module.bound.get(name) {
            if let [PyBound::Value(v) | PyBound::Before(v)] = bound.as_slice()
                && let Some(PyValue::Name(n)) = values.values.get(*v as usize)
                && n == name
            {
                return Some(UNKNOWN);
            }
            // A type declared for a name holds for all it is given.
            let declared = bound.iter().find(|b| matches!(b, PyBound::Written(_)));
            let bound = declared.map_or(bound.as_slice(), std::slice::from_ref);
            let (patched, given) = match declared {
                None => self.patches(m, name),
                Some(_) => (false, Vec::new()),
            };
            let all: Vec<Val> = bound
                .iter()
                .map(|b| match b {
                    PyBound::Class(c) => sure(Ty::Type((m, *c))),
                    PyBound::Function(f) => sure(Ty::Function(m, *f, None)),
                    PyBound::Import(spec, orig) => self.import(m, spec, orig),
                    PyBound::Written(t) => sure(self.written(m, t)),
                    PyBound::Value(v) | PyBound::Before(v) => {
                        let display = values.values.get(*v as usize);
                        let mut v = self.value(m, *v);
                        v.sure &= !patched;
                        // Any function may add to a module's own list or
                        // dict; `py_objects` reads what is written in one.
                        if matches!(display, Some(PyValue::Dict(..) | PyValue::Many(..)))
                            && let Ty::Std(kind, _) = v.ty
                        {
                            v.ty = Ty::Std(kind, Default::default());
                        }
                        v
                    }
                })
                .zip(bound)
                // What is gone and not known says nothing.
                .filter(|(v, b)| v.ty != Ty::Unknown || !matches!(b, PyBound::Before(_)))
                .map(|(v, _)| v)
                .collect();
            // Two functions of one name: overloads, or a fallback.
            return Some(agreed(all.into_iter().chain(given)));
        }
        for spec in &values.stars {
            if let Some(from) = world.find(m, spec) {
                if let Some(v) = self.lookup(from, name) {
                    return Some(v);
                }
            } else if !world.is_outside(spec) {
                return Some(UNKNOWN);
            }
        }
        None
    }

    /// Whether some file gives the module `m`'s `name` another value
    /// (`module.name = …`), and those that are known and no test's.
    fn patches(&mut self, m: u32, name: &str) -> (bool, Vec<Val>) {
        let world = self.world;
        let (mut patched, mut given) = (false, Vec::new());
        for &(from, on, value) in world.patched.get(name).into_iter().flatten() {
            match self.value(from, on).ty {
                Ty::Module(path) if world.find(from, &path) == Some(m) => {}
                Ty::Unknown => {
                    patched = true;
                    continue;
                }
                _ => continue,
            }
            patched = true;
            let (from_test, to_test) = (
                world.modules[from as usize].test,
                world.modules[m as usize].test,
            );
            if !from_test || to_test {
                let mut v = self.value(from, value);
                v.sure = false;
                given.extend((!matches!(v.ty, Ty::Unknown)).then_some(v));
            }
        }
        (patched, given)
    }

    /// `from spec import orig`, or `import spec` without it.
    fn import(&mut self, m: u32, spec: &str, orig: &str) -> Val {
        if self.world.is_outside(spec) {
            let path = match orig {
                "" => spec.to_string(),
                orig => joined(spec, orig),
            };
            return sure(Ty::OutsideName(path.into()));
        }
        let from = &self.world.modules[m as usize];
        // A relative path is kept from the root of the tree.
        let level = spec.chars().take_while(|c| *c == '.').count();
        let whole = |s: &str| -> Option<String> {
            if level == 0 {
                return Some(s.to_string());
            }
            let up = from.dir.len().checked_sub(level - 1)?;
            let mut p = from.dir[..up].join(".");
            for part in s[level..].split('.').filter(|p| !p.is_empty()) {
                if !p.is_empty() {
                    p.push('.');
                }
                p.push_str(part);
            }
            Some(p)
        };
        if orig.is_empty() {
            return match whole(spec) {
                Some(p) => sure(Ty::Module(p.into())),
                None => UNKNOWN,
            };
        }
        let found = self.world.find(m, spec);
        if let Some(from) = found
            && from != m
            && let Some(v) = self.lookup(from, orig)
        {
            return v;
        }
        let path = joined(spec, orig);
        match self.world.find(m, &path).and_then(|_| whole(&path)) {
            Some(p) => sure(Ty::Module(p.into())),
            None => UNKNOWN,
        }
    }

    /// `path.name` for a module or package of the tree.
    fn in_module(&mut self, path: &str, name: &str) -> Val {
        if let Some(m) = self.world.find(self.at, path)
            && let Some(v) = self.lookup(m, name)
        {
            return v;
        }
        let below = joined(path, name);
        // Perhaps a directory with no `__init__`.
        match self.world.names.contains(name) {
            true => sure(Ty::Module(below.into())),
            false => UNKNOWN,
        }
    }

    fn builtin(&self, name: &str) -> Option<Ty> {
        std_types::PY_BUILTINS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, b)| Ty::Builtin(*b))
            .or_else(|| (name == "dict").then(|| Ty::OutsideName("builtins.dict".into())))
            .or_else(|| (name == "open").then(|| Ty::OutsideName("io.open".into())))
    }

    // ---- annotations ----

    fn written(&mut self, m: u32, ty: &PyType) -> Ty {
        bounded(self.annotated(m, ty, 0))
    }

    fn annotated(&mut self, m: u32, ty: &PyType, deep: usize) -> Ty {
        if deep > ARG_DEPTH {
            return Ty::Unknown;
        }
        match ty {
            PyType::Null => Ty::Null,
            PyType::Union(of) => self.union(m, of, deep),
            PyType::Unknown | PyType::List(_) | PyType::Ellipsis => Ty::Unknown,
            PyType::Named(name, _) if name.starts_with('\'') => {
                Ty::Parameter(name[1..].into())
            }
            PyType::Named(name, args) => {
                let first = head(name);
                let Some(mut v) = self.lookup(m, first) else {
                    return match name.contains('.') {
                        true => Ty::Unknown,
                        false => self.means(m, name, args, deep),
                    };
                };
                for part in name.split('.').skip(1) {
                    v = self.read(&v, part);
                }
                match v.ty {
                    Ty::Type(c) if args.is_empty() => Ty::Instance(c, None),
                    Ty::Type(c) => {
                        let args = args.iter().map(|t| self.annotated(m, t, deep + 1));
                        Ty::Instance(c, Some(args.collect()))
                    }
                    Ty::Variable => Ty::Parameter(last(name).into()),
                    Ty::OutsideName(path) => self.outside_type(m, &path, args, deep),
                    _ => Ty::Unknown,
                }
            }
        }
    }

    fn union(&mut self, m: u32, of: &[PyType], deep: usize) -> Ty {
        let of: Vec<Val> = of
            .iter()
            .map(|t| sure(self.annotated(m, t, deep + 1)))
            .collect();
        agreed(of).ty
    }

    /// A built-in type, or one of `typing`.
    fn means(&mut self, m: u32, name: &str, args: &[PyType], deep: usize) -> Ty {
        let Some((_, means)) = std_types::PY_MEANS.iter().find(|(n, _)| *n == name)
        else {
            return Ty::Unknown;
        };
        let mut arg = |i: usize| match args.get(i) {
            Some(t) => self.annotated(m, t, deep + 1),
            None => Ty::Unknown,
        };
        match means {
            PyMeans::One(kind) => of_one(kind, arg(0)),
            PyMeans::Pair(kind) => of_two(kind, arg(0), arg(1)),
            PyMeans::Tuple if matches!(args, [_, PyType::Ellipsis] | []) => {
                of_one("tuple", arg(0))
            }
            PyMeans::Tuple => Ty::Tuple((0..args.len()).map(arg).collect()),
            PyMeans::First => arg(0),
            PyMeans::Union => self.union(m, args, deep),
            PyMeans::Type => match arg(0) {
                Ty::Instance(c, _) => Ty::Type(c),
                Ty::Any(of) => {
                    let of = of.iter().map(|t| match t {
                        Ty::Instance(c, _) => sure(Ty::Type(*c)),
                        _ => UNKNOWN,
                    });
                    agreed(of).ty
                }
                _ => Ty::Unknown,
            },
            PyMeans::Awaited => match args.last() {
                Some(t) => Ty::Awaited(Arc::new(self.annotated(m, t, deep + 1))),
                None => Ty::Unknown,
            },
            PyMeans::Entered => Ty::Manager(Arc::new(arg(0))),
            PyMeans::Own => Ty::Own,
            PyMeans::Plain(kind) => plain_value(kind),
        }
    }

    fn outside_type(&mut self, m: u32, path: &str, args: &[PyType], deep: usize) -> Ty {
        let (module, name) = path.rsplit_once('.').unwrap_or(("", path));
        if std_types::PY_MEANS_MODULES.contains(&module) {
            return self.means(m, name, args, deep);
        }
        if std_types::PY_ATTRIBUTE_WRAPPERS.contains(&path) {
            return match args {
                [t] => self.annotated(m, t, deep + 1),
                _ => Ty::Unknown,
            };
        }
        let whole = args.iter().all(|t| {
            let t = self.annotated(m, t, deep + 1);
            plain(&t)
        });
        // A bare module is no type.
        if !whole || module.is_empty() || holds(path) {
            return Ty::Unknown;
        }
        Ty::Outside(Arc::new(Outside {
            path: path.into(),
            exact: false,
            read: false,
        }))
    }

    // ---- classes ----

    /// A class and what it inherits from, in the order its members are
    /// looked up.
    fn line(&mut self, of: Class) -> Arc<[Base]> {
        if let Some(l) = self.world.lines.get(&of).or_else(|| self.lines.get(&of)) {
            return l.clone();
        }
        // Not through itself.
        self.lines.insert(of, [Base::Class(of)].into());
        let world = self.world;
        let module = &world.modules[of.0 as usize];
        let mut out = vec![Base::Class(of)];
        let bases = module
            .values
            .and_then(|v| v.classes.get(of.1 as usize))
            .map_or(&[][..], |c| &c.bases);
        for b in bases {
            if let PyType::Named(name, _) = b
                && std_types::PY_INERT_BASES.contains(&last(name))
                && !module
                    .bound
                    .get(head(name))
                    .is_some_and(|b| b.iter().any(|b| !matches!(b, PyBound::Import(..))))
            {
                continue;
            }
            if matches!(b, PyType::Named(name, _) if last(name) == "Protocol")
                && !self.world.declares(of.0, "Protocol")
            {
                out.push(Base::Shape);
                continue;
            }
            match self.written(of.0, b) {
                Ty::Instance(c, _) => out.extend(self.line(c).iter().cloned()),
                Ty::Outside(o) => out.push(Base::Outside(o.path.clone())),
                t @ (Ty::Std(..) | Ty::Tuple(_)) => out.push(Base::Std(t)),
                _ => out.push(Base::Unknown),
            }
            if out.len() > MAX_BASES {
                out.truncate(MAX_BASES);
                out.push(Base::Unknown);
                break;
            }
        }
        // A base several lead to comes after all of them.
        let mut seen: Vec<Base> = Vec::new();
        for b in out.into_iter().rev() {
            if !matches!(b, Base::Class(_)) || !seen.contains(&b) {
                seen.push(b);
            }
        }
        seen.reverse();
        let line: Arc<[Base]> = seen.into();
        self.lines.insert(of, line.clone());
        line
    }

    /// The names of the type parameters of a class, in order.
    fn parameters(&mut self, of: Class) -> Arc<[Arc<str>]> {
        if let Some(p) = self.params.get(&of) {
            return p.clone();
        }
        let mut out: Vec<Arc<str>> = Vec::new();
        let class = self.world.modules[of.0 as usize].values;
        if let Some(class) = class.and_then(|v| v.classes.get(of.1 as usize)) {
            out.extend(class.params.iter().map(|p| p.as_str().into()));
            // `Generic[T, U]` gives the order, else where each comes first.
            let named = |b: &&PyType| matches!(b, PyType::Named(n, _) if matches!(last(n), "Generic" | "Protocol"));
            let first = class.bases.iter().filter(named);
            let rest = class.bases.iter().filter(|b| !named(b));
            let args = first.chain(rest).filter_map(|b| match b {
                PyType::Named(_, args) => Some(args),
                _ => None,
            });
            for arg in args.flatten().filter(|_| class.params.is_empty()) {
                if let PyType::Named(name, args) = arg
                    && args.is_empty()
                    && !out.iter().any(|o| **o == *name)
                    && matches!(self.written(of.0, arg), Ty::Parameter(_))
                {
                    out.push(last(name).into());
                }
            }
        }
        let out: Arc<[Arc<str>]> = out.into();
        self.params.insert(of, out.clone());
        out
    }

    /// The type arguments `owner` has in an object of a class derived from
    /// it.
    fn arguments(&mut self, on: &Of, owner: Class, hops: usize) -> Option<Args> {
        if on.0 == owner {
            return on.1.clone();
        }
        if hops > ARG_DEPTH {
            return None;
        }
        let world = self.world;
        let class = world.modules[on.0.0 as usize].values?;
        for b in &class.classes.get(on.0.1 as usize)?.bases {
            let Ty::Instance(c, args) = self.written(on.0.0, b) else {
                continue;
            };
            if c != owner && !self.line(c).contains(&Base::Class(owner)) {
                continue;
            }
            let args = args.map(|args| -> Args {
                args.iter()
                    .map(|t| self.filled(t.clone(), on, on.0))
                    .collect()
            });
            return self.arguments(&(c, args), owner, hops + 1);
        }
        None
    }

    /// A type written in `owner`, read on an object of `on`: `Self` and the
    /// type parameters replaced by what they are there.
    fn filled(&mut self, ty: Ty, on: &Of, owner: Class) -> Ty {
        let ty = owned(ty, on);
        if !is_open(&ty) {
            return ty;
        }
        let args = self.arguments(on, owner, 0);
        let names = self.parameters(owner);
        let of = |name: &str| {
            let i = names.iter().position(|n| **n == *name)?;
            args.as_ref()?.get(i).cloned()
        };
        bounded(settle_parameters(&ty, &of))
    }

    /// Whether `written`, here, is a class of the tree that is not `c`.
    fn is_another(&mut self, c: Class, written: &str) -> bool {
        let ty = self.written(self.at, &PyType::Named(written.into(), Vec::new()));
        matches!(ty, Ty::Instance(other, _) if other != c)
    }

    /// Whether a class is an `enum`, whose fields are its objects.
    fn is_enum(&mut self, of: Class) -> bool {
        let world = self.world;
        self.line(of).iter().any(|b| {
            let Base::Class((m, c)) = b else { return false };
            let class = world.modules[*m as usize].values;
            let class = class.and_then(|v| v.classes.get(*c as usize));
            class.is_some_and(|c| {
                c.bases.iter().any(|b| {
                    let PyType::Named(n, _) = b else { return false };
                    std_types::PY_ENUMS.contains(&last(n)) && !world.declares(*m, n)
                })
            })
        })
    }

    /// Where `v` is made from the field `name` of `self`: that read of it.
    fn through(&self, m: u32, mut v: u32, name: &str) -> Option<u32> {
        let values = &self.world.modules[m as usize].values?.values;
        for _ in 0..MAX_DEEP {
            v = match values.get(v as usize)? {
                PyValue::Member(on, n)
                    if n == name
                        && matches!(values.get(*on as usize), Some(PyValue::This(_))) =>
                {
                    return Some(v);
                }
                PyValue::Member(on, _)
                | PyValue::Call(on, _)
                | PyValue::Index(on, _)
                | PyValue::Slice(on)
                | PyValue::Element(on)
                | PyValue::Await(on)
                | PyValue::Except(on, _)
                | PyValue::Given(_, on) => *on,
                _ => return None,
            };
        }
        None
    }

    /// What `of` has under `name`, and whether something before it in line
    /// may have it too. `own`: read off the object itself, whose class is
    /// the one that is given.
    fn member(&mut self, of: &Of, name: &str, own: bool) -> (Member, bool) {
        let world = self.world;
        let this = std::mem::take(&mut self.on_self);
        let line = self.line(of.0);
        let (mut outside, mut open) = (false, false);
        for b in line.iter() {
            let (m, c) = match b {
                Base::Class(c) => *c,
                Base::Outside(_) => {
                    outside = true;
                    continue;
                }
                Base::Std(_) => continue,
                Base::Unknown | Base::Shape => {
                    open = true;
                    continue;
                }
            };
            let module = &world.modules[m as usize];
            let Some(class) = module.values.and_then(|v| v.classes.get(c as usize))
            else {
                continue;
            };
            let methods = &module.methods[c as usize];
            let fields: Vec<_> = class.fields.iter().filter(|f| f.name == name).collect();
            if !fields.is_empty() {
                let written = fields.iter().find_map(|f| match &f.is {
                    PyHeld::Written(t) => Some(t),
                    PyHeld::Value(_) => None,
                });
                let v = match written {
                    Some(t) => sure(self.written(m, t)),
                    None => {
                        // What is made from the field itself
                        // (`self.xs = self.xs[1:]`) comes after the others.
                        let made: BTreeMap<u32, u32> = fields
                            .iter()
                            .filter_map(|f| match f.is {
                                PyHeld::Value(v) => Some((v, self.through(m, v, name)?)),
                                PyHeld::Written(_) => None,
                            })
                            .collect();
                        let mut all: Vec<Val> = fields
                            .iter()
                            .filter(|f| match f.is {
                                PyHeld::Value(v) => !made.contains_key(&v),
                                PyHeld::Written(_) => true,
                            })
                            .map(|f| match f.is {
                                PyHeld::Value(PY_NONE) => UNKNOWN,
                                PyHeld::Value(v) => {
                                    let v = self.value(m, v);
                                    match f.in_body && matches!(v.ty, Ty::Outside(_)) {
                                        true => UNKNOWN,
                                        false => v,
                                    }
                                }
                                PyHeld::Written(_) => UNKNOWN,
                            })
                            .collect();
                        if made.len() > MAX_MADE {
                            all.push(UNKNOWN);
                        } else if !made.is_empty() && !all.is_empty() {
                            let first = agreed(all.iter().cloned());
                            for (v, read) in made {
                                if !self.making.insert((m, v)) {
                                    continue;
                                }
                                let had = self.memo.insert((m, read), first.clone());
                                let was_cut = self.cut_values.remove(&(m, read));
                                let value = module.values.map(|p| &p.values[v as usize]);
                                all.push(value.map_or(UNKNOWN, |v| self.evaluate(m, v)));
                                match had {
                                    Some(had) => self.memo.insert((m, read), had),
                                    None => self.memo.remove(&(m, read)),
                                };
                                if let Some(at) = was_cut {
                                    self.cut_values.insert((m, read), at);
                                }
                                self.making.remove(&(m, v));
                            }
                        }
                        let v = match all.is_empty() {
                            true => UNKNOWN,
                            false => agreed(all),
                        };
                        // What some code gives an object from outside, as a
                        // test does, says nothing of what a class gives its
                        // own objects and calls itself.
                        let given = !this && world.assigned.contains(name);
                        Val {
                            sure: v.sure && own && !given,
                            ty: v.ty,
                        }
                    }
                };
                let v = Val {
                    ty: self.filled(v.ty, of, (m, c)),
                    sure: v.sure,
                };
                // What `__get__` gives is not read.
                if let Ty::Instance(d, _) = v.ty
                    && let (Member::Functions(..), _) =
                        self.member(&(d, None), "__get__", false)
                {
                    return (Member::Field(UNKNOWN), true);
                }
                return (Member::Field(v), outside || open);
            }
            if let Some(found) = methods.get(name) {
                return (Member::Functions((m, c), found.clone()), outside || open);
            }
            open |= methods.contains_key("__getattr__")
                || methods.contains_key("__getattribute__");
        }
        (Member::None { outside, open }, outside || open)
    }

    /// What a function returns, called on `on`.
    fn returned(&mut self, m: u32, f: u32, on: Option<&Of>) -> Val {
        let Some(d) = self.world.function(m, f) else {
            return UNKNOWN;
        };
        let mut entered = false;
        for name in &d.decorators {
            match name.as_str() {
                "contextmanager" | "asynccontextmanager" => entered = true,
                n if std_types::PY_PLAIN_DECORATORS.contains(&n) => {}
                _ => return UNKNOWN,
            }
        }
        let made = d.returns_self && d.decorators.iter().any(|d| d == "classmethod");
        let ty = match (d.returns_self, on) {
            // `cls(…)` gives what the class's own `__new__` does.
            (true, Some(c))
                if made
                    && !matches!(
                        self.member(c, "__new__", false),
                        (Member::None { .. }, _)
                    ) =>
            {
                Ty::Unknown
            }
            (true, _) => Ty::Own,
            (false, _) => self.written(m, &d.returns),
        };
        let ty = match (on, d.class) {
            (Some(on), Some(c)) => self.filled(ty, on, (m, c)),
            (Some(on), None) => owned(ty, on),
            (None, _) if is_open(&ty) => Ty::Unknown,
            (None, _) => ty,
        };
        sure(match (entered, d.is_async) {
            (true, _) => match ty {
                Ty::Std("iterator", args) => match args.first() {
                    Some(t) => Ty::Manager(Arc::new(t.clone())),
                    None => Ty::Unknown,
                },
                _ => Ty::Unknown,
            },
            (_, true) => Ty::Awaited(Arc::new(ty)),
            _ => ty,
        })
    }

    /// What several functions of one name return.
    fn returned_by(&mut self, m: u32, found: &[u32], on: Option<&Of>) -> Val {
        // Of overloads, what they declare; the one that runs may not.
        let world = self.world;
        let overload = |f: &&u32| {
            let f = world.function(m, **f);
            f.is_some_and(|f| f.decorators.iter().any(|d| d == "overload"))
        };
        let mut read: Vec<u32> = found.iter().filter(overload).copied().collect();
        if read.is_empty() {
            read = found.to_vec();
        }
        let all: Vec<Val> = read.iter().map(|f| self.returned(m, *f, on)).collect();
        let known = all.iter().all(|v| v.ty != Ty::Unknown);
        match known {
            true => agreed(all),
            false => UNKNOWN,
        }
    }

    /// What a method of the tree's own classes returns
    /// (`__enter__`, `__iter__`, `__getitem__`).
    fn special(&mut self, on: &Val, class: &Of, name: &str) -> Val {
        match self.member(class, name, false) {
            (Member::Functions((m, _), found), doubt) => {
                let v = self.returned_by(m, &found, Some(class));
                Val {
                    sure: v.sure && on.sure && !doubt,
                    ty: v.ty,
                }
            }
            _ => UNKNOWN,
        }
    }

    // ---- values ----

    fn value(&mut self, m: u32, v: u32) -> Val {
        if v == PY_NONE {
            return UNKNOWN;
        }
        let hops = self.hops.get();
        if let Some(t) = self.memo.get(&(m, v)) {
            let cut = self.cut_values.get(&(m, v));
            if cut.is_none_or(|at| hops >= *at) {
                self.cut |= cut.is_some();
                return t.clone();
            }
        }
        let world = self.world;
        let Some(value) = world.modules[m as usize]
            .values
            .and_then(|p| p.values.get(v as usize))
        else {
            return UNKNOWN;
        };
        // Not through itself, by way of another module's.
        self.memo.insert((m, v), UNKNOWN);
        self.cut_values.remove(&(m, v));
        let cut = std::mem::take(&mut self.cut);
        let mut out = self.evaluate(m, value);
        out.ty = bounded(out.ty);
        if self.cut {
            self.cut_values.insert((m, v), hops);
        }
        self.cut |= cut;
        self.memo.insert((m, v), out.clone());
        out
    }

    fn evaluate(&mut self, m: u32, value: &PyValue) -> Val {
        match value {
            PyValue::Null => sure(Ty::Null),
            PyValue::Of(t) => sure(self.written(m, t)),
            PyValue::Literal(name) => {
                sure(match std_types::PY_MEANS.iter().find(|(n, _)| n == name) {
                    Some((_, PyMeans::Plain(kind))) => plain_value(kind),
                    _ => Ty::Unknown,
                })
            }
            PyValue::Name(name) => match self.lookup(m, name) {
                Some(v) => v,
                None => self.builtin(name).map_or(UNKNOWN, sure),
            },
            PyValue::Import(spec, orig) => self.import(m, spec, orig),
            PyValue::This(c) => sure(Ty::Instance((m, *c), None)),
            PyValue::Class(c) => sure(Ty::Type((m, *c))),
            PyValue::Super(_) => UNKNOWN,
            PyValue::Member(on, name) => {
                let of = self.world.modules[m as usize].values;
                let of = of.and_then(|v| v.values.get(*on as usize));
                let on = self.value(m, *on);
                self.on_self = matches!(of, Some(PyValue::This(_)))
                    && matches!(on.ty, Ty::Instance(..));
                self.read(&on, name)
            }
            PyValue::Given(or, of) => {
                let v = self.value(m, *of);
                if !is_vague(&v.ty) {
                    return v;
                }
                match self.value(m, *or) {
                    or if is_ours(&or.ty) => or,
                    _ => v,
                }
            }
            PyValue::Call(callee, given) => {
                let callee = self.value(m, *callee);
                if callee.ty == Ty::Unknown {
                    return UNKNOWN;
                }
                let given: Vec<Val> = given.iter().map(|a| self.value(m, *a)).collect();
                let v = self.called(&callee, &given);
                Val {
                    sure: v.sure && callee.sure,
                    ty: v.ty,
                }
            }
            PyValue::Index(on, i) => {
                let on = self.value(m, *on);
                self.indexed(&on, *i)
            }
            PyValue::Slice(on) => {
                let on = self.value(m, *on);
                match on.ty {
                    Ty::Std(..) => on,
                    Ty::Tuple(_) => UNKNOWN,
                    _ => UNKNOWN,
                }
            }
            PyValue::Element(on) => {
                let on = self.value(m, *on);
                self.element(&on, "__iter__")
            }
            PyValue::AsyncElement(on) => {
                let mut on = self.value(m, *on);
                // An async generator, by what its body yields.
                if let Ty::Awaited(t) = &on.ty {
                    on.ty = (**t).clone();
                }
                self.element(&on, "__aiter__")
            }
            PyValue::Await(on) => {
                let on = self.value(m, *on);
                let awaited = |t: &Ty| match t {
                    Ty::Awaited(t) => (**t).clone(),
                    Ty::Outside(o) => from(o),
                    _ => Ty::Unknown,
                };
                let ty = match &on.ty {
                    Ty::Any(of) => agreed(of.iter().map(|t| sure(awaited(t)))).ty,
                    t => awaited(t),
                };
                Val { ty, sure: on.sure }
            }
            PyValue::Entered(on) => {
                let on = self.value(m, *on);
                self.entered(&on, "__enter__")
            }
            PyValue::AsyncEntered(on) => {
                let on = self.value(m, *on);
                match self.entered(&on, "__aenter__") {
                    Val {
                        ty: Ty::Awaited(t),
                        sure,
                    } => Val {
                        ty: (*t).clone(),
                        sure,
                    },
                    v => v,
                }
            }
            PyValue::Part(on, i) => {
                let on = self.value(m, *on);
                match &on.ty {
                    Ty::Tuple(parts) => Val {
                        ty: parts.get(*i as usize).cloned().unwrap_or(Ty::Unknown),
                        sure: on.sure,
                    },
                    _ => self.element(&on, "__iter__"),
                }
            }
            PyValue::Either(of) => {
                let of: Vec<Val> = of.iter().map(|v| self.value(m, *v)).collect();
                match of.iter().any(|v| v.ty == Ty::Unknown) {
                    true => UNKNOWN,
                    false => agreed(of),
                }
            }
            PyValue::Tuple(parts) => {
                let parts: Vec<Val> = parts.iter().map(|v| self.value(m, *v)).collect();
                Val {
                    sure: parts.iter().all(|p| p.sure),
                    ty: Ty::Tuple(parts.into_iter().map(|p| p.ty).collect()),
                }
            }
            // More may be added to it.
            PyValue::Many(kind, of) => {
                let mut of = self.value(m, *of);
                if matches!(of.ty, Ty::Any(_)) && plain(&of.ty) {
                    of = UNKNOWN;
                }
                let kind = match kind.as_str() {
                    "list" => "list",
                    "set" => "set",
                    "tuple" => "tuple",
                    _ => "iterator",
                };
                Val {
                    ty: of_one(kind, of.ty),
                    sure: of.sure && kind == "tuple",
                }
            }
            PyValue::Dict(key, of) => {
                let (key, mut of) = (self.value(m, *key), self.value(m, *of));
                // One of several kinds holds what is put in later, too:
                // `ctx = {"id": 1, "name": "x"}; ctx["log"] = Log()`.
                if matches!(of.ty, Ty::Any(_)) {
                    of = UNKNOWN;
                }
                Val {
                    ty: of_two("dict", key.ty, of.ty),
                    sure: false,
                }
            }
            // `__iadd__` may give anything; the built-in types do not.
            PyValue::Augmented(on) => {
                let on = self.value(m, *on);
                match on.ty {
                    Ty::Std(..) | Ty::Outside(_) => on,
                    _ => UNKNOWN,
                }
            }
            PyValue::Except(on, not) => {
                let on = self.value(m, *on);
                let not: Vec<Ty> = not.iter().map(|v| self.value(m, *v).ty).collect();
                let ty = match &on.ty {
                    // The test expects one of the tree's.
                    Ty::Outside(_) | Ty::OutsideMember(_) => Ty::Unknown,
                    Ty::Any(of) => {
                        let left: Vec<Val> = of
                            .iter()
                            .filter(|t| !not.iter().any(|n| self.is_of(t, n)))
                            .map(|t| sure(t.clone()))
                            .collect();
                        match left.is_empty() {
                            true => Ty::Unknown,
                            false => agreed(left).ty,
                        }
                    }
                    _ if not.is_empty() => Ty::Unknown,
                    t if not.iter().any(|n| self.is_of(t, n)) => Ty::Unknown,
                    t => t.clone(),
                };
                Val { ty, sure: on.sure }
            }
            PyValue::Asked(f, is) => {
                let (fm, f) = match self.value(m, *f).ty {
                    Ty::Function(m, f, _) => (m, f),
                    _ => return UNKNOWN,
                };
                let returns = self.world.function(fm, f).map(|f| &f.returns);
                match returns {
                    Some(PyType::Named(name, of))
                        if last(name) == "TypeIs" || *is && last(name) == "TypeGuard" =>
                    {
                        of.first().map_or(UNKNOWN, |t| sure(self.written(fm, t)))
                    }
                    _ => UNKNOWN,
                }
            }
            PyValue::Made(ty, call) => match self.written(m, ty) {
                t @ Ty::Instance(..) => sure(t),
                _ => self.value(m, *call),
            },
        }
    }

    /// What each of several types gives.
    fn each(
        &mut self,
        of: &[Ty],
        all_sure: bool,
        mut gives: impl FnMut(&mut Self, &Val) -> Val,
    ) -> Val {
        let of: Vec<Val> = of.iter().map(|t| gives(self, &sure(t.clone()))).collect();
        let v = agreed(of);
        Val {
            sure: v.sure && all_sure,
            ty: v.ty,
        }
    }

    /// Whether a value of `ty` is of the class `of` names. Whatever is not
    /// known to be, may not be.
    fn is_of(&mut self, ty: &Ty, of: &Ty) -> bool {
        match (ty, of) {
            (t, Ty::Any(of)) => of.iter().any(|of| self.is_of(t, of)),
            (Ty::Instance(a, _), Ty::Instance(b, _)) | (Ty::Type(a), Ty::Type(b)) => {
                self.line(*a).contains(&Base::Class(*b))
            }
            (Ty::Std(a, _), Ty::Std(b, _)) => a == b,
            (Ty::Tuple(_), Ty::Std("tuple", _)) => true,
            (Ty::Outside(a), Ty::Outside(b)) => a.path == b.path,
            _ => false,
        }
    }

    /// `on.name`
    fn read(&mut self, on: &Val, name: &str) -> Val {
        match &on.ty {
            Ty::Any(of) => self.each(&of.clone(), on.sure, |ev, v| ev.read(v, name)),
            Ty::Instance(c, args) => {
                let c = &(*c, args.clone());
                let (member, doubt) = self.member(c, name, on.sure);
                match member {
                    Member::Field(v) => Val {
                        ty: v.ty,
                        sure: v.sure && on.sure && !doubt,
                    },
                    Member::Functions((m, _), found) => {
                        let read = found.iter().any(|f| {
                            self.world.function(m, *f).is_some_and(|f| {
                                f.decorators.iter().any(|d| d.ends_with("property"))
                            })
                        });
                        let v = match (read, found.as_slice()) {
                            // The first is the getter.
                            (true, [f, ..]) => self.returned(m, *f, Some(c)),
                            (_, [f]) => sure(Ty::Function(m, *f, Some(c.clone()))),
                            // Overloads.
                            (_, [f, rest @ ..]) => {
                                let one = self.returned_by(m, &found, Some(c));
                                match one.ty == Ty::Unknown || rest.is_empty() {
                                    true => UNKNOWN,
                                    false => sure(Ty::Function(m, *f, Some(c.clone()))),
                                }
                            }
                            _ => UNKNOWN,
                        };
                        Val {
                            sure: v.sure && on.sure && !doubt,
                            ty: v.ty,
                        }
                    }
                    Member::None { .. } => UNKNOWN,
                }
            }
            Ty::Type(c) => {
                let world = self.world;
                let module = &world.modules[c.0 as usize];
                // A class written in it.
                let nested = module.values.and_then(|v| {
                    v.classes.iter().position(|n| {
                        n.outer == Some(c.1) && !n.local && last(&n.path) == name
                    })
                });
                if let Some(n) = nested {
                    return sure(Ty::Type((c.0, n as u32)));
                }
                // `Color.RED`, and an object the class body makes.
                let field = module
                    .values
                    .and_then(|v| v.classes.get(c.1 as usize))
                    .and_then(|k| k.fields.iter().find(|f| f.name == name));
                if let Some(f) = field.filter(|f| f.in_body) {
                    let PyHeld::Value(v) = f.is else {
                        return UNKNOWN;
                    };
                    if self.is_enum(*c) {
                        return sure(Ty::Instance(*c, None));
                    }
                    let v = self.value(c.0, v);
                    if !matches!(v.ty, Ty::Instance(..)) {
                        return UNKNOWN;
                    }
                    return match self.member(&(*c, None), name, true) {
                        (Member::Field(v), _) => v,
                        _ => UNKNOWN,
                    };
                }
                match self.member(&(*c, None), name, false) {
                    (Member::Functions((m, _), found), doubt) => match found.as_slice() {
                        [f] if self.world.function(m, *f).is_some_and(|f| {
                            f.decorators
                                .iter()
                                .any(|d| d == "classmethod" || d == "staticmethod")
                        }) =>
                        {
                            Val {
                                ty: Ty::Function(m, *f, Some((*c, None))),
                                sure: on.sure && !doubt,
                            }
                        }
                        _ => UNKNOWN,
                    },
                    _ => UNKNOWN,
                }
            }
            Ty::Module(path) => self.in_module(path, name),
            Ty::OutsideName(path) => sure(Ty::OutsideName(joined(path, name).into())),
            Ty::Outside(o)
                if !self.world.assigned.contains(name)
                    && !std_types::PY_SLOTS.contains(&name) =>
            {
                Val {
                    ty: match std_types::PY_HANDS_OUT.contains(&name) {
                        true => Ty::Unknown,
                        false => Ty::OutsideMember(o.clone()),
                    },
                    sure: on.sure,
                }
            }
            Ty::Std(..) => Val {
                ty: Ty::StdMember(Arc::new(on.ty.clone()), name.into()),
                sure: on.sure,
            },
            _ => UNKNOWN,
        }
    }

    fn called(&mut self, callee: &Val, given: &[Val]) -> Val {
        let nothing_ours = given.iter().all(|g| plain(&g.ty));
        match &callee.ty {
            Ty::Any(of) => {
                // Of overloads, what they declare; the one that runs may
                // not.
                let world = self.world;
                let overload = |t: &&Ty| {
                    let Ty::Function(m, f, _) = t else {
                        return false;
                    };
                    let f = world.function(*m, *f);
                    f.is_some_and(|f| f.decorators.iter().any(|d| d == "overload"))
                };
                let mut read: Vec<Ty> = of.iter().filter(overload).cloned().collect();
                if read.is_empty() {
                    read = of.to_vec();
                }
                self.each(&read, callee.sure, |ev, f| ev.called(f, given))
            }
            Ty::Type(c) => match self.member(&(*c, None), "__new__", false) {
                (Member::None { .. }, _) => sure(Ty::Instance(*c, None)),
                _ => UNKNOWN,
            },
            Ty::Function(m, f, on) => {
                let name = self.world.function(*m, *f).map(|f| f.name.as_str());
                match (on, name) {
                    (Some(c), Some(name)) => match self.member(c, name, false) {
                        (Member::Functions((m, _), found), _) => {
                            self.returned_by(m, &found, Some(c))
                        }
                        _ => UNKNOWN,
                    },
                    _ => self.returned(*m, *f, None),
                }
            }
            Ty::OutsideName(path) => {
                if matches!(&**path, "typing.TypeVar" | "typing_extensions.TypeVar") {
                    return sure(Ty::Variable);
                }
                if std_types::PY_COPIES.contains(&&**path) {
                    return given.first().cloned().unwrap_or(UNKNOWN);
                }
                if &**path == "builtins.dict" {
                    return sure(match given {
                        [
                            Val {
                                ty: t @ Ty::Std("dict", _),
                                ..
                            },
                        ] => t.clone(),
                        _ => of_two("dict", Ty::Unknown, Ty::Unknown),
                    });
                }
                if holds(path) {
                    return UNKNOWN;
                }
                let name = last(path);
                let class = name.starts_with(|c: char| c.is_ascii_uppercase())
                    && !cgg_core::stdlib::PROXY_CONSTRUCTORS.contains(&name);
                // `requests.get` is a function, `cache.get` a method.
                let stored = path.matches('.').count() > 1
                    && std_types::PY_HANDS_OUT.contains(&name);
                if !class && (!nothing_ours || stored) {
                    return UNKNOWN;
                }
                sure(Ty::Outside(Arc::new(Outside {
                    path: path.clone(),
                    exact: class,
                    // What is built around the program's own objects may
                    // give them back.
                    read: !nothing_ours,
                })))
            }
            Ty::OutsideMember(o) if nothing_ours && !o.read => sure(from(o)),
            Ty::StdMember(on, name) => sure(std_call(on, name, given)),
            Ty::Builtin(b) => self.built(*b, given),
            _ => UNKNOWN,
        }
    }

    fn built(&mut self, b: PyBuiltin, given: &[Val]) -> Val {
        let first = given.first().cloned().unwrap_or(UNKNOWN);
        let each = |ev: &mut Self, v: &Val| ev.element(v, "__iter__").ty;
        let ty = match b {
            PyBuiltin::Plain(kind) => return sure(plain_value(kind)),
            PyBuiltin::Of(kind) => of_one(kind, each(self, &first)),
            PyBuiltin::Enumerate => {
                let pair = [plain_value("int"), each(self, &first)];
                of_one("iterator", Ty::Tuple(pair.into()))
            }
            PyBuiltin::Zip => {
                let parts: Vec<Ty> = given.iter().map(|g| each(self, g)).collect();
                of_one("iterator", Ty::Tuple(parts.into()))
            }
            PyBuiltin::Filter => match given.get(1) {
                Some(of) => {
                    let ty = of_one("iterator", each(self, of));
                    return Val { ty, sure: of.sure };
                }
                None => Ty::Unknown,
            },
            PyBuiltin::Next => {
                let one = each(self, &first);
                match given.get(1).map(|d| &d.ty) {
                    None | Some(Ty::Null) => one,
                    Some(d) if *d == one => one,
                    _ => Ty::Unknown,
                }
            }
            PyBuiltin::Best => match given {
                [one] => each(self, one),
                // A key or a default.
                [one, _] if matches!(one.ty, Ty::Std(..)) => match each(self, one) {
                    t @ Ty::Instance(..) => t,
                    _ => Ty::Unknown,
                },
                _ => match given.iter().any(|g| g.ty == Ty::Unknown) {
                    true => Ty::Unknown,
                    false => return agreed(given.to_vec()),
                },
            },
        };
        Val {
            ty,
            sure: first.sure,
        }
    }

    /// What `for` over a value gives.
    fn element(&mut self, on: &Val, iter: &str) -> Val {
        let ty = match &on.ty {
            Ty::Any(of) => {
                return self.each(&of.clone(), on.sure, |ev, v| ev.element(v, iter));
            }
            Ty::Type(c) if self.is_enum(*c) => Ty::Instance(*c, None),
            Ty::Std("str", _) => plain_value("str"),
            Ty::Std(_, args) => args.first().cloned().unwrap_or(Ty::Unknown),
            Ty::Tuple(parts) => {
                return Val {
                    ty: agreed(parts.iter().cloned().map(sure)).ty,
                    sure: on.sure,
                };
            }
            Ty::Outside(o) => from(o),
            Ty::Instance(c, args) => {
                let v = self.special(on, &(*c, args.clone()), iter);
                if let Ty::Std(_, args) = &v.ty {
                    return Val {
                        ty: args.first().cloned().unwrap_or(Ty::Unknown),
                        sure: v.sure,
                    };
                }
                self.of_base(*c, |t| match t {
                    Ty::Std(_, args) => args.first().cloned(),
                    _ => None,
                })
            }
            _ => Ty::Unknown,
        };
        Val { ty, sure: on.sure }
    }

    /// What the built-in collection a class derives from gives.
    fn of_base(&mut self, c: Class, gives: impl Fn(&Ty) -> Option<Ty>) -> Ty {
        let line = self.line(c);
        let mut of = line.iter().filter_map(|b| match b {
            Base::Std(t) => gives(t),
            _ => None,
        });
        of.next().unwrap_or(Ty::Unknown)
    }

    fn indexed(&mut self, on: &Val, i: Option<i32>) -> Val {
        let of = |t: &Ty| match t {
            Ty::Std("str", _) => Some(plain_value("str")),
            Ty::Std("dict" | "mapping", args) => args.get(1).cloned(),
            Ty::Std("iterator", _) => None,
            Ty::Std(_, args) => args.first().cloned(),
            Ty::Tuple(parts) => {
                let i = i?;
                let i = match i < 0 {
                    true => parts.len().checked_sub(i.unsigned_abs() as usize)?,
                    false => i as usize,
                };
                parts.get(i).cloned()
            }
            _ => None,
        };
        let ty = match &on.ty {
            Ty::Any(any) => {
                return self.each(&any.clone(), on.sure, |ev, v| ev.indexed(v, i));
            }
            Ty::Type(c) if self.is_enum(*c) => Ty::Instance(*c, None),
            Ty::Outside(o) => from(o),
            Ty::Instance(c, args) => {
                let v = self.special(on, &(*c, args.clone()), "__getitem__");
                if v.ty != Ty::Unknown {
                    return v;
                }
                self.of_base(*c, of)
            }
            t => of(t).unwrap_or(Ty::Unknown),
        };
        Val { ty, sure: on.sure }
    }

    fn entered(&mut self, on: &Val, enter: &str) -> Val {
        let ty = match &on.ty {
            Ty::Manager(t) => (**t).clone(),
            Ty::Outside(o) => from(o),
            Ty::Any(of) => {
                return self.each(&of.clone(), on.sure, |ev, v| ev.entered(v, enter));
            }
            Ty::Instance(c, args) => {
                return self.special(on, &(*c, args.clone()), enter);
            }
            _ => Ty::Unknown,
        };
        Val { ty, sure: on.sure }
    }
}

/// `ty` with each type in it that `to` answers for replaced.
fn replaced(ty: &Ty, to: &impl Fn(&Ty) -> Option<Ty>) -> Ty {
    if let Some(t) = to(ty) {
        return t;
    }
    let all = |args: &Args| -> Args { args.iter().map(|t| replaced(t, to)).collect() };
    match ty {
        Ty::Std(kind, args) if !args.is_empty() => Ty::Std(kind, all(args)),
        Ty::Tuple(args) => Ty::Tuple(all(args)),
        Ty::Any(args) => agreed(args.iter().map(|t| sure(replaced(t, to)))).ty,
        Ty::Instance(c, Some(args)) => Ty::Instance(*c, Some(all(args))),
        Ty::Awaited(t) => Ty::Awaited(Arc::new(replaced(t, to))),
        Ty::Manager(t) => Ty::Manager(Arc::new(replaced(t, to))),
        t => t.clone(),
    }
}

/// `Self` made the class it is read on.
fn owned(ty: Ty, (class, args): &Of) -> Ty {
    match ty {
        Ty::Own => Ty::Instance(*class, args.clone()),
        Ty::Instance(..) | Ty::Outside(_) | Ty::Unknown | Ty::Type(_) => ty,
        ty => replaced(&ty, &|t| {
            (*t == Ty::Own).then(|| Ty::Instance(*class, args.clone()))
        }),
    }
}

/// Type parameters made what they are given; unknown where they are not.
fn settle_parameters(ty: &Ty, of: &impl Fn(&str) -> Option<Ty>) -> Ty {
    replaced(ty, &|t| match t {
        Ty::Parameter(name) => Some(of(name).unwrap_or(Ty::Unknown)),
        _ => None,
    })
}

/// What a value from outside gives of itself.
fn from(o: &Arc<Outside>) -> Ty {
    match o.read {
        true => Ty::Unknown,
        false => Ty::Outside(Arc::new(Outside {
            path: o.path.clone(),
            exact: false,
            read: false,
        })),
    }
}

/// Whether what a module gives may be the program's own.
fn holds(path: &str) -> bool {
    std_types::PY_HOLDER_MODULES.contains(&head(path))
        || cgg_core::stdlib::is_py_open_type_module(path)
}

/// What a method of a built-in type gives.
fn std_call(on: &Ty, name: &str, given: &[Val]) -> Ty {
    let Ty::Std(kind, args) = on else {
        return Ty::Unknown;
    };
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Ty::Unknown);
    if args.is_empty() {
        return match name {
            "split" | "rsplit" | "splitlines" => of_one("list", plain_value(kind)),
            "encode" => plain_value("bytes"),
            "decode" => plain_value("str"),
            "partition" | "rpartition" => of_one("tuple", plain_value(kind)),
            "count" | "find" | "rfind" | "index" | "rindex" => plain_value("int"),
            _ if name.starts_with("is") || name.ends_with("swith") => plain_value("bool"),
            _ if matches!(*kind, "str" | "bytes") => plain_value(kind),
            _ => Ty::Unknown,
        };
    }
    let found = std_types::PY_METHODS
        .iter()
        .find(|(kinds, n, _)| *n == name && kinds.contains(kind));
    let Some((.., gives)) = found else {
        return Ty::Unknown;
    };
    let value = || arg(args.len() - 1);
    match gives {
        PyGives::Element => value(),
        PyGives::ElementOr => match given.get(1).map(|d| &d.ty) {
            None | Some(Ty::Null) => value(),
            Some(d) if *d == value() => value(),
            _ => Ty::Unknown,
        },
        PyGives::Same => on.clone(),
        PyGives::Keys => of_one("iterator", arg(0)),
        PyGives::Values => of_one("iterator", value()),
        PyGives::Items => of_one("iterator", Ty::Tuple([arg(0), value()].into())),
        PyGives::Item => bounded(Ty::Tuple([arg(0), value()].into())),
    }
}
