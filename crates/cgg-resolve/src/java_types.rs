//! Java calls on a value whose type only other declarations tell.
//!
//! The type propagation types a receiver that is a name with a written
//! type. A chain (`Svc.of().run()`), a field of another value, an element
//! of an array or a collection, a `var`, a conditional and a lambda's
//! untyped parameter need the declarations of the whole tree. [`settle`]
//! reads them together, with the type arguments of generic classes and
//! methods, and puts the answer on the reference: the methods the call can
//! name ([`FileFacts::ns_calls`]), or the outside type it is made on
//! ([`FileFacts::dep_receivers`]), whose methods no class of the tree
//! declares. What the collections, streams and functional interfaces of the
//! JDK give is in [`library`].
//!
//! A call names the method its receiver's declared type declares or
//! inherits, never an override. Overloads are told apart by the number and the
//! types of the arguments ([`overload`]).
//! A value whose type cannot be settled leaves its call as it was: an
//! outside type is one an import, a full path or the JDK's own tables name,
//! never merely one the tree does not declare.

use cgg_core::FileFacts;
use cgg_core::facts::NsCall;
use cgg_core::ids::FileId;
use cgg_core::java::{
    ANY_COUNT, JavaBinding, JavaClassKind, JavaExpr, JavaFacts, JavaFunction, JavaTarget,
    JavaType, NONE,
};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

mod groovy;
mod library;
mod overload;

/// How many types a class may inherit from and still be read.
const MAX_BASES: usize = 256;
/// How far one value's type may lead through others.
const MAX_DEPTH: u32 = 500;

/// What is settled about one file's calls, by reference index.
type Answers = Vec<(usize, Answer)>;

enum Answer {
    To(NsCall),
    /// A method of this outside type.
    Outside(String),
}

/// Settles the calls of every Java and Groovy file. A no-op without one.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.java.is_some()) {
        return;
    }
    let answers: Vec<(usize, Answers)> = {
        let world = World::build(facts);
        world
            .files
            .par_iter()
            .enumerate()
            .map(|(i, f)| (f.at, Eval::new(&world, i).run(&facts[f.at])))
            .collect()
    };
    for (at, found) in answers {
        let f = &mut facts[at];
        for (ri, a) in found {
            match a {
                Answer::To(call) => {
                    f.ns_calls.insert(ri, call);
                }
                Answer::Outside(ty) => {
                    f.dep_receivers.insert(ri, ty);
                }
            }
        }
    }
}

/// A settled call is no guess, whatever the type propagation that has run
/// since [`settle`] made of its receiver.
pub fn confirm(facts: &mut [FileFacts]) {
    for f in facts.iter_mut().filter(|f| f.java.is_some()) {
        for ri in f.ns_calls.keys() {
            f.references[*ri].weak_receiver_type = false;
        }
    }
}

/// Type arguments; `None` for a raw type or one that gives none (`<>`).
type Args<'a> = Option<Arc<[Ty<'a>]>>;

/// A value's type.
#[derive(Clone, Debug, PartialEq)]
enum Ty<'a> {
    /// A class of the tree, by its index in [`World::classes`].
    Class(usize, Args<'a>),
    /// A type the tree does not declare, by its path; by its package where
    /// only that much is known.
    Outside(Cow<'a, str>, Args<'a>),
    Array(Arc<Ty<'a>>),
    /// A type parameter: a file of [`World::files`] and its index there.
    Var(usize, u32),
    /// The type itself, as an expression.
    Meta(Arc<Ty<'a>>),
    /// `super` in a class.
    Super(usize),
    /// The start of a path: `org` in `org.a.B.c()`.
    Package(String),
    Null,
    Unknown,
}

fn outside<'a>(path: &'static str) -> Ty<'a> {
    Ty::Outside(Cow::Borrowed(path), None)
}

fn args_of<'a>(args: Vec<Ty<'a>>) -> Args<'a> {
    Some(Arc::from(args))
}

/// The type argument at `at`.
fn argument<'a>(args: &Args<'a>, at: usize) -> Ty<'a> {
    args.as_ref()
        .and_then(|a| a.get(at))
        .cloned()
        .unwrap_or(Ty::Unknown)
}

/// Whether no class of the tree is part of the type.
fn plain(t: &Ty) -> bool {
    match t {
        Ty::Outside(_, args) => args.iter().flat_map(|a| a.iter()).all(plain),
        Ty::Array(of) => plain(of),
        Ty::Null => true,
        _ => false,
    }
}

/// A function: a file of [`World::files`] and an index in its facts.
type Fun = (usize, u32);

/// Spans that nest, by where they start: finds the innermost around a byte
/// without looking at those that have ended.
#[derive(Default)]
struct Nest {
    /// Start, end, what it is, the span around it.
    spans: Vec<(u32, u32, u32, u32)>,
}

impl Nest {
    fn build(mut spans: Vec<(u32, u32, u32)>) -> Self {
        spans.sort_by_key(|(start, end, _)| (*start, std::cmp::Reverse(*end)));
        let mut out: Vec<(u32, u32, u32, u32)> = Vec::with_capacity(spans.len());
        let mut open: Vec<u32> = Vec::new();
        for (start, end, id) in spans {
            while open.last().is_some_and(|i| out[*i as usize].1 <= start) {
                open.pop();
            }
            out.push((start, end, id, open.last().copied().unwrap_or(NONE)));
            open.push(out.len() as u32 - 1);
        }
        Nest { spans: out }
    }

    fn at(&self, byte: u32) -> Option<u32> {
        self.around(byte).next()
    }

    /// The spans around `byte`, innermost first.
    fn around(&self, byte: u32) -> impl Iterator<Item = u32> {
        let from = self.spans.partition_point(|s| s.0 <= byte);
        let from = from.checked_sub(1).map(|i| i as u32);
        std::iter::successors(from, |i| {
            Some(self.spans[*i as usize].3).filter(|i| *i != NONE)
        })
        .map(|i| self.spans[i as usize])
        .filter(move |s| byte < s.1)
        .map(|s| s.2)
    }
}

struct File<'a> {
    /// The index in the run's facts.
    at: usize,
    id: FileId,
    java: &'a JavaFacts,
    first_class: usize,
    dir: Vec<&'a str>,
    /// Name → path, of `import a.B;`.
    singles: HashMap<&'a str, &'a str>,
    /// `import a.*;`.
    stars: Vec<&'a str>,
    /// Name → the types it is taken from, of `import static a.B.name;`.
    members: HashMap<&'a str, Vec<&'a str>>,
    /// `import static a.B.*;`.
    member_stars: Vec<&'a str>,
    spans: Nest,
    params: HashMap<&'a str, Nest>,
}

struct Class<'a> {
    file: usize,
    name: &'a str,
    kind: JavaClassKind,
    outer: Option<usize>,
    inner: HashMap<&'a str, usize>,
    methods: HashMap<&'a str, Vec<Fun>>,
    constructors: Vec<Fun>,
    /// Name → its type, [`NONE`] for an enum's constant.
    fields: HashMap<&'a str, u32>,
    /// Its type parameters in its file.
    params: (u32, u32),
    /// The superclass and the interfaces, as types.
    bases: Vec<Ty<'a>>,
    extends: bool,
    /// The class and all it inherits from, superclasses first, each with
    /// its type arguments in terms of the class's own parameters.
    order: Vec<(usize, Args<'a>)>,
    /// The outside types it inherits from, alike.
    beyond: Vec<Ty<'a>>,
    /// Something is not known of its members.
    open: bool,
    /// Another class of the tree has its path.
    copied: bool,
}

struct World<'a> {
    files: Vec<File<'a>>,
    classes: Vec<Class<'a>>,
    /// Package → name → the top-level classes of it.
    packages: HashMap<&'a str, HashMap<&'a str, Vec<usize>>>,
    /// The same of the classes other JVM languages declare.
    foreign: HashMap<&'a str, HashSet<&'a str>>,
    /// The names of files that declare no class of their name: the parser
    /// may have lost it.
    lost: HashSet<&'a str>,
    /// The first parts of the paths the tree's own packages have.
    roots: HashSet<String>,
    /// What only Groovy files read.
    groovy: groovy::Tree<'a>,
    /// Outside type (none of the JDK's) → the methods classes of the tree
    /// that extend or implement it have.
    implemented: HashMap<String, HashSet<&'a str>>,
}

/// What a type's name means.
enum Named<'a> {
    Class(usize),
    Outside(Cow<'a, str>),
    Unknown,
}

impl<'a> World<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut w = World {
            files: Vec::new(),
            classes: Vec::new(),
            packages: HashMap::new(),
            foreign: HashMap::new(),
            lost: HashSet::new(),
            roots: roots(facts),
            groovy: groovy::Tree::default(),
            implemented: HashMap::new(),
        };
        for (at, f) in facts.iter().enumerate() {
            match f.java.as_deref() {
                Some(java) => w.add(at, f, java),
                None if matches!(f.language.as_str(), "kotlin" | "groovy" | "scala") => {
                    let package = f.packages.first().map_or("", String::as_str);
                    let of = w.foreign.entry(package).or_default();
                    for c in &f.classes {
                        let own = c
                            .class_qn
                            .strip_prefix(package)
                            .map_or(c.class_qn.as_str(), |r| r.trim_start_matches('.'));
                        of.extend(own.split(['.', ':']).next());
                    }
                }
                None => {}
            }
        }
        w.inherit();
        w
    }

    fn add(&mut self, at: usize, f: &'a FileFacts, java: &'a JavaFacts) {
        let first_class = self.classes.len();
        let file = self.files.len();
        for c in &java.classes {
            let name = java.name(c.name);
            let outer = (c.outer != NONE).then(|| first_class + c.outer as usize);
            let i = self.classes.len();
            if !name.is_empty() {
                match outer {
                    Some(o) => {
                        self.classes[o].inner.entry(name).or_insert(i);
                    }
                    None => {
                        let of = self.packages.entry(&java.package).or_default();
                        of.entry(name).or_default().push(i);
                    }
                }
            }
            self.classes.push(Class {
                file,
                name,
                kind: c.kind,
                outer,
                inner: HashMap::new(),
                methods: HashMap::new(),
                constructors: Vec::new(),
                fields: HashMap::new(),
                params: c.params,
                bases: Vec::new(),
                extends: c.extends,
                order: Vec::new(),
                beyond: Vec::new(),
                open: java.broken,
                copied: false,
            });
        }
        for (i, m) in java.functions.iter().enumerate() {
            let c = &mut self.classes[first_class + m.owner as usize];
            if m.constructor {
                c.constructors.push((file, i as u32));
            } else {
                let of = c.methods.entry(java.name(m.name)).or_default();
                of.push((file, i as u32));
            }
        }
        for v in &java.fields {
            let c = &mut self.classes[first_class + v.owner as usize];
            c.fields.insert(java.name(v.name), v.ty);
        }
        // What `@Delegate` adds is known by name alone.
        let delegates = |d: &&cgg_core::DefRecord| {
            d.start_byte == d.end_byte
                && d.attributes.iter().any(|a| a == "derive:lombok.Delegate")
        };
        if f.definitions.iter().any(|d| delegates(&d)) {
            for c in &mut self.classes[first_class..] {
                c.open = true;
            }
        }
        let path = f.path.to_str().unwrap_or("");
        let mut dir: Vec<&str> =
            path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
        let stem = dir.pop().and_then(|n| {
            n.strip_suffix(".java")
                .or_else(|| n.strip_suffix(".groovy"))
        });
        if let Some(stem) = stem
            && java.broken
            && !java.classes.iter().any(|c| java.name(c.name) == stem)
        {
            match java.groovy {
                true => self.groovy.lost.insert(stem),
                false => self.lost.insert(stem),
            };
        }
        self.groovy
            .lent
            .extend(java.lent.iter().map(|n| java.name(*n)));
        let mut singles = HashMap::new();
        let mut stars = Vec::new();
        let mut members = HashMap::new();
        let mut member_stars = Vec::new();
        for i in &java.imports {
            if i.star {
                match i.is_static {
                    true => member_stars.push(i.path.as_str()),
                    false => stars.push(i.path.as_str()),
                }
            } else {
                let (of, name) = i.path.rsplit_once('.').unwrap_or(("", &i.path));
                if let Some(alias) = &i.alias {
                    if !i.is_static {
                        singles.insert(alias.as_str(), i.path.as_str());
                    }
                    continue;
                }
                if i.is_static {
                    members.entry(name).or_insert_with(Vec::new).push(of);
                }
                // `import static a.B.C;` may name a class or a member.
                if !i.is_static || name.starts_with(char::is_uppercase) {
                    singles.entry(name).or_insert(i.path.as_str());
                }
            }
        }
        let spans = java
            .classes
            .iter()
            .enumerate()
            .filter(|(_, c)| c.end_byte > 0)
            .map(|(i, c)| (c.start_byte, c.end_byte, i as u32))
            .collect();
        let mut params: HashMap<&str, Vec<(u32, u32, u32)>> = HashMap::new();
        for (i, p) in java.params.iter().enumerate() {
            let of = params.entry(java.name(p.name)).or_default();
            of.push((p.start_byte, p.end_byte, i as u32));
        }
        self.files.push(File {
            at,
            id: f.file,
            java,
            first_class,
            dir,
            singles,
            stars,
            members,
            member_stars,
            spans: Nest::build(spans),
            params: params
                .into_iter()
                .map(|(n, spans)| (n, Nest::build(spans)))
                .collect(),
        });
    }

    /// Reads every class's bases, then what each inherits from.
    fn inherit(&mut self) {
        let world = &*self;
        let copies: Vec<usize> = world
            .packages
            .values()
            .flat_map(HashMap::values)
            .filter(|c| c.len() > 1)
            .flat_map(|all| {
                // Java does not see Groovy's.
                let java = all.iter().filter(|c| !world.is_groovy(**c)).count();
                all.iter().filter(move |c| world.is_groovy(**c) || java > 1)
            })
            .copied()
            .collect();
        for c in copies {
            self.classes[c].copied = true;
        }
        for i in 0..self.classes.len() {
            // Those around a class come before it.
            if let Some(o) = self.classes[i].outer {
                self.classes[i].copied = self.classes[o].copied;
            }
        }
        let bases: Vec<Vec<Ty>> = (0..self.classes.len())
            .into_par_iter()
            .map(|i| {
                let c = &self.classes[i];
                let f = &self.files[c.file];
                let written = &f.java.classes[i - f.first_class];
                written
                    .bases
                    .iter()
                    .map(|t| {
                        let t = &f.java.types[*t as usize];
                        // A base is named from outside the class.
                        let ty = self.resolve(c.file, c.outer, written.start_byte, t);
                        match ty {
                            Ty::Class(b, _) if b == i => Ty::Unknown,
                            t => t,
                        }
                    })
                    .collect()
            })
            .collect();
        for (c, b) in self.classes.iter_mut().zip(bases) {
            c.bases = b;
        }
        let orders: Vec<_> = (0..self.classes.len())
            .into_par_iter()
            .map(|i| self.ancestry(i))
            .collect();
        for (c, (order, beyond, open)) in self.classes.iter_mut().zip(orders) {
            c.order = order;
            c.beyond = beyond;
            c.open |= open;
        }
        if self.files.iter().any(|f| f.java.groovy) {
            self.groovy.implement(&self.classes);
            self.find_extensions();
        }
        for (i, c) in self.classes.iter().enumerate() {
            if self.is_groovy(i) {
                continue;
            }
            for b in &c.beyond {
                let Ty::Outside(p, _) = b else { continue };
                if p.starts_with("java.") || p.starts_with("javax.") {
                    continue;
                }
                let of = self.implemented.entry(p.to_string()).or_default();
                of.extend(c.methods.keys());
                // What it inherits may be what implements the type's method.
                if c.bases.contains(b) {
                    for (k, _) in c.order.iter().skip(1) {
                        of.extend(self.classes[*k].methods.keys());
                    }
                }
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn ancestry(&self, class: usize) -> (Vec<(usize, Args<'a>)>, Vec<Ty<'a>>, bool) {
        let mut order: Vec<(usize, Args)> = Vec::new();
        let mut seen: HashSet<usize> = HashSet::new();
        let mut beyond: Vec<Ty> = Vec::new();
        let mut open = false;
        let mut interfaces: VecDeque<(usize, Args)> = VecDeque::new();
        let mut next = Some((class, self.own_args(class)));
        while let Some((c, args)) = next.take().or_else(|| interfaces.pop_front()) {
            if !seen.insert(c) {
                continue;
            }
            if order.len() == MAX_BASES {
                open = true;
                break;
            }
            let k = &self.classes[c];
            open |= self.files[k.file].java.broken;
            for (i, b) in k.bases.iter().enumerate() {
                match self.with(b, c, &args, &[]) {
                    Ty::Class(b, args) if i == 0 && k.extends => next = Some((b, args)),
                    Ty::Class(b, args) => interfaces.push_back((b, args)),
                    t @ Ty::Outside(..) => beyond.push(t),
                    _ => open = true,
                }
            }
            order.push((c, args));
        }
        (order, beyond, open)
    }

    /// The type parameters of a class, as its arguments inside it.
    fn own_args(&self, class: usize) -> Args<'a> {
        let c = &self.classes[class];
        let (from, count) = c.params;
        (count > 0)
            .then(|| args_of((from..from + count).map(|i| Ty::Var(c.file, i)).collect()))
            .flatten()
    }

    /// `t`, declared in `class`, for a value of it with the arguments
    /// `args`: its parameters replaced, and those of a method by `bound`.
    fn with(
        &self,
        t: &Ty<'a>,
        class: usize,
        args: &Args<'a>,
        bound: &[(u32, Ty<'a>)],
    ) -> Ty<'a> {
        let all = |of: &Args<'a>| -> Args<'a> {
            let of = of.as_ref()?;
            args_of(
                of.iter()
                    .map(|t| self.with(t, class, args, bound))
                    .collect(),
            )
        };
        match t {
            Ty::Var(file, i) => {
                let k = &self.classes[class];
                if *file == k.file && (k.params.0..k.params.0 + k.params.1).contains(i) {
                    return argument(args, (*i - k.params.0) as usize);
                }
                let of = bound.iter().find(|(p, _)| *file == k.file && p == i);
                of.map_or(Ty::Unknown, |(_, t)| t.clone())
            }
            Ty::Class(c, of) => Ty::Class(*c, all(of)),
            Ty::Outside(p, of) => Ty::Outside(p.clone(), all(of)),
            Ty::Array(of) => match self.with(of, class, args, bound) {
                Ty::Unknown => Ty::Unknown,
                t => Ty::Array(Arc::new(t)),
            },
            t => t.clone(),
        }
    }

    fn function(&self, f: Fun) -> &'a JavaFunction {
        &self.files[f.0].java.functions[f.1 as usize]
    }

    fn owner_of(&self, f: Fun) -> usize {
        self.files[f.0].first_class + self.function(f).owner as usize
    }

    fn is_groovy(&self, class: usize) -> bool {
        self.files[self.classes[class].file].java.groovy
    }

    /// The innermost class around `byte`.
    fn class_at(&self, file: usize, byte: u32) -> Option<usize> {
        let f = &self.files[file];
        Some(f.first_class + f.spans.at(byte)? as usize)
    }

    /// The source root of a file: its directory without its package's.
    fn root(&self, file: usize) -> &[&'a str] {
        let f = &self.files[file];
        let mut dir = f.dir.as_slice();
        for name in f.java.package.rsplit('.') {
            match dir.split_last() {
                Some((last, rest)) if *last == name => dir = rest,
                _ => return &f.dir,
            }
        }
        dir
    }

    /// The top-level class `name` of a package, seen from `file`: of
    /// several copies, the one nearest the file.
    fn top_level(&self, file: usize, package: &str, name: &str) -> Option<Named<'a>> {
        let visible: Vec<usize>;
        let found = match self.packages.get(package).and_then(|p| p.get(name)) {
            // A Groovy class is not known to Java's reading.
            Some(f) if !self.files[file].java.groovy => {
                visible = f.iter().copied().filter(|c| !self.is_groovy(*c)).collect();
                if visible.is_empty() {
                    return Some(Named::Unknown);
                }
                &visible
            }
            Some(f) => f,
            None => {
                let of = self.foreign.get(package);
                return of
                    .is_some_and(|p| p.contains(name))
                    .then_some(Named::Unknown);
            }
        };
        if let [one] = found.as_slice() {
            return Some(Named::Class(*one));
        }
        let near = |c: &usize| {
            let of = self.classes[*c].file;
            let (a, b) = (&self.files[of].dir, &self.files[file].dir);
            let shared = a.iter().zip(b).take_while(|(a, b)| a == b).count();
            (of == file, shared)
        };
        let best = found.iter().map(near).max()?;
        let mut nearest = found.iter().filter(|c| near(c) == best);
        let one = *nearest.next()?;
        Some(match nearest.next() {
            Some(_) => Named::Unknown,
            None => Named::Class(one),
        })
    }

    /// The class `name` that `c` declares or inherits.
    fn inner(&self, c: usize, name: &str) -> Option<usize> {
        let k = &self.classes[c];
        k.inner.get(name).copied().or_else(|| {
            let above = k.order.iter().skip(1);
            above
                .filter_map(|(b, _)| self.classes[*b].inner.get(name))
                .next()
                .copied()
        })
    }

    /// What the full path `a.b.C.D` names, seen from `file`.
    fn at_path(&self, file: usize, path: &'a str) -> Named<'a> {
        // The package is as a rule written in lower case, but need not be.
        let mut end = path.len();
        let mut tops = Vec::new();
        while let Some(dot) = path[..end].rfind('.') {
            tops.push((dot, end));
            end = dot;
        }
        for (dot, end) in tops {
            match self.top_level(file, &path[..dot], &path[dot + 1..end]) {
                Some(Named::Class(c)) => {
                    let rest = path[end..].split('.').filter(|s| !s.is_empty());
                    return self.below(c, rest);
                }
                Some(n) => return n,
                None => {}
            }
        }
        let last = path.rsplit('.').next().unwrap_or(path);
        if self.is_lost(file, last) || self.is_own(path) {
            return Named::Unknown;
        }
        Named::Outside(Cow::Borrowed(path))
    }

    /// The class the names `rest` lead to from `c`.
    fn below<'s>(&self, c: usize, rest: impl Iterator<Item = &'s str>) -> Named<'a> {
        let mut at = c;
        for name in rest {
            match self.inner(at, name) {
                Some(i) => at = i,
                None => return Named::Unknown,
            }
        }
        Named::Class(at)
    }

    /// Whether a file named after the class `name` did not parse.
    fn is_lost(&self, file: usize, name: &str) -> bool {
        self.lost.contains(name)
            || self.files[file].java.groovy && self.groovy.lost.contains(name)
    }

    /// Whether a class the tree does not hold is one its build generates,
    /// or another part of the project: what it has may be the tree's.
    fn is_own(&self, path: &str) -> bool {
        let mut ends = path.match_indices('.').map(|(i, _)| i).take(3);
        ends.any(|i| self.roots.contains(&path[..i]))
    }

    /// What a type's name means in `class` of `file`; `None` where nothing
    /// says.
    fn named(&self, file: usize, class: Option<usize>, path: &'a str) -> Named<'a> {
        let (head, rest) = match path.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (path, None),
        };
        match (self.head(file, class, head), rest) {
            (Some(n), None) => n,
            (Some(Named::Class(c)), Some(rest)) => self.below(c, rest.split('.')),
            (Some(Named::Outside(p)), Some(rest)) => {
                Named::Outside(Cow::Owned(format!("{p}.{rest}")))
            }
            (Some(Named::Unknown), _) => Named::Unknown,
            (None, Some(_)) => self.at_path(file, path),
            (None, None) => Named::Unknown,
        }
    }

    /// The types `import static` takes a member of this name from; `true`
    /// with those it takes every member from.
    fn brings(
        &self,
        file: usize,
        name: &str,
    ) -> impl Iterator<Item = (&'a str, bool)> + use<'_, 'a> {
        let f = &self.files[file];
        let named = f.members.get(name).into_iter().flatten();
        let named = named.map(|of| (*of, false));
        named.chain(f.member_stars.iter().map(|of| (*of, true)))
    }

    /// What the first name of a type means: a class around, one those
    /// inherit, an import, the package, an `import a.*`, `java.lang`.
    fn head(
        &self,
        file: usize,
        class: Option<usize>,
        name: &'a str,
    ) -> Option<Named<'a>> {
        let mut around = class;
        let mut inherits = false;
        while let Some(c) = around {
            let k = &self.classes[c];
            if k.name == name {
                return Some(Named::Class(c));
            }
            if let Some(i) = self.inner(c, name) {
                return Some(Named::Class(i));
            }
            inherits |= !k.beyond.is_empty() || k.order.is_empty() && !k.bases.is_empty();
            around = k.outer;
        }
        let f = &self.files[file];
        if let Some(path) = f.singles.get(name) {
            return Some(self.at_path(file, path));
        }
        // `Entry` in a class that is a `Map` is the map's.
        if inherits && name == "Entry" {
            return Some(Named::Unknown);
        }
        if let Some(n) = self.top_level(file, &f.java.package, name) {
            return Some(n);
        }
        let mut found = None;
        for star in &f.stars {
            // `import a.Outer.*;` brings the classes of `Outer`.
            let n = self.top_level(file, star, name).or_else(|| {
                let Named::Class(o) = self.at_path(file, star) else {
                    return None;
                };
                self.inner(o, name).map(Named::Class)
            });
            match (n, &found) {
                (Some(n), None) => found = Some(n),
                (Some(_), Some(_)) => return Some(Named::Unknown),
                _ => {}
            }
        }
        if found.is_some() {
            return found;
        }
        if self.is_lost(file, name) {
            return Some(Named::Unknown);
        }
        if f.java.groovy
            && let Some(path) = groovy::default_import(name)
        {
            return Some(Named::Outside(path));
        }
        let declares =
            |p: &str| cgg_core::stdlib::java_package_declares(p, name).unwrap_or(false);
        let of = f
            .stars
            .iter()
            .copied()
            .chain(["java.lang"])
            .find(|p| declares(p));
        of.map(|p| Named::Outside(Cow::Owned(format!("{p}.{name}"))))
    }

    /// A type written at `byte` of `file`, inside `class`.
    fn resolve(
        &self,
        file: usize,
        class: Option<usize>,
        byte: u32,
        t: &JavaType,
    ) -> Ty<'a> {
        let f = &self.files[file];
        let name = f.java.name(t.name);
        if name.is_empty() {
            return Ty::Unknown;
        }
        let mut ty = if let Some(p) = f.params.get(name).and_then(|n| n.at(byte)) {
            Ty::Var(file, p)
        } else if is_primitive(name) {
            Ty::Outside(Cow::Borrowed(name), None)
        } else {
            let args = || -> Args<'a> {
                let of = t.args.iter();
                let of = of.map(|a| self.resolve(file, class, byte, a)).collect();
                (!t.args.is_empty()).then(|| args_of(of)).flatten()
            };
            match self.named(file, class, name) {
                Named::Class(c) => {
                    let fits = t.args.len() == self.classes[c].params.1 as usize;
                    Ty::Class(c, if fits { args() } else { None })
                }
                Named::Outside(p) => Ty::Outside(p, args()),
                Named::Unknown => return Ty::Unknown,
            }
        };
        for _ in 0..t.dims {
            ty = Ty::Array(Arc::new(ty));
        }
        ty
    }

    /// The type of an entry of a file's types, written at `byte`.
    fn written(&self, file: usize, class: Option<usize>, byte: u32, t: u32) -> Ty<'a> {
        match self.files[file].java.types.get(t as usize) {
            Some(t) => self.resolve(file, class, byte, t),
            None => Ty::Unknown,
        }
    }

    /// The type a parameter is bounded by.
    fn bound(&self, file: usize, param: u32) -> Ty<'a> {
        let p = &self.files[file].java.params[param as usize];
        if p.bound == NONE {
            return outside("java.lang.Object");
        }
        let class = self.class_at(file, p.start_byte);
        self.written(file, class, p.start_byte, p.bound)
    }

    /// The arguments the class at `k` of `c`'s order has for a value of `c`
    /// with the arguments `args`.
    fn above(&self, c: usize, args: &Args<'a>, k: &Args<'a>) -> Args<'a> {
        let k = k.as_ref()?;
        args_of(k.iter().map(|t| self.with(t, c, args, &[])).collect())
    }

    /// The field `name` that `c` declares or inherits.
    fn field(&self, c: usize, args: &Args<'a>, name: &str) -> Option<Ty<'a>> {
        self.classes[c].order.iter().find_map(|(k, of)| {
            let class = &self.classes[*k];
            let ty = *class.fields.get(name)?;
            if ty == NONE {
                return Some(Ty::Class(*k, None));
            }
            let f = &self.files[class.file];
            let byte = f.java.classes[*k - f.first_class].start_byte;
            let ty = self.written(class.file, Some(*k), byte, ty);
            Some(self.with(&ty, *k, &self.above(c, args, of), &[]))
        })
    }

    /// The methods `name` that a call of so many arguments on a `c` can
    /// name, each with the arguments of the class that declares it; one
    /// that a nearer class overrides left out.
    fn methods(
        &self,
        c: usize,
        args: &Args<'a>,
        name: &str,
        count: usize,
    ) -> Vec<(Fun, Args<'a>)> {
        let mut out: Vec<(Fun, Args)> = Vec::new();
        for varargs in [false, true] {
            for (k, of) in &self.classes[c].order {
                let class = &self.classes[*k];
                let before = out.len();
                // An interface's static method is not inherited.
                let own = *k == c || class.kind != JavaClassKind::Interface;
                for f in class.methods.get(name).into_iter().flatten() {
                    if self.takes(*f, count, varargs)
                        && !(varargs && self.takes(*f, count, false))
                        && (own || !self.function(*f).is_static)
                        && !out[..before].iter().any(|(g, _)| self.alike(*g, *f))
                    {
                        out.push((*f, self.above(c, args, of)));
                    }
                }
            }
        }
        out
    }

    fn takes(&self, f: Fun, count: usize, varargs: bool) -> bool {
        let f = self.function(f);
        match varargs {
            false => f.params.len() == count,
            true => f.varargs && count + 1 >= f.params.len(),
        }
    }

    /// Whether two methods of one name take the same types.
    fn alike(&self, a: Fun, b: Fun) -> bool {
        let (pa, pb) = (&self.function(a).params, &self.function(b).params);
        let (fa, fb) = (self.files[a.0].java, self.files[b.0].java);
        pa.len() == pb.len()
            && pa.iter().zip(pb).all(|(x, y)| {
                let (x, y) = (&fa.types[*x as usize], &fb.types[*y as usize]);
                let last = |n: &'a str| n.rsplit('.').next().unwrap_or(n);
                let (nx, ny) = (last(fa.name(x.name)), last(fb.name(y.name)));
                nx == ny && x.dims == y.dims
                    // `f(T)` of a generic base and the `f(String)` over it.
                    || self.files[a.0].params.contains_key(nx)
                    || self.files[b.0].params.contains_key(ny)
            })
    }
}

/// The first parts of the paths of the tree's own packages: three names, or
/// two where the tree has several projects' packages below them.
fn roots(facts: &[FileFacts]) -> HashSet<String> {
    let mut thirds: HashMap<String, HashMap<&str, usize>> = HashMap::new();
    let mut out = HashSet::new();
    for f in facts {
        let package = match (&f.java, f.language.as_str()) {
            (Some(j), _) => j.package.as_str(),
            (None, "kotlin" | "groovy" | "scala") => {
                f.packages.first().map_or("", String::as_str)
            }
            _ => continue,
        };
        let mut parts = package.splitn(4, '.');
        let (a, b, c) = (parts.next(), parts.next(), parts.next());
        match (a, b, c) {
            (Some("" | "java" | "javax"), ..) | (None, ..) => {}
            (Some(a), Some(b), Some(c)) => {
                let of = thirds.entry(format!("{a}.{b}")).or_default();
                *of.entry(c).or_default() += 1;
            }
            _ => {
                out.insert(package.to_string());
            }
        }
    }
    for (two, of) in thirds {
        let (all, most) = (of.values().sum::<usize>(), of.values().max());
        if most.is_some_and(|m| m * 5 < all * 4) {
            out.insert(two);
        } else {
            out.extend(of.keys().map(|c| format!("{two}.{c}")));
        }
    }
    out
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "int" | "long" | "boolean" | "double" | "float" | "char" | "byte" | "short"
    )
}

/// What every object has.
fn object_method<'a>(name: &str) -> Option<Ty<'a>> {
    Some(match name {
        "toString" => outside("java.lang.String"),
        "equals" => outside("boolean"),
        "hashCode" => outside("int"),
        "notify" | "notifyAll" | "wait" => outside("java.lang.Object"),
        "getClass" => outside("java.lang.Class"),
        _ => return None,
    })
}

#[derive(Clone)]
enum Called {
    To(Vec<Fun>, bool),
    Outside(String),
}

enum Slot<'a> {
    Open,
    /// Being read: a value that leads back to itself has no type.
    Busy,
    Done(Ty<'a>),
}

/// Reads the expressions of one file.
struct Eval<'w, 'a> {
    w: &'w World<'a>,
    file: usize,
    java: &'a JavaFacts,
    /// By name, the locals of the file.
    locals: HashMap<u32, Nest>,
    types: Vec<Slot<'a>>,
    bound: Vec<Slot<'a>>,
    /// The closures of the file, where one has a delegate.
    closures: Nest,
    /// What each call expression calls.
    calls: HashMap<u32, Called>,
    depth: u32,
    /// What was read since a type was assumed (`groovy.rs`).
    assumed: groovy::Assumed,
}

impl<'w, 'a> Eval<'w, 'a> {
    fn new(w: &'w World<'a>, file: usize) -> Self {
        let java = w.files[file].java;
        let mut locals: HashMap<u32, Vec<(u32, u32, u32)>> = HashMap::new();
        for (i, l) in java.locals.iter().enumerate() {
            let of = locals.entry(l.name).or_default();
            of.push((l.start_byte, l.end_byte, i as u32));
        }
        let open = |n: usize| (0..n).map(|_| Slot::Open).collect();
        Eval {
            w,
            file,
            java,
            locals: locals
                .into_iter()
                .map(|(n, s)| (n, Nest::build(s)))
                .collect(),
            types: open(java.exprs.len()),
            bound: open(java.locals.len()),
            closures: groovy::closures(java),
            calls: HashMap::new(),
            depth: 0,
            assumed: Default::default(),
        }
    }

    fn run(mut self, facts: &FileFacts) -> Answers {
        let mut out = Vec::new();
        let mut at: HashMap<(u32, &str), VecDeque<usize>> = HashMap::new();
        for (ri, r) in facts.references.iter().enumerate() {
            if !r.value_ref
                && !r.constructs
                && r.receiver_hint != cgg_core::VALUE_REF_HINT
            {
                let of = at.entry((r.site_byte, r.name.as_str())).or_default();
                of.push_back(ri);
            }
        }
        for s in &self.java.sites {
            let JavaExpr::Call {
                on,
                name,
                args,
                count,
            } = self.java.exprs[s.expr as usize].1
            else {
                continue;
            };
            let Some(ri) = at
                .get_mut(&(s.site_byte, self.java.name(name)))
                .and_then(VecDeque::pop_front)
            else {
                continue;
            };
            if on == NONE {
                if self.java.groovy
                    && let Some(defs) = self.lent_bare(s.expr)
                {
                    out.push((ri, Answer::To(self.call(&defs, false))));
                }
                continue;
            }
            if self.java.groovy
                && let Some(defs) = self.called(on, name, self.java.args_of(args, count))
            {
                out.push((ri, Answer::To(self.call(&defs, false))));
                continue;
            }
            if !self.needs(on) {
                continue;
            }
            self.eval(s.expr);
            match self.calls.remove(&s.expr) {
                Some(Called::To(defs, doubt)) => {
                    out.push((ri, Answer::To(self.call(&defs, doubt))));
                }
                Some(Called::Outside(ty))
                    if self.java.groovy
                        && self.may_be_lent(&ty, self.java.name(name), s.expr) => {}
                // The value may be of the class of the tree that implements
                // the type: left to the search by name.
                Some(Called::Outside(ty))
                    if self
                        .w
                        .implemented
                        .get(&ty)
                        .is_some_and(|m| m.contains(self.java.name(name))) => {}
                Some(Called::Outside(ty)) => out.push((ri, Answer::Outside(ty))),
                None if self.java.groovy
                    && count != ANY_COUNT
                    && matches!(self.eval(on), Ty::Unknown) =>
                {
                    let args = self.java.args_of(args, count);
                    let name = self.java.name(name);
                    if let Some(defs) = self.each_held(on, name, args) {
                        out.push((ri, Answer::To(self.call(&defs, true))));
                    }
                }
                None => {}
            }
        }
        out
    }

    /// Whether a receiver is one the type propagation cannot type, or reads
    /// by the last part of a name (`Map.Entry`).
    fn needs(&mut self, on: u32) -> bool {
        !matches!(
            self.java.exprs[on as usize].1,
            JavaExpr::This(0)
                | JavaExpr::Super
                | JavaExpr::New { .. }
                | JavaExpr::Value(_)
                | JavaExpr::Unknown
        )
    }

    fn call(&self, defs: &[Fun], doubtful: bool) -> NsCall {
        let qn = defs.first().map_or(String::new(), |d| {
            let c = &self.w.classes[self.w.owner_of(*d)];
            let f = &self.w.files[d.0];
            format!("{}.{}", c.name, f.java.name(self.w.function(*d).name))
        });
        NsCall {
            qn,
            defs: defs
                .iter()
                .map(|d| (self.w.files[d.0].id, self.w.function(*d).start_byte))
                .collect(),
            doubtful,
        }
    }

    fn eval(&mut self, i: u32) -> Ty<'a> {
        // A long chain is read from its start, not by recursion.
        let mut chain = Vec::new();
        let mut at = i;
        while let Slot::Open = self.types[at as usize] {
            chain.push(at);
            match self.java.exprs[at as usize].1 {
                JavaExpr::Call { on, .. }
                | JavaExpr::Member(on, _)
                | JavaExpr::Index(on)
                    if on != NONE =>
                {
                    at = on;
                }
                _ => break,
            }
        }
        for at in chain.into_iter().rev() {
            if self.depth == MAX_DEPTH {
                return Ty::Unknown;
            }
            self.depth += 1;
            self.types[at as usize] = Slot::Busy;
            let t = self.read(at);
            self.types[at as usize] = Slot::Done(t);
            self.assumed.read(at, false);
            self.depth -= 1;
        }
        match (&self.types[i as usize], self.java.exprs[i as usize]) {
            (Slot::Done(t), _) => t.clone(),
            // `n = n.next()`, read for `n`, whose type is assumed.
            (Slot::Busy, (byte, JavaExpr::Name(n))) if self.java.groovy => {
                self.name(n, byte, self.w.class_at(self.file, byte))
            }
            _ => Ty::Unknown,
        }
    }

    fn read(&mut self, i: u32) -> Ty<'a> {
        let (byte, e) = self.java.exprs[i as usize];
        let here = self.w.class_at(self.file, byte);
        let written = |t: u32| self.w.written(self.file, here, byte, t);
        match e {
            JavaExpr::Name(n) => self.name(n, byte, here),
            JavaExpr::This(name) => self.this(name, here),
            JavaExpr::Super => here.map_or(Ty::Unknown, Ty::Super),
            JavaExpr::Member(on, n) => {
                let t = self.eval(on);
                self.member(&t, self.java.name(n))
            }
            JavaExpr::Call {
                on,
                name,
                args,
                count,
            } => {
                let name = self.java.name(name);
                if count == ANY_COUNT {
                    return self.invoke_spread(i, on, name);
                }
                let args = self.java.args_of(args, count);
                if on == NONE {
                    return self.invoke_bare(name, args, byte, here);
                }
                let t = self.eval(on);
                let (called, ty) = self.invoke(&t, name, args);
                if let Some(c) = called {
                    self.calls.insert(i, c);
                }
                ty
            }
            JavaExpr::New { ty, args, count } => {
                if count == ANY_COUNT {
                    return written(ty);
                }
                let args = self.java.args_of(args, count);
                self.construct(written(ty), args)
            }
            JavaExpr::Anonymous(c) => {
                Ty::Class(self.w.files[self.file].first_class + c as usize, None)
            }
            JavaExpr::Index(on) => match self.eval(on) {
                Ty::Array(of) => (*of).clone(),
                t if self.java.groovy => self.indexed(&t),
                _ => Ty::Unknown,
            },
            JavaExpr::Value(t) => written(t),
            JavaExpr::Type(t) => match written(t) {
                Ty::Unknown => Ty::Unknown,
                t => Ty::Meta(Arc::new(t)),
            },
            JavaExpr::ClassOf(t) => {
                let of = args_of(vec![written(t)]);
                Ty::Outside(Cow::Borrowed("java.lang.Class"), of)
            }
            JavaExpr::Null => Ty::Null,
            JavaExpr::Either(a, b) => {
                let (a, b) = (self.eval(a), self.eval(b));
                self.either(a, b)
            }
            JavaExpr::Sum(a, b) => {
                let (a, b) = (self.eval(a), self.eval(b));
                overload::sum(&a, &b)
            }
            JavaExpr::Each(on) => {
                let t = self.eval(on);
                self.element(&t)
            }
            JavaExpr::List { args, count } => {
                let of = self.common(args, count, 1);
                groovy::list(of)
            }
            JavaExpr::Map { args, count } => {
                let k = self.common(args, count, 2);
                let v = match count {
                    0 => Ty::Unknown,
                    _ => self.common(args + 1, count - 1, 2),
                };
                groovy::map(k, v)
            }
            JavaExpr::Lambda(_) | JavaExpr::MethodRef(..) | JavaExpr::Unknown => {
                Ty::Unknown
            }
        }
    }

    /// The common type of two values, where it is one of theirs.
    fn either(&self, a: Ty<'a>, b: Ty<'a>) -> Ty<'a> {
        match (a, b) {
            (Ty::Null, t) | (t, Ty::Null) => t,
            (a, b) if a == b => a,
            (Ty::Class(a, _), Ty::Class(b, args)) if self.w.is_a(a, b) => {
                Ty::Class(b, args)
            }
            (Ty::Class(a, args), Ty::Class(b, _)) if self.w.is_a(b, a) => {
                Ty::Class(a, args)
            }
            _ => Ty::Unknown,
        }
    }

    /// `this`, or `T.this`.
    fn this(&self, name: u32, here: Option<usize>) -> Ty<'a> {
        let name = self.java.name(name);
        let mut around = here;
        while let Some(c) = around {
            if name.is_empty() || self.w.classes[c].name == name {
                return Ty::Class(c, self.w.own_args(c));
            }
            around = self.w.classes[c].outer;
        }
        Ty::Unknown
    }

    /// What a bare name is: a local, a field, else a type.
    fn name(&mut self, n: u32, byte: u32, here: Option<usize>) -> Ty<'a> {
        let name = self.java.name(n);
        let local = self.locals.get(&n).and_then(|l| l.at(byte));
        let mut around = here;
        while let Some(c) = around {
            let k = &self.w.classes[c];
            let f = &self.w.files[self.file];
            let start = f.java.classes[c - f.first_class].start_byte;
            if let Some(l) = local
                && self.java.locals[l as usize].start_byte >= start
            {
                return self.local(l);
            }
            if let Some(t) = self.w.field(c, &self.w.own_args(c), name) {
                return t;
            }
            if self.java.groovy
                && let Some(t) = self.getter(c, &self.w.own_args(c), name)
            {
                return t;
            }
            if k.open {
                return Ty::Unknown;
            }
            around = k.outer;
        }
        if let Some(l) = local {
            return self.local(l);
        }
        for (of, _) in self.w.brings(self.file, name) {
            if let Named::Class(c) = self.w.at_path(self.file, of)
                && let Some(t) = self.w.field(c, &None, name)
            {
                return t;
            }
        }
        let is_type = name.starts_with(char::is_uppercase);
        match self.w.head(self.file, here, name) {
            Some(Named::Class(c)) => Ty::Meta(Arc::new(Ty::Class(c, None))),
            Some(Named::Outside(p)) if is_type => {
                Ty::Meta(Arc::new(Ty::Outside(p, None)))
            }
            None if !is_type => Ty::Package(name.to_string()),
            _ => Ty::Unknown,
        }
    }

    fn local(&mut self, l: u32) -> Ty<'a> {
        match &self.bound[l as usize] {
            Slot::Done(t) => return t.clone(),
            Slot::Busy => return Ty::Unknown,
            Slot::Open => {}
        }
        if self.depth >= MAX_DEPTH {
            return Ty::Unknown;
        }
        self.bound[l as usize] = Slot::Busy;
        let local = self.java.locals[l as usize];
        let t = match local.of {
            JavaBinding::Type(t) => {
                let here = self.w.class_at(self.file, local.start_byte);
                self.w.written(self.file, here, local.start_byte, t)
            }
            JavaBinding::Value(e) => match self.eval(e) {
                Ty::Null if self.java.groovy => Ty::Null,
                Ty::Null | Ty::Meta(_) | Ty::Super(_) | Ty::Package(_) => Ty::Unknown,
                t => t,
            },
            JavaBinding::Element(e) => {
                let of = self.eval(e);
                self.element(&of)
            }
            JavaBinding::Param(lambda, at) => self.lambda_param(lambda, at),
            JavaBinding::AnyOf(from, count) => self.any_of(l, from, count),
            JavaBinding::Unknown => Ty::Unknown,
        };
        self.bound[l as usize] = Slot::Done(t.clone());
        self.assumed.read(l, true);
        t
    }

    /// What `for (var x : of)` gives `x`.
    fn element(&self, of: &Ty<'a>) -> Ty<'a> {
        match of {
            Ty::Array(t) => (**t).clone(),
            Ty::Outside(p, args) if library::is_iterable(p) => argument(args, 0),
            Ty::Outside(p, args) if self.java.groovy && library::is_map(p) => {
                groovy::entry(args)
            }
            Ty::Class(..) => self
                .outside_bases(of)
                .iter()
                .find_map(|b| match b {
                    Ty::Outside(p, args) if library::is_iterable(p) => {
                        Some(argument(args, 0))
                    }
                    _ => None,
                })
                .unwrap_or(Ty::Unknown),
            Ty::Var(f, i) => match self.w.bound(*f, *i) {
                Ty::Var(..) => Ty::Unknown,
                t => self.element(&t),
            },
            _ => Ty::Unknown,
        }
    }

    /// The outside types a value of a class of the tree is as well.
    fn outside_bases(&self, of: &Ty<'a>) -> Vec<Ty<'a>> {
        let Ty::Class(c, args) = of else {
            return Vec::new();
        };
        let beyond = self.w.classes[*c].beyond.iter();
        beyond.map(|b| self.w.with(b, *c, args, &[])).collect()
    }

    /// The type of `on.name`.
    fn member(&mut self, on: &Ty<'a>, name: &'a str) -> Ty<'a> {
        if self.java.groovy
            && let Some(t) = self.property(on, name)
        {
            return t;
        }
        match on {
            Ty::Class(c, args) => match self.w.field(*c, args, name) {
                Some(t) => t,
                None if self.w.classes[*c].open => Ty::Unknown,
                None => self.member_beyond(on),
            },
            Ty::Super(c) => {
                let t = self.w.base(*c);
                self.member(&t, name)
            }
            Ty::Outside(p, args) => match args {
                Some(a) if !a.iter().all(plain) => Ty::Unknown,
                _ => Ty::Outside(Cow::Owned(package_of(p).to_string()), None),
            },
            Ty::Array(_) => outside("int"),
            Ty::Var(f, i) => match self.w.bound(*f, *i) {
                Ty::Var(..) => Ty::Unknown,
                t => self.member(&t, name),
            },
            Ty::Meta(t) => match &**t {
                Ty::Class(c, _) => {
                    if let Some(t) = self.w.field(*c, &None, name) {
                        return t;
                    }
                    match self.w.inner(*c, name) {
                        Some(i) => Ty::Meta(Arc::new(Ty::Class(i, None))),
                        None if self.w.classes[*c].open => Ty::Unknown,
                        None => self.member_beyond(&Ty::Class(*c, None)),
                    }
                }
                Ty::Outside(p, _) if library::constant(p, name).is_some() => {
                    library::constant(p, name).unwrap_or(Ty::Unknown)
                }
                // `Map.Entry`, `TimeUnit.SECONDS`.
                Ty::Outside(p, _) if is_type_name(name) => {
                    let path = Cow::Owned(format!("{p}.{name}"));
                    Ty::Meta(Arc::new(Ty::Outside(path, None)))
                }
                Ty::Outside(p, _) => {
                    Ty::Outside(Cow::Owned(package_of(p).to_string()), None)
                }
                _ => Ty::Unknown,
            },
            Ty::Package(p) => {
                match self.w.top_level(self.file, p, name) {
                    Some(Named::Class(c)) => {
                        return Ty::Meta(Arc::new(Ty::Class(c, None)));
                    }
                    Some(_) => return Ty::Unknown,
                    None => {}
                }
                let path = format!("{p}.{name}");
                if !name.starts_with(char::is_uppercase) {
                    return Ty::Package(path);
                }
                let known = p.split('.').next().is_some_and(is_domain);
                if !known || self.w.is_own(&path) || self.w.is_lost(self.file, name) {
                    return Ty::Unknown;
                }
                Ty::Meta(Arc::new(Ty::Outside(Cow::Owned(path), None)))
            }
            Ty::Null | Ty::Unknown => Ty::Unknown,
        }
    }

    /// A member that no class of the tree declares for a value of `on`.
    fn member_beyond(&self, on: &Ty<'a>) -> Ty<'a> {
        let bases = self.outside_bases(on);
        match bases.first() {
            Some(Ty::Outside(p, _)) if bases.iter().all(plain) => {
                Ty::Outside(Cow::Owned(package_of(p).to_string()), None)
            }
            _ => Ty::Unknown,
        }
    }

    /// `new T(args)`: where `T` is generic and says no arguments, what the
    /// constructor's parameters tell.
    fn construct(&mut self, of: Ty<'a>, args: &'a [u32]) -> Ty<'a> {
        match &of {
            Ty::Class(c, None) if self.w.classes[*c].params.1 > 0 => {
                let k = &self.w.classes[*c];
                let fits: Vec<Fun> = [false, true]
                    .iter()
                    .map(|v| {
                        let all = k.constructors.iter().copied();
                        all.filter(|f| self.w.takes(*f, args.len(), *v)).collect()
                    })
                    .find(|f: &Vec<Fun>| !f.is_empty())
                    .unwrap_or_default();
                let [one] = fits.as_slice() else { return of };
                let bound = self.infer(*one, *c, &self.w.own_args(*c), args, NONE);
                let (from, count) = k.params;
                let of = (from..from + count).map(|p| {
                    let b = bound.iter().find(|(i, _)| *i == p);
                    b.map_or(Ty::Unknown, |(_, t)| t.clone())
                });
                Ty::Class(*c, args_of(of.collect()))
            }
            Ty::Outside(p, None) if args.len() == 1 && library::is_iterable(p) => {
                let from = self.eval(args[0]);
                match self.element(&from) {
                    Ty::Unknown => of,
                    t => Ty::Outside(p.clone(), args_of(vec![t])),
                }
            }
            _ => of,
        }
    }

    /// `name(args)`: a method of the class, of one around it, or one an
    /// `import static` brings.
    fn invoke_bare(
        &mut self,
        name: &'a str,
        args: &'a [u32],
        byte: u32,
        here: Option<usize>,
    ) -> Ty<'a> {
        if self.java.groovy {
            match self.delegate(byte, name, args) {
                Ok(Some(found)) => return self.result(&found, args),
                Err(()) => return Ty::Unknown,
                Ok(None) => {}
            }
        }
        let mut around = here;
        while let Some(c) = around {
            let own = self.w.own_args(c);
            let found = self.w.methods(c, &own, name, args.len());
            if !found.is_empty() {
                let found = self.choose(found, args);
                return self.result(&found, args);
            }
            let k = &self.w.classes[c];
            if k.open {
                return Ty::Unknown;
            }
            if k.methods.contains_key(name) {
                return Ty::Unknown;
            }
            around = k.outer;
        }
        for (of, star) in self.w.brings(self.file, name) {
            match self.w.at_path(self.file, of) {
                Named::Class(c) => {
                    let found = self.w.methods(c, &None, name, args.len());
                    if !found.is_empty() {
                        let found = self.choose(found, args);
                        return self.result(&found, args);
                    }
                }
                Named::Outside(p)
                    if !star || cgg_core::stdlib::java_gives_first(&p, name) =>
                {
                    return library::static_result(self, &p, name, args);
                }
                _ => {}
            }
        }
        Ty::Unknown
    }

    /// What `on.name(args)` calls, and the type of its result.
    fn invoke(
        &mut self,
        on: &Ty<'a>,
        name: &'a str,
        args: &'a [u32],
    ) -> (Option<Called>, Ty<'a>) {
        let unknown = (None, Ty::Unknown);
        if self.java.groovy
            && let Some(found) = self.invoke_groovy(on, name, args)
        {
            return found;
        }
        match on {
            Ty::Class(c, of) => self.invoke_class(on, *c, of, name, args),
            Ty::Super(c) => {
                let t = self.w.base(*c);
                self.invoke(&t, name, args)
            }
            Ty::Var(f, i) => match self.w.bound(*f, *i) {
                Ty::Var(..) => unknown,
                t => self.invoke(&t, name, args),
            },
            Ty::Outside(p, _) => {
                let ty = library::result(self, on, name, args);
                (Some(Called::Outside(p.to_string())), ty)
            }
            Ty::Array(_) => {
                let ty = match name {
                    "clone" => on.clone(),
                    _ => object_method(name).unwrap_or(Ty::Unknown),
                };
                (Some(Called::Outside("java.lang.Object".into())), ty)
            }
            Ty::Meta(t) => match &**t {
                Ty::Class(c, _) => {
                    self.invoke_class(&Ty::Class(*c, None), *c, &None, name, args)
                }
                Ty::Outside(p, _) => {
                    let ty = library::static_result(self, p, name, args);
                    (Some(Called::Outside(p.to_string())), ty)
                }
                _ => unknown,
            },
            Ty::Package(_) | Ty::Null | Ty::Unknown => unknown,
        }
    }

    fn invoke_class(
        &mut self,
        on: &Ty<'a>,
        c: usize,
        of: &Args<'a>,
        name: &'a str,
        args: &'a [u32],
    ) -> (Option<Called>, Ty<'a>) {
        let found = self.w.methods(c, of, name, args.len());
        let class = &self.w.classes[c];
        if !found.is_empty() {
            let found = self.choose(found, args);
            if found.is_empty() {
                return (None, Ty::Unknown);
            }
            let doubt = found.iter().any(|(f, _)| {
                let k = self.w.owner_of(*f);
                self.w.classes[k].copied && self.w.root(f.0) != self.w.root(self.file)
            });
            let ty = self.result(&found, args);
            let defs = found.into_iter().map(|(f, _)| f).collect();
            return (Some(Called::To(defs, doubt)), ty);
        }
        let nothing = (None, Ty::Unknown);
        if self.java.groovy {
            // A subclass may declare it, or the program add it.
            return (None, self.given_to_all(on, name, args));
        }
        // Declared with other parameters: one of them is misread.
        if class.open
            || class
                .order
                .iter()
                .any(|(k, _)| self.w.classes[*k].methods.contains_key(name))
        {
            return nothing;
        }
        let enumeration = class
            .order
            .iter()
            .any(|(k, _)| self.w.classes[*k].kind == JavaClassKind::Enum);
        if enumeration {
            let ty = match name {
                "values" => Ty::Array(Arc::new(Ty::Class(c, None))),
                "valueOf" => Ty::Class(c, None),
                "name" => outside("java.lang.String"),
                "ordinal" | "compareTo" => outside("int"),
                "getDeclaringClass" | "describeConstable" => outside("java.lang.Class"),
                _ => object_method(name).unwrap_or(Ty::Unknown),
            };
            if ty != Ty::Unknown {
                return (Some(Called::Outside("java.lang.Enum".into())), ty);
            }
        }
        let bases = self.outside_bases(on);
        if let Some(ty) = object_method(name) {
            return (Some(Called::Outside("java.lang.Object".into())), ty);
        }
        let Some(Ty::Outside(first, _)) = bases.first() else {
            return nothing;
        };
        let to = Some(Called::Outside(first.to_string()));
        let mut all = Ty::Unknown;
        for b in &bases {
            let t = library::result(self, b, name, args);
            // What a collection gives is known; what else one gives only
            // where all agree that it is no class of the tree.
            if library::settles(b, name) {
                return (to, t);
            }
            if !plain(&t) {
                return (to, Ty::Unknown);
            }
            all = t;
        }
        (to, all)
    }

    /// The type the methods found give, where they agree.
    fn result(&mut self, found: &[(Fun, Args<'a>)], args: &'a [u32]) -> Ty<'a> {
        let mut out: Option<Ty> = None;
        for (f, of) in found.iter().take(16) {
            let owner = self.w.owner_of(*f);
            let m = self.w.function(*f);
            let ty = self.w.written(f.0, Some(owner), m.start_byte, m.returns);
            let bound = match self.w.generic(*f) {
                true => self.infer(*f, owner, of, args, NONE),
                false => Vec::new(),
            };
            let ty = self.w.with(&ty, owner, of, &bound);
            match &out {
                None => out = Some(ty),
                Some(t) if *t == ty => {}
                Some(_) => return Ty::Unknown,
            }
        }
        out.unwrap_or(Ty::Unknown)
    }

    /// What the arguments tell of the type parameters of the method `f`, by
    /// their index in its file. The argument `but` is not read.
    fn infer(
        &mut self,
        f: Fun,
        owner: usize,
        of: &Args<'a>,
        args: &'a [u32],
        but: u32,
    ) -> Vec<(u32, Ty<'a>)> {
        let mut bound = Vec::new();
        let mut later = Vec::new();
        for (i, a) in args.iter().enumerate() {
            if *a == but {
                continue;
            }
            let Some(param) = self.w.param(f, owner, i, args.len()) else {
                continue;
            };
            if !has_var(&param) {
                continue;
            }
            match self.java.exprs[*a as usize].1 {
                JavaExpr::Lambda(_) | JavaExpr::MethodRef(..) => later.push((*a, param)),
                _ => {
                    let t = self.eval(*a);
                    let one = match &param {
                        // One element given for `T... all`.
                        Ty::Array(of)
                            if self.w.function(f).varargs
                                && i + 1 == args.len()
                                && !matches!(t, Ty::Array(_) | Ty::Unknown) =>
                        {
                            of
                        }
                        _ => &param,
                    };
                    self.unify(f.0, one, &t, &mut bound, 0);
                }
            }
        }
        // `R` of `<R> R map(Function<T, R> f)` is what the lambda returns.
        if but == NONE {
            for (a, param) in later {
                if let Some((params, Ty::Var(file, v))) = self.functional(&param)
                    && file == f.0
                    && !bound.iter().any(|(i, _)| *i == v)
                {
                    let first = params.first().map(|t| self.w.with(t, owner, of, &bound));
                    let t = self.given(a, first.as_ref());
                    if t != Ty::Unknown {
                        bound.push((v, t));
                    }
                }
            }
        }
        bound
    }

    /// Binds the type variables of `param` to what `arg` has in their place.
    fn unify(
        &self,
        file: usize,
        param: &Ty<'a>,
        arg: &Ty<'a>,
        bound: &mut Vec<(u32, Ty<'a>)>,
        depth: u32,
    ) {
        if depth > 8 || matches!(arg, Ty::Null | Ty::Meta(_) | Ty::Package(_)) {
            return;
        }
        let mut zip = |a: &Args<'a>, b: &Args<'a>| {
            if let (Some(a), Some(b)) = (a, b) {
                for (a, b) in a.iter().zip(b.iter()) {
                    self.unify(file, a, b, bound, depth + 1);
                }
            }
        };
        match (param, arg) {
            (Ty::Var(f, i), _) if *f == file => {
                match bound.iter_mut().find(|(p, _)| p == i) {
                    Some((_, t)) if t != arg => {
                        *t = self.either(t.clone(), arg.clone());
                    }
                    Some(_) => {}
                    None => bound.push((*i, arg.clone())),
                }
            }
            (Ty::Array(a), Ty::Array(b)) => {
                self.unify(file, a, b, bound, depth + 1);
            }
            (Ty::Outside(p, a), Ty::Outside(q, b))
                if p == q || library::is_iterable(p) && library::is_iterable(q) =>
            {
                zip(a, b);
            }
            (Ty::Outside(p, a), Ty::Class(..)) => {
                for b in self.outside_bases(arg) {
                    if let Ty::Outside(q, b) = &b
                        && (p == q || library::is_iterable(p) && library::is_iterable(q))
                    {
                        zip(a, b);
                    }
                }
            }
            (Ty::Class(c, a), Ty::Class(d, b)) => {
                let up = self.w.classes[*d].order.iter().find(|(k, _)| k == c);
                if let Some((_, of)) = up {
                    zip(a, &self.w.above(*d, b, of));
                }
            }
            _ => {}
        }
    }

    /// The parameters and the result of a functional interface.
    fn functional(&self, t: &Ty<'a>) -> Option<(Vec<Ty<'a>>, Ty<'a>)> {
        match t {
            Ty::Outside(p, args) => library::functional(p, args),
            Ty::Class(c, args) => {
                let k = &self.w.classes[*c];
                if k.kind != JavaClassKind::Interface || k.open || !k.beyond.is_empty() {
                    return None;
                }
                let mut one: Option<(Fun, usize, &Args)> = None;
                for (k, of) in &k.order {
                    for f in self.w.classes[*k].methods.values().flatten() {
                        let m = self.w.function(*f);
                        let name = self.w.files[f.0].java.name(m.name);
                        if !m.declared_only || object_method(name).is_some() {
                            continue;
                        }
                        match &one {
                            Some((g, ..)) if self.w.alike(*g, *f) => {}
                            Some(_) => return None,
                            None => one = Some((*f, *k, of)),
                        }
                    }
                }
                let (f, k, of) = one?;
                if self.w.generic(f) {
                    return None;
                }
                let of = self.w.above(*c, args, of);
                let m = self.w.function(f);
                let read = |t: u32| {
                    let t = self.w.written(f.0, Some(k), m.start_byte, t);
                    self.w.with(&t, k, &of, &[])
                };
                Some((m.params.iter().map(|t| read(*t)).collect(), read(m.returns)))
            }
            _ => None,
        }
    }

    /// The type of the parameter at `at` of a lambda that writes none.
    fn lambda_param(&mut self, lambda: u32, at: u16) -> Ty<'a> {
        let at = usize::from(at);
        match self.java.lambdas[lambda as usize].target {
            JavaTarget::Unknown => Ty::Unknown,
            JavaTarget::Type(t) => {
                let byte = self.java.lambdas[lambda as usize].start_byte;
                let here = self.w.class_at(self.file, byte);
                let t = self.w.written(self.file, here, byte, t);
                self.functional_param(&t, at)
            }
            JavaTarget::Argument(call, place) => {
                self.argument_param(call, usize::from(place), at)
            }
        }
    }

    fn functional_param(&self, t: &Ty<'a>, at: usize) -> Ty<'a> {
        self.functional(t)
            .and_then(|(p, _)| p.into_iter().nth(at))
            .unwrap_or(Ty::Unknown)
    }

    /// The type of the parameter at `at` of a lambda given to `call` as the
    /// argument at `place`.
    fn argument_param(&mut self, call: u32, place: usize, at: usize) -> Ty<'a> {
        let (byte, e) = self.java.exprs[call as usize];
        let here = self.w.class_at(self.file, byte);
        match e {
            JavaExpr::Call {
                on,
                name,
                args,
                count,
            } => {
                let args = self.java.args_of(args, count);
                let name = self.java.name(name);
                if on == NONE {
                    let mut around = here;
                    while let Some(c) = around {
                        let own = self.w.own_args(c);
                        let found = self.w.methods(c, &own, name, args.len());
                        if !found.is_empty() {
                            return self.param_of(&found, args, place, at);
                        }
                        if self.w.classes[c].open {
                            return Ty::Unknown;
                        }
                        around = self.w.classes[c].outer;
                    }
                    let of = self.w.brings(self.file, name).find(|(_, star)| !star);
                    return match of.map(|(of, _)| self.w.at_path(self.file, of)) {
                        Some(Named::Class(c)) => {
                            let found = self.w.methods(c, &None, name, args.len());
                            self.param_of(&found, args, place, at)
                        }
                        Some(Named::Outside(p)) => {
                            library::static_lambda(self, call, &p, name, place)
                        }
                        _ => Ty::Unknown,
                    };
                }
                match self.eval(on) {
                    Ty::Meta(t) => match &*t {
                        Ty::Class(c, _) => {
                            let found = self.w.methods(*c, &None, name, args.len());
                            self.param_of(&found, args, place, at)
                        }
                        Ty::Outside(p, _) => {
                            library::static_lambda(self, call, p, name, place)
                        }
                        _ => Ty::Unknown,
                    },
                    t => self.param_on(&t, name, args, place, at),
                }
            }
            JavaExpr::New { ty, args, count } => {
                let args = self.java.args_of(args, count);
                let Ty::Class(c, of) = self.w.written(self.file, here, byte, ty) else {
                    return Ty::Unknown;
                };
                let all = self.w.classes[c].constructors.iter();
                let found: Vec<(Fun, Args)> = all
                    .filter(|f| self.w.takes(**f, args.len(), false))
                    .map(|f| (*f, of.clone()))
                    .collect();
                self.param_of(&found, args, place, at)
            }
            _ => Ty::Unknown,
        }
    }

    /// The same for a method of the value `on`.
    fn param_on(
        &mut self,
        on: &Ty<'a>,
        name: &'a str,
        args: &'a [u32],
        place: usize,
        at: usize,
    ) -> Ty<'a> {
        if self.java.groovy
            && let Some(t) = self.closure_param(on, name, args, at)
        {
            return t;
        }
        match on {
            Ty::Outside(p, of) => library::lambda(p, of, name, args.len(), place, at),
            Ty::Class(c, of) => {
                let found = self.w.methods(*c, of, name, args.len());
                if !found.is_empty() {
                    return self.param_of(&found, args, place, at);
                }
                if self.w.classes[*c].open {
                    return Ty::Unknown;
                }
                let bases = self.outside_bases(on);
                let given = bases
                    .iter()
                    .map(|b| self.lambda_of(b, name, args, place, at));
                given
                    .into_iter()
                    .find(|t| *t != Ty::Unknown)
                    .unwrap_or(Ty::Unknown)
            }
            Ty::Var(f, i) => match self.w.bound(*f, *i) {
                Ty::Var(..) => Ty::Unknown,
                t => self.param_on(&t, name, args, place, at),
            },
            _ => Ty::Unknown,
        }
    }

    fn lambda_of(
        &self,
        on: &Ty<'a>,
        name: &str,
        args: &[u32],
        place: usize,
        at: usize,
    ) -> Ty<'a> {
        match on {
            Ty::Outside(p, of) => library::lambda(p, of, name, args.len(), place, at),
            _ => Ty::Unknown,
        }
    }

    /// The same where the methods the call can name are `found`.
    fn param_of(
        &mut self,
        found: &[(Fun, Args<'a>)],
        args: &'a [u32],
        place: usize,
        at: usize,
    ) -> Ty<'a> {
        let found = self.choose(found.to_vec(), args);
        let mut out: Option<Ty> = None;
        for (f, of) in found.iter().take(16) {
            let owner = self.w.owner_of(*f);
            let Some(param) = self.w.param(*f, owner, place, args.len()) else {
                return Ty::Unknown;
            };
            let bound = match self.w.generic(*f) {
                true => self.infer(*f, owner, of, args, args[place]),
                false => Vec::new(),
            };
            let param = self.w.with(&param, owner, of, &bound);
            let ty = self.functional_param(&param, at);
            match &out {
                None => out = Some(ty),
                Some(t) if *t == ty => {}
                Some(_) => return Ty::Unknown,
            }
        }
        out.unwrap_or(Ty::Unknown)
    }

    /// What a function given as an argument returns: a lambda's body, or the
    /// method a reference names, whose first argument is a `first`.
    fn given(&mut self, e: u32, first: Option<&Ty<'a>>) -> Ty<'a> {
        match self.java.exprs[e as usize].1 {
            JavaExpr::Lambda(l) => {
                let mut out: Option<Ty> = None;
                for r in &self.java.lambdas[l as usize].returns {
                    let t = self.eval(*r);
                    out = Some(match out {
                        None => t,
                        Some(o) => self.either(o, t),
                    });
                }
                match out {
                    None | Some(Ty::Null | Ty::Meta(_) | Ty::Package(_)) => Ty::Unknown,
                    Some(t) => t,
                }
            }
            JavaExpr::MethodRef(on, name) => {
                let name = self.java.name(name);
                match self.eval(on) {
                    Ty::Meta(t) if name.is_empty() => (*t).clone(),
                    // `F::name` is `x -> x.name()` or `x -> F.name(x)`.
                    Ty::Meta(t) => match (&*t, first) {
                        (Ty::Class(c, of), first) => {
                            let of = match first {
                                Some(Ty::Class(d, of)) if d == c => of,
                                _ => of,
                            };
                            let mut out: Option<Ty> = None;
                            for count in [0, 1] {
                                let found = self.w.methods(*c, of, name, count);
                                if found.is_empty() {
                                    continue;
                                }
                                let is_static = |f: &Fun| self.w.function(*f).is_static;
                                if found.iter().any(|(f, _)| is_static(f) != (count == 1))
                                {
                                    return Ty::Unknown;
                                }
                                let t = self.result(&found, &[]);
                                if out.as_ref().is_some_and(|o| *o != t) {
                                    return Ty::Unknown;
                                }
                                out = Some(t);
                            }
                            out.unwrap_or(Ty::Unknown)
                        }
                        (Ty::Outside(p, _), Some(on @ Ty::Outside(q, _))) if p == q => {
                            library::result(self, on, name, &[])
                        }
                        _ => Ty::Unknown,
                    },
                    Ty::Class(c, of) => {
                        let found = self.w.methods(c, &of, name, 1);
                        self.result(&found, &[])
                    }
                    on @ Ty::Outside(..) => library::result(self, &on, name, &[]),
                    _ => Ty::Unknown,
                }
            }
            _ => Ty::Unknown,
        }
    }
}

impl<'a> World<'a> {
    /// Whether `a` is `b` or inherits from it.
    fn is_a(&self, a: usize, b: usize) -> bool {
        self.classes[a].order.iter().any(|(k, _)| *k == b)
    }

    /// What `super` is in `c`: its superclass, or `Object`.
    fn base(&self, c: usize) -> Ty<'a> {
        let k = &self.classes[c];
        match k.bases.first() {
            Some(b) if k.extends || k.name.is_empty() => b.clone(),
            _ => outside("java.lang.Object"),
        }
    }

    /// Whether a method has type parameters of its own.
    fn generic(&self, f: Fun) -> bool {
        let start = self.function(f).start_byte;
        let params = &self.files[f.0].java.params;
        let at = params.partition_point(|p| p.start_byte < start);
        params.get(at).is_some_and(|p| p.start_byte == start)
    }

    /// The type of the parameter that takes the argument at `at` of
    /// `count`.
    fn param(&self, f: Fun, owner: usize, at: usize, count: usize) -> Option<Ty<'a>> {
        let m = self.function(f);
        let spread = m.varargs && at + 1 >= m.params.len();
        let t = *m.params.get(if spread { m.params.len() - 1 } else { at })?;
        let t = self.written(f.0, Some(owner), m.start_byte, t);
        Some(match t {
            Ty::Array(of) if spread && count != m.params.len() => (*of).clone(),
            t => t,
        })
    }
}

/// `java.util` of `java.util.Map.Entry`.
fn package_of(path: &str) -> &str {
    let mut end = 0;
    for part in path.split('.') {
        if part.starts_with(char::is_uppercase) {
            return path[..end].trim_end_matches('.');
        }
        end += part.len() + 1;
    }
    path
}

/// `Entry`, not `SECONDS`.
fn is_type_name(name: &str) -> bool {
    name.starts_with(char::is_uppercase) && name.chars().any(char::is_lowercase)
}

/// The names full paths start with.
fn is_domain(name: &str) -> bool {
    matches!(
        name,
        "java" | "javax" | "jakarta" | "org" | "com" | "net" | "io" | "sun" | "jdk"
    )
}

fn has_var(t: &Ty) -> bool {
    match t {
        Ty::Var(..) => true,
        Ty::Class(_, a) | Ty::Outside(_, a) => {
            a.iter().flat_map(|a| a.iter()).any(has_var)
        }
        Ty::Array(of) => has_var(of),
        _ => false,
    }
}
