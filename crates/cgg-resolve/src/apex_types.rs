//! Apex calls by declared type.
//!
//! Every value of an Apex program has a written type and every class of an
//! org is visible to all its code, so what a call reaches can be read from
//! the declarations: a field's, a loop variable's, a collection's element,
//! a call's result. [`settle`] reads the files of the tree together and
//! puts the answer on the reference: the functions the call can run
//! ([`FileFacts::ns_calls`]), or the platform type it is made on
//! ([`FileFacts::dep_receivers`]), whose methods no class of the tree
//! declares.
//!
//! A call on a class or an interface names the method that type declares or
//! inherits, never an override. Overloads are told apart by argument count,
//! then by type where every type that matters is certain. Names are
//! compared ignoring case. A value whose type cannot be settled leaves its
//! call as it was.

use cgg_core::FileFacts;
use cgg_core::apex::{
    ApexClassKind, ApexExpr, ApexFacts, ApexFunction, ApexLocal, ApexType,
};
use cgg_core::facts::NsCall;
use cgg_core::ids::FileId;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet, VecDeque};

/// What is settled about one file's calls, by reference index.
type Answers = Vec<(usize, Answer)>;

/// Settles the calls of every Apex file. A no-op without one.
pub fn settle(facts: &mut [FileFacts], fanout_cap: usize) {
    if !facts.iter().any(|f| f.apex.is_some()) {
        return;
    }
    let (answers, spelled): (Vec<(usize, Answers)>, _) = {
        let world = World::build(facts, fanout_cap);
        let answers = world
            .files
            .par_iter()
            .enumerate()
            .map(|(i, f)| (f.at, Eval::new(&world, i).run(&facts[f.at])))
            .collect();
        (answers, world.spelled())
    };
    // What reads the class records later compares names as they are written.
    for f in facts.iter_mut().filter(|f| f.apex.is_some()) {
        for b in f.classes.iter_mut().flat_map(|c| &mut c.base_types) {
            let at = b.rfind('.').map_or(0, |i| i + 1);
            if let Some(name) = spelled.get(&b[at..].to_ascii_lowercase()) {
                b.replace_range(at.., name);
            }
        }
    }
    for (at, found) in answers {
        let f = &mut facts[at];
        for (ri, a) in found {
            match a {
                Answer::To(call) => {
                    f.ns_calls.insert(ri, call);
                }
                Answer::Platform(ty) => {
                    f.dep_receivers.insert(ri, ty);
                }
            }
        }
    }
}

/// A settled call is no guess, whatever the type propagation that has run
/// since [`settle`] made of its receiver.
pub fn confirm(facts: &mut [FileFacts]) {
    for f in facts.iter_mut().filter(|f| f.apex.is_some()) {
        for ri in f.ns_calls.keys() {
            f.references[*ri].weak_receiver_type = false;
        }
    }
}

enum Answer {
    To(NsCall),
    /// A method of this platform type.
    Platform(String),
}

/// A value's type.
#[derive(Clone, Debug, PartialEq)]
enum Ty {
    /// A class of the tree, by its index in [`World::classes`].
    Class(usize),
    /// A type the tree does not declare: a primitive, a collection, an
    /// object of the org or a class of the platform, by its name in lower
    /// case; empty where only that much is known.
    Platform(String, Vec<Ty>),
    /// The type itself, as an expression.
    Meta(Box<Ty>),
    /// `super` in a class.
    Super(usize),
    /// What `[SELECT …]` gives: a list, a record or a count.
    Query(Box<Ty>),
    Null,
    Unknown,
}

fn platform(name: &str) -> Ty {
    Ty::Platform(name.to_string(), Vec::new())
}

/// A function: a file of [`World::files`] and an index in its facts.
type Fun = (usize, u32);

struct File<'a> {
    /// The index in the run's facts.
    at: usize,
    id: FileId,
    apex: &'a ApexFacts,
    first_class: usize,
    dir: Vec<&'a str>,
}

struct Class<'a> {
    file: usize,
    /// As written.
    path: &'a str,
    kind: ApexClassKind,
    methods: HashMap<String, Vec<Fun>>,
    constructors: Vec<Fun>,
    /// Name → its type as written.
    fields: HashMap<&'a str, &'a ApexType>,
    /// The class around it.
    outer: Option<usize>,
    /// Its superclass and interfaces.
    bases: Vec<Ty>,
    superclass: Option<Ty>,
    /// The class and all it inherits from, nearest first.
    order: Vec<usize>,
    /// A type of the platform is among its bases.
    platform_base: bool,
    /// Something is not known of its members.
    open: bool,
}

struct World<'a> {
    files: Vec<File<'a>>,
    classes: Vec<Class<'a>>,
    /// Path in lower case → the classes declared under it.
    by_path: HashMap<String, Vec<usize>>,
    /// The names of files that declare no class of their name: the parser
    /// may have lost it.
    lost: HashSet<String>,
    /// By a platform interface and a method in lower case: the methods of
    /// the classes of the tree that implement it.
    implemented: HashMap<(String, String), Vec<Fun>>,
    /// The same by an interface of the tree that extends one of the
    /// platform, whose methods it has without declaring them.
    implemented_here: HashMap<(usize, String), Vec<Fun>>,
    /// How many methods a guess may name.
    cap: usize,
}

impl<'a> World<'a> {
    fn build(facts: &'a [FileFacts], cap: usize) -> Self {
        let mut w = World {
            files: Vec::new(),
            classes: Vec::new(),
            by_path: HashMap::new(),
            lost: HashSet::new(),
            implemented: HashMap::new(),
            implemented_here: HashMap::new(),
            cap,
        };
        for (at, f) in facts.iter().enumerate() {
            let Some(apex) = f.apex.as_deref() else {
                continue;
            };
            let first_class = w.classes.len();
            let file = w.files.len();
            for (i, c) in apex.classes.iter().enumerate() {
                let path = c.path.to_ascii_lowercase();
                let outer = path.rsplit_once('.').and_then(|(o, _)| {
                    apex.classes[..i]
                        .iter()
                        .rposition(|k| k.path.eq_ignore_ascii_case(o))
                });
                w.by_path.entry(path).or_default().push(w.classes.len());
                w.classes.push(Class {
                    file,
                    path: &c.path,
                    kind: c.kind,
                    methods: HashMap::new(),
                    constructors: Vec::new(),
                    fields: HashMap::new(),
                    outer: outer.map(|o| first_class + o),
                    bases: Vec::new(),
                    superclass: None,
                    order: Vec::new(),
                    platform_base: false,
                    open: apex.broken,
                });
            }
            for (i, m) in apex.functions.iter().enumerate() {
                let Some(owner) = m.owner else { continue };
                let c = &mut w.classes[first_class + owner as usize];
                if m.constructor {
                    c.constructors.push((file, i as u32));
                } else {
                    c.methods
                        .entry(m.name.to_ascii_lowercase())
                        .or_default()
                        .push((file, i as u32));
                }
            }
            for v in &apex.fields {
                w.classes[first_class + v.owner as usize]
                    .fields
                    .insert(&v.name, &v.ty);
            }
            let path = f.path.to_str().unwrap_or("");
            let mut dir: Vec<&str> =
                path.split(['/', '\\']).filter(|s| !s.is_empty()).collect();
            let name = dir.pop().unwrap_or("");
            if let Some(stem) = name
                .strip_suffix(".cls")
                .filter(|s| !apex.classes.iter().any(|c| c.path.eq_ignore_ascii_case(s)))
            {
                w.lost.insert(stem.to_ascii_lowercase());
            }
            w.files.push(File {
                at,
                id: f.file,
                apex,
                first_class,
                dir,
            });
        }
        w.inherit();
        w
    }

    /// Reads every class's bases, then what each inherits from.
    fn inherit(&mut self) {
        for i in 0..self.classes.len() {
            let f = &self.files[self.classes[i].file];
            let (class, apex) = (i - f.first_class, f.apex);
            let written = &apex.classes[class].bases;
            // A base is named from outside the class, and is never itself.
            let from = self.classes[i].outer;
            let bases: Vec<Ty> = written
                .iter()
                .map(|t| {
                    let ty = self.resolve(self.classes[i].file, from, t).0;
                    if ty == Ty::Class(i) { Ty::Unknown } else { ty }
                })
                .collect();
            self.classes[i].bases = bases;
        }
        for i in 0..self.classes.len() {
            let mut order = Vec::new();
            let mut at = VecDeque::from([i]);
            let (mut outside, mut open) = (false, false);
            while let Some(c) = at.pop_front() {
                if order.contains(&c) {
                    continue;
                }
                order.push(c);
                open |= self.files[self.classes[c].file].apex.broken;
                for b in &self.classes[c].bases {
                    match b {
                        Ty::Class(b) => at.push_back(*b),
                        Ty::Platform(..) => outside = true,
                        _ => open = true,
                    }
                }
            }
            let f = &self.files[self.classes[i].file];
            let extends = f.apex.classes[i - f.first_class].extends;
            let superclass = extends.then(|| self.classes[i].bases[0].clone());
            let c = &mut self.classes[i];
            (c.order, c.platform_base, c.open) = (order, outside, open);
            c.superclass = superclass;
        }
        for i in 0..self.classes.len() {
            let (of, here) = self.interfaces(i);
            for (m, found) in &self.classes[i].methods {
                for p in &of {
                    self.implemented
                        .entry((p.clone(), m.clone()))
                        .or_default()
                        .extend(found);
                }
                for k in &here {
                    self.implemented_here
                        .entry((*k, m.clone()))
                        .or_default()
                        .extend(found);
                }
            }
        }
    }

    /// The interfaces a class is declared to implement, with those they
    /// extend: the platform's, and the tree's that extend one of them.
    fn interfaces(&self, class: usize) -> (Vec<String>, Vec<usize>) {
        let (mut platform, mut here) = (Vec::new(), Vec::new());
        let mut at = vec![class];
        while let Some(i) = at.pop() {
            let c = &self.classes[i];
            for b in &c.bases[usize::from(c.superclass.is_some())..] {
                match b {
                    Ty::Platform(p, _) if !platform.contains(p) => {
                        platform.push(p.clone());
                    }
                    Ty::Class(k)
                        if *k != class
                            && self.classes[*k].kind == ApexClassKind::Interface
                            && self.classes[*k].platform_base
                            && !here.contains(k) =>
                    {
                        here.push(*k);
                        at.push(*k);
                    }
                    _ => {}
                }
            }
        }
        (platform, here)
    }

    /// The `methods` a call of so many arguments may run, while they are
    /// few enough to name.
    fn guessed(&self, methods: Option<&Vec<Fun>>, arguments: usize) -> Option<Vec<Fun>> {
        let mut defs = methods?.clone();
        defs.retain(|f| self.function(*f).params.len() == arguments);
        (1..=self.cap).contains(&defs.len()).then_some(defs)
    }

    /// By a class's own name in lower case, how it is declared; not where
    /// two declarations differ.
    fn spelled(&self) -> HashMap<String, String> {
        let mut out: HashMap<String, Option<&str>> = HashMap::new();
        for c in &self.classes {
            let name = c.path.rsplit('.').next().unwrap_or(c.path);
            out.entry(name.to_ascii_lowercase())
                .and_modify(|n| *n = n.filter(|n| *n == name))
                .or_insert(Some(name));
        }
        out.into_iter()
            .filter_map(|(k, n)| Some((k, n?.to_string())))
            .collect()
    }

    fn function(&self, f: Fun) -> &'a ApexFunction {
        &self.files[f.0].apex.functions[f.1 as usize]
    }

    fn owner_of(&self, f: Fun) -> Option<usize> {
        let owner = self.function(f).owner?;
        Some(self.files[f.0].first_class + owner as usize)
    }

    /// The class of the tree at `path`, seen from `file`, and whether
    /// another of the name could be meant. Of several copies, the one
    /// nearest the file.
    fn at_path(&self, file: usize, path: &str) -> Option<Result<(usize, bool), ()>> {
        let found = self.by_path.get(path)?;
        if let [one] = found.as_slice() {
            return Some(Ok((*one, false)));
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
        // Declared twice by one file, or as near in two.
        if nearest.next().is_some() {
            return Some(Err(()));
        }
        Some(Ok((one, self.classes[one].file != file)))
    }

    /// A type written in `file`, inside `class`, and whether that reading
    /// is a guess.
    fn resolve(&self, file: usize, class: Option<usize>, t: &ApexType) -> (Ty, bool) {
        if t.name.is_empty() {
            return (Ty::Unknown, false);
        }
        let path = t.name.to_ascii_lowercase();
        let (named, mut doubt) = self.type_at(file, class, &path);
        if let Some(ty) = named {
            return (ty, doubt);
        }
        let args = t
            .args
            .iter()
            .map(|a| {
                let (ty, d) = self.resolve(file, class, a);
                doubt |= d;
                ty
            })
            .collect();
        let name = path
            .strip_prefix("system.")
            .or_else(|| path.strip_prefix("schema."))
            .unwrap_or(&path);
        (Ty::Platform(name.to_string(), args), doubt)
    }

    /// Whether a type's path starts at a name no class of the tree has.
    fn through_namespace(&self, file: usize, class: Option<usize>, t: &ApexType) -> bool {
        t.name.split_once('.').is_some_and(|(head, _)| {
            self.type_named(file, class, &head.to_ascii_lowercase())
                .is_none()
        })
    }

    /// The class of the tree a path in lower case names; [`Ty::Unknown`]
    /// where one may be meant that cannot be told, `None` for a type of
    /// the platform.
    fn type_at(
        &self,
        file: usize,
        class: Option<usize>,
        path: &str,
    ) -> (Option<Ty>, bool) {
        let (head, rest) = match path.split_once('.') {
            Some((h, r)) => (h, Some(r)),
            None => (path, None),
        };
        match self.type_named(file, class, head) {
            Some(Ok((c, doubt))) => {
                let Some(rest) = rest else {
                    return (Some(Ty::Class(c)), doubt);
                };
                if let Some(i) = self.inner(c, rest) {
                    return (Some(Ty::Class(i)), doubt);
                }
                // A class of the tree named as a namespace is.
                if is_namespace(head) || !self.classes[c].open {
                    (None, false)
                } else {
                    (Some(Ty::Unknown), false)
                }
            }
            Some(Err(())) => (Some(Ty::Unknown), false),
            None => match rest {
                // The tree's own namespace: `ns.Util`, `ns.Util.Part`.
                Some(rest) if may_be_own_namespace(head) => {
                    match self.at_path(file, rest) {
                        Some(Ok((c, _))) => (Some(Ty::Class(c)), true),
                        Some(Err(())) => (Some(Ty::Unknown), false),
                        None => (None, false),
                    }
                }
                _ => (None, false),
            },
        }
    }

    /// The class one name means in `class`: one nested in a class around
    /// it, a top-level one, one a base declares.
    fn type_named(
        &self,
        file: usize,
        class: Option<usize>,
        name: &str,
    ) -> Option<Result<(usize, bool), ()>> {
        let mut around = class;
        while let Some(c) = around {
            if let Some(i) = self.inner_of(c, name) {
                return Some(Ok((i, false)));
            }
            around = self.classes[c].outer;
        }
        if let Some(found) = self.at_path(file, name) {
            return Some(found);
        }
        let mut around = class;
        while let Some(c) = around {
            for b in self.classes[c].order.iter().skip(1) {
                if let Some(i) = self.inner_of(*b, name) {
                    return Some(Ok((i, false)));
                }
            }
            around = self.classes[c].outer;
        }
        self.lost.contains(name).then_some(Err(()))
    }

    /// The class `name` declared directly in `c`.
    fn inner_of(&self, c: usize, name: &str) -> Option<usize> {
        let path = format!("{}.{name}", self.classes[c].path.to_ascii_lowercase());
        let found = self.by_path.get(&path)?;
        found
            .iter()
            .copied()
            .find(|i| self.classes[*i].file == self.classes[c].file)
    }

    /// The class `name` that `c` declares or inherits.
    fn inner(&self, c: usize, name: &str) -> Option<usize> {
        if self.classes[c].order.is_empty() {
            return self.inner_of(c, name);
        }
        self.classes[c]
            .order
            .iter()
            .find_map(|c| self.inner_of(*c, name))
    }

    /// Whether `a` is `b` or inherits from it.
    fn is_a(&self, a: usize, b: usize) -> bool {
        self.classes[a].order.contains(&b)
    }

    /// The field `name` that `c` declares or inherits.
    fn field(&self, c: usize, name: &str) -> Option<(Ty, bool)> {
        self.classes[c].order.iter().find_map(|o| {
            let ty = self.classes[*o].fields.get(name)?;
            Some(self.resolve(self.classes[*o].file, Some(*o), ty))
        })
    }

    /// The methods `name` that the classes of `order` declare, nearest
    /// first, one that a nearer class overrides left out.
    fn methods(&self, order: &[usize], name: &str) -> Vec<Fun> {
        let mut out: Vec<Fun> = Vec::new();
        for c in order {
            for f in self.classes[*c].methods.get(name).into_iter().flatten() {
                let overridden = out.iter().any(|g| {
                    self.owner_of(*g) != Some(*c) && self.same_parameters(*g, *f)
                });
                if !overridden {
                    out.push(*f);
                }
            }
        }
        out
    }

    fn same_parameters(&self, a: Fun, b: Fun) -> bool {
        let (pa, pb) = (&self.function(a).params, &self.function(b).params);
        pa.len() == pb.len()
            && (pa.iter().zip(pb).all(|(x, y)| spelled_alike(x, y))
                || self.params(a) == self.params(b))
    }

    fn params(&self, f: Fun) -> Vec<Ty> {
        let within = self.owner_of(f);
        self.function(f)
            .params
            .iter()
            .map(|t| self.resolve(f.0, within, t).0)
            .collect()
    }
}

/// Reads the expressions of one file.
struct Eval<'w, 'a> {
    w: &'w World<'a>,
    file: usize,
    apex: &'a ApexFacts,
    locals: HashMap<&'a str, Vec<&'a ApexLocal>>,
    types: Vec<Option<(Ty, bool)>>,
    /// What each call expression calls.
    calls: HashMap<u32, Called>,
}

#[derive(Clone)]
enum Called {
    To(Vec<Fun>, bool),
    Platform(String),
}

impl<'w, 'a> Eval<'w, 'a> {
    fn new(w: &'w World<'a>, file: usize) -> Self {
        let apex = w.files[file].apex;
        let mut locals: HashMap<&str, Vec<&ApexLocal>> = HashMap::new();
        for l in &apex.locals {
            locals.entry(&l.name).or_default().push(l);
        }
        Eval {
            w,
            file,
            apex,
            locals,
            types: vec![None; apex.exprs.len()],
            calls: HashMap::new(),
        }
    }

    fn run(mut self, facts: &FileFacts) -> Answers {
        let mut out = Vec::new();
        let mut at: HashMap<(u32, String), VecDeque<usize>> = HashMap::new();
        for (ri, r) in facts.references.iter().enumerate() {
            at.entry((r.site_byte, r.name.to_ascii_lowercase()))
                .or_default()
                .push_back(ri);
        }
        for s in &self.apex.sites {
            let Some(ri) = at
                .get_mut(&(s.site_byte, s.name.clone()))
                .and_then(VecDeque::pop_front)
            else {
                continue;
            };
            self.eval(s.expr);
            match self.calls.remove(&s.expr) {
                Some(Called::To(defs, doubt)) => {
                    out.push((ri, Answer::To(self.call(&defs, doubt))));
                }
                Some(Called::Platform(ty)) => out.push((ri, Answer::Platform(ty))),
                None => {}
            }
        }
        out
    }

    fn call(&self, defs: &[Fun], doubtful: bool) -> NsCall {
        let qn = defs.first().map_or(String::new(), |d| {
            let f = self.w.function(*d);
            match self.w.owner_of(*d) {
                Some(c) => format!("{}.{}", self.w.classes[c].path, f.name),
                None => f.name.clone(),
            }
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

    /// The innermost class around `byte`.
    fn class_at(&self, byte: u32) -> Option<usize> {
        let cs = &self.apex.classes;
        let end = cs.partition_point(|c| c.start_byte <= byte);
        let i = cs[..end].iter().rposition(|c| byte < c.end_byte)?;
        Some(self.w.files[self.file].first_class + i)
    }

    fn eval(&mut self, i: u32) -> (Ty, bool) {
        let at = i as usize;
        if let Some(t) = &self.types[at] {
            return t.clone();
        }
        let t = self.read(i);
        self.types[at] = Some(t.clone());
        t
    }

    fn read(&mut self, i: u32) -> (Ty, bool) {
        let apex = self.apex;
        let (byte, e) = &apex.exprs[i as usize];
        let here = self.class_at(*byte);
        let known = |t: Ty| (t, false);
        match e {
            ApexExpr::Name(n) => self.name(n, *byte, here),
            ApexExpr::This => known(here.map_or(Ty::Unknown, Ty::Class)),
            ApexExpr::Super => known(here.map_or(Ty::Unknown, Ty::Super)),
            ApexExpr::Member(on, n) => {
                let (t, d) = self.eval(*on);
                let (m, more) = self.member(&t, n);
                if m == Ty::Unknown
                    && let Some((ty, doubt)) = self.type_hidden(*on, here)
                {
                    let (m, more) = self.member(&ty, n);
                    return (m, doubt || more);
                }
                (m, d || more)
            }
            ApexExpr::Call { on, name, args } => {
                let (called, ty, doubt) = self.invoke(*on, name, args, here);
                if let Some(c) = called {
                    self.calls.insert(i, c);
                }
                (ty, doubt)
            }
            ApexExpr::Construct { of_base, args } => {
                let Some(c) = here else {
                    return known(Ty::Unknown);
                };
                let of = if *of_base {
                    self.w.classes[c].superclass.clone()
                } else {
                    Some(Ty::Class(c))
                };
                if let Some(of) = of {
                    // `this(…)` is another constructor than the one it is in.
                    let own = (!*of_base).then_some(*byte);
                    self.construct(i, &of, false, args, own);
                }
                known(Ty::Unknown)
            }
            ApexExpr::New(t, args) => {
                let (ty, doubt) = self.w.resolve(self.file, here, t);
                // `new ns.C()`: more often a managed package's class than
                // the tree's own under its namespace.
                if !(matches!(ty, Ty::Class(_))
                    && self.w.through_namespace(self.file, here, t))
                {
                    self.construct(i, &ty, doubt, args, None);
                }
                (ty, doubt)
            }
            ApexExpr::Index(on) => {
                let (t, d) = self.eval(*on);
                let t = match t {
                    Ty::Platform(n, args) if n == "list" => element(args, 0),
                    Ty::Platform(..) => platform(""),
                    Ty::Query(t) => *t,
                    _ => Ty::Unknown,
                };
                (t, d)
            }
            ApexExpr::Value(t) => self.w.resolve(self.file, here, t),
            ApexExpr::Query(t) => {
                known(Ty::Query(Box::new(platform(&t.name.to_ascii_lowercase()))))
            }
            ApexExpr::Null => known(Ty::Null),
            ApexExpr::Either(a, b) => {
                let ((a, da), (b, db)) = (self.eval(*a), self.eval(*b));
                (self.either(a, b), da || db)
            }
            ApexExpr::Arithmetic(a, b) => {
                let ((a, _), (b, _)) = (self.eval(*a), self.eval(*b));
                known(arithmetic(&a, &b))
            }
            ApexExpr::Unknown => known(Ty::Unknown),
        }
    }

    /// The common type of two values.
    fn either(&self, a: Ty, b: Ty) -> Ty {
        match (a, b) {
            (Ty::Null, t) | (t, Ty::Null) => t,
            (a, b) if a == b => a,
            (Ty::Class(a), Ty::Class(b)) if self.w.is_a(a, b) => Ty::Class(b),
            (Ty::Class(a), Ty::Class(b)) if self.w.is_a(b, a) => Ty::Class(a),
            (Ty::Platform(..) | Ty::Query(_), Ty::Platform(..) | Ty::Query(_)) => {
                platform("")
            }
            _ => Ty::Unknown,
        }
    }

    /// What a bare name is: a local, a field, else a type.
    fn name(&self, name: &str, byte: u32, here: Option<usize>) -> (Ty, bool) {
        let local = self.locals.get(name).and_then(|ls| {
            ls.iter()
                .filter(|l| l.start_byte <= byte && byte < l.end_byte)
                .max_by_key(|l| l.start_byte)
        });
        if let Some(l) = local {
            return self.w.resolve(self.file, here, &l.ty);
        }
        let mut around = here;
        while let Some(c) = around {
            if let Some(t) = self.w.field(c, name) {
                return t;
            }
            around = self.w.classes[c].outer;
        }
        self.type_name(name, here)
    }

    /// A bare name that is no variable: a type.
    fn type_name(&self, name: &str, here: Option<usize>) -> (Ty, bool) {
        match self.w.type_at(self.file, here, name) {
            (Some(Ty::Unknown), _) => (Ty::Unknown, false),
            (Some(t), doubt) => (Ty::Meta(Box::new(t)), doubt),
            // A variable the parser lost, or one that a base it could not
            // read declares.
            (None, _) if self.apex.broken || self.any_open(here) => (Ty::Unknown, false),
            (None, _) => (Ty::Meta(Box::new(platform(name))), false),
        }
    }

    fn any_open(&self, here: Option<usize>) -> bool {
        let mut around = here;
        while let Some(c) = around {
            if self.w.classes[c].open {
                return true;
            }
            around = self.w.classes[c].outer;
        }
        false
    }

    /// The class of the tree `on` names where a variable of the same name
    /// was read: `Util.fmt()` beside a field `util`.
    fn type_hidden(&self, on: u32, here: Option<usize>) -> Option<(Ty, bool)> {
        let ApexExpr::Name(n) = &self.apex.exprs[on as usize].1 else {
            return None;
        };
        match self.type_name(n, here) {
            (Ty::Meta(t), doubt) if matches!(*t, Ty::Class(_)) => {
                Some((Ty::Meta(t), doubt))
            }
            _ => None,
        }
    }

    /// The type of `on.name`.
    fn member(&self, on: &Ty, name: &str) -> (Ty, bool) {
        let known = |t: Ty| (t, false);
        match on {
            Ty::Class(c) | Ty::Super(c) => match self.w.field(*c, name) {
                Some(t) => t,
                None if self.w.classes[*c].platform_base => known(platform("")),
                None => known(Ty::Unknown),
            },
            Ty::Meta(t) => match &**t {
                _ if name == "class" => known(platform("type")),
                Ty::Class(c) => {
                    if let Some(t) = self.w.field(*c, name) {
                        return t;
                    }
                    if let Some(i) = self.w.inner(*c, name) {
                        return known(Ty::Meta(Box::new(Ty::Class(i))));
                    }
                    // `System.Label.X` beside a class `System`.
                    if is_namespace(&self.w.classes[*c].path.to_ascii_lowercase()) {
                        return known(platform(""));
                    }
                    known(Ty::Unknown)
                }
                Ty::Platform(ns, _) => {
                    if may_be_own_namespace(ns) {
                        match self.w.at_path(self.file, name) {
                            Some(Ok((c, _))) => {
                                return (Ty::Meta(Box::new(Ty::Class(c))), true);
                            }
                            Some(Err(())) => return known(Ty::Unknown),
                            None => {}
                        }
                    }
                    // `Schema.Account`, `System.Database`: a type again.
                    if matches!(ns.as_str(), "system" | "schema") {
                        return known(Ty::Meta(Box::new(platform(name))));
                    }
                    if ns == "trigger" {
                        return known(trigger_variable(name));
                    }
                    // `Account.SObjectType`, `Account.Name`.
                    if name == "sobjecttype" {
                        return known(platform("sobjecttype"));
                    }
                    if is_record(ns) && !matches!(name, "fields" | "fieldsets") {
                        return known(platform("sobjectfield"));
                    }
                    known(platform(""))
                }
                _ => known(Ty::Unknown),
            },
            Ty::Platform(of, _) if name == "id" && (is_record(of) || of == "sobject") => {
                known(platform("id"))
            }
            Ty::Platform(..) | Ty::Query(_) => known(platform("")),
            Ty::Null | Ty::Unknown => known(Ty::Unknown),
        }
    }

    /// `new T(…)`, `this(…)`, `super(…)`.
    fn construct(
        &mut self,
        i: u32,
        of: &Ty,
        doubt: bool,
        args: &[u32],
        within: Option<u32>,
    ) {
        match of {
            Ty::Class(c) => {
                let mut all = self.w.classes[*c].constructors.clone();
                if let Some(byte) = within {
                    let start = |f: &Fun| self.w.function(*f).start_byte;
                    let own = all.iter().map(start).filter(|s| *s <= byte).max();
                    all.retain(|f| Some(start(f)) != own);
                }
                if let Some((defs, _)) = self.select(all, args) {
                    self.calls.insert(i, Called::To(defs, doubt));
                }
            }
            Ty::Platform(n, _) => {
                self.calls.insert(i, Called::Platform(n.clone()));
            }
            _ => {}
        }
    }

    /// What `on.name(args)` calls, the type of its result, and whether that
    /// reading is a guess.
    fn invoke(
        &mut self,
        on: Option<u32>,
        name: &str,
        args: &[u32],
        here: Option<usize>,
    ) -> (Option<Called>, Ty, bool) {
        let Some(on) = on else {
            return self.invoke_bare(name, args, here);
        };
        let (t, doubt) = self.eval(on);
        let found = self.invoke_on(&t, doubt, name, args);
        if found.0.is_none()
            && let Some((t, doubt)) = self.type_hidden(on, here)
        {
            return self.invoke_on(&t, doubt, name, args);
        }
        found
    }

    /// `name(args)`: a method of the class, else of one around it.
    fn invoke_bare(
        &mut self,
        name: &str,
        args: &[u32],
        here: Option<usize>,
    ) -> (Option<Called>, Ty, bool) {
        let mut around = here;
        let mut outside = false;
        while let Some(c) = around {
            let class = &self.w.classes[c];
            let all = self.w.methods(&class.order, name);
            if let Some((defs, ty)) = self.select(all, args) {
                return (Some(Called::To(defs, false)), ty, false);
            }
            if class.open {
                return (None, Ty::Unknown, false);
            }
            outside |= class.platform_base;
            around = class.outer;
        }
        if here.is_some() && (outside || every_object_has(name)) {
            return (Some(Called::Platform("Object".into())), platform(""), false);
        }
        (None, Ty::Unknown, false)
    }

    fn invoke_on(
        &mut self,
        on: &Ty,
        doubt: bool,
        name: &str,
        args: &[u32],
    ) -> (Option<Called>, Ty, bool) {
        let unknown = (None, Ty::Unknown, false);
        let outside = |ty: &str, result: Ty| {
            let ty = if ty.is_empty() { "Object" } else { ty };
            (Some(Called::Platform(ty.to_string())), result, doubt)
        };
        let (c, order, is_static) = match on {
            Ty::Class(c) => (*c, self.w.classes[*c].order.clone(), false),
            Ty::Super(c) => match self.w.classes[*c].superclass.clone() {
                Some(Ty::Class(b)) => (b, self.w.classes[b].order.clone(), false),
                Some(Ty::Platform(n, _)) => return outside(&n, platform("")),
                None if every_object_has(name) => return outside("", platform("")),
                _ => return unknown,
            },
            Ty::Meta(t) => match &**t {
                Ty::Class(c) => (*c, self.w.classes[*c].order.clone(), true),
                Ty::Platform(n, _) => {
                    return outside(n, platform_static(n, name));
                }
                _ => return unknown,
            },
            Ty::Platform(n, of) => {
                let result = platform_method(on, n, of, name);
                // `Callable c; c.call(…)` runs one of the classes of the tree
                // that implement the interface, if any of them.
                let found = self.w.implemented.get(&(n.clone(), name.to_string()));
                if let Some(defs) = self.w.guessed(found, args.len()) {
                    return (Some(Called::To(defs, true)), result, doubt);
                }
                return outside(n, result);
            }
            Ty::Query(t) => {
                let list = Ty::Platform("list".into(), vec![(**t).clone()]);
                return self.invoke_on(&list, doubt, name, args);
            }
            Ty::Null | Ty::Unknown => return unknown,
        };
        let mut all = self.w.methods(&order, name);
        if is_static && all.iter().any(|f| self.w.function(*f).is_static) {
            all.retain(|f| self.w.function(*f).is_static);
        }
        if let Some((defs, ty)) = self.select(all, args) {
            return (Some(Called::To(defs, doubt)), ty, doubt);
        }
        let class = &self.w.classes[c];
        if class.open {
            return unknown;
        }
        if class.kind == ApexClassKind::Enum {
            let ty = match name {
                "values" => Ty::Platform("list".into(), vec![Ty::Class(c)]),
                "valueof" => Ty::Class(c),
                "name" | "tostring" => platform("string"),
                "ordinal" | "hashcode" => platform("integer"),
                _ => return unknown,
            };
            return outside("", ty);
        }
        if name == "clone" && args.is_empty() {
            return outside("", Ty::Class(c));
        }
        // `interface Cb extends Callable {}`, `Cb c; c.call(…)`.
        if class.kind == ApexClassKind::Interface && !every_object_has(name) {
            let found = self.w.implemented_here.get(&(c, name.to_string()));
            if let Some(defs) = self.w.guessed(found, args.len()) {
                return (Some(Called::To(defs, true)), platform(""), doubt);
            }
        }
        if class.platform_base || every_object_has(name) {
            return outside("", platform(""));
        }
        unknown
    }

    /// The overloads the arguments can be given to, and what they return;
    /// `None` when there is none.
    fn select(&mut self, all: Vec<Fun>, args: &[u32]) -> Option<(Vec<Fun>, Ty)> {
        let mut fits: Vec<Fun> = all
            .into_iter()
            .filter(|f| self.w.function(*f).params.len() == args.len())
            .collect();
        if fits.is_empty() {
            return None;
        }
        if fits.len() > 1 && !args.is_empty() {
            let given: Vec<Ty> = args.iter().map(|a| self.eval(*a).0).collect();
            fits = self.narrow(fits, &given);
        }
        let mut of: Option<Ty> = None;
        for f in &fits {
            let t = self
                .w
                .resolve(f.0, self.w.owner_of(*f), &self.w.function(*f).returns)
                .0;
            of = match of {
                None => Some(t),
                Some(u) if u == t => Some(u),
                Some(_) => Some(Ty::Unknown),
            };
        }
        Some((fits, of.unwrap_or(Ty::Unknown)))
    }

    /// The one overload the argument types select, or all that they leave.
    fn narrow(&self, all: Vec<Fun>, given: &[Ty]) -> Vec<Fun> {
        let mut left: Vec<(Fun, Vec<Ty>, Vec<Fit>)> = all
            .iter()
            .map(|f| {
                let params = self.w.params(*f);
                let fit = given
                    .iter()
                    .zip(&params)
                    .map(|(g, p)| self.fit(g, p))
                    .collect();
                (*f, params, fit)
            })
            .collect();
        if left.iter().any(|(_, _, fit)| !fit.contains(&Fit::No)) {
            left.retain(|(_, _, fit)| !fit.contains(&Fit::No));
        }
        // The one that takes each argument as nearly as any other does.
        let nearest = left.iter().find(|(f, params, fit)| {
            left.iter().all(|(g, other, theirs)| {
                f == g
                    || params.iter().zip(other).zip(fit.iter().zip(theirs)).all(
                        |((p, o), (mine, its))| {
                            p == o
                                || *mine == Fit::Exact && *its != Fit::Exact
                                || *mine == Fit::Converts
                                    && *its == Fit::Converts
                                    && self.fit(p, o) == Fit::Converts
                                    && self.fit(o, p) != Fit::Converts
                        },
                    )
            })
        });
        match nearest {
            Some((f, _, _)) => vec![*f],
            None => left.into_iter().map(|(f, _, _)| f).collect(),
        }
    }

    /// How a value of the type `from` is given to a parameter of the type
    /// `to`.
    fn fit(&self, from: &Ty, to: &Ty) -> Fit {
        let (Ty::Platform(..) | Ty::Class(_), false) = (to, *to == platform("")) else {
            return Fit::Maybe;
        };
        match (from, to) {
            (Ty::Unknown | Ty::Meta(_) | Ty::Super(_), _) => Fit::Maybe,
            // A primitive can be null too, so any type takes it.
            (Ty::Null, _) => Fit::Maybe,
            (_, Ty::Platform(o, _)) if o == "object" => match from {
                Ty::Platform(f, _) if f == "object" => Fit::Exact,
                Ty::Platform(f, _) if f.is_empty() => Fit::Maybe,
                _ => Fit::Converts,
            },
            (Ty::Class(a), Ty::Class(b)) if a == b => Fit::Exact,
            (Ty::Class(a), Ty::Class(b)) if self.w.is_a(*a, *b) => Fit::Converts,
            (Ty::Class(a), Ty::Class(_)) if !self.w.classes[*a].open => Fit::No,
            (Ty::Class(_), Ty::Class(_)) => Fit::Maybe,
            // Unless it is a platform interface the class implements.
            (Ty::Class(_), Ty::Platform(p, _)) => {
                if is_primitive(p) || is_collection(p) {
                    Fit::No
                } else {
                    Fit::Maybe
                }
            }
            (Ty::Platform(f, _), Ty::Class(_)) if f == "object" => Fit::Maybe,
            (Ty::Platform(..) | Ty::Query(_), Ty::Class(_)) => Fit::No,
            (Ty::Query(of), Ty::Platform(t, args)) => {
                if t == "list" {
                    let list = Ty::Platform("list".into(), vec![(**of).clone()]);
                    self.fit(&list, &Ty::Platform(t.clone(), args.clone()))
                } else if matches!(t.as_str(), "set" | "map")
                    || is_primitive(t) && t != "integer"
                {
                    Fit::No
                } else {
                    Fit::Maybe
                }
            }
            (Ty::Platform(a, xs), Ty::Platform(b, ys)) => {
                if a.is_empty() {
                    return Fit::Maybe;
                }
                if a != b {
                    return platform_fit(a, b);
                }
                let mut fit = Fit::Exact;
                for (x, y) in xs.iter().zip(ys) {
                    fit = match self.fit(x, y) {
                        Fit::Exact => fit,
                        // A list of accounts is a list of records.
                        Fit::Converts if a == "list" => Fit::Converts,
                        Fit::No if told_apart(x, y) => return Fit::No,
                        _ => Fit::Maybe,
                    };
                }
                fit
            }
            _ => Fit::Maybe,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fit {
    Exact,
    Converts,
    /// Not known, or only where the value is of the right kind.
    Maybe,
    No,
}

/// The type of a collection's element.
fn element(args: Vec<Ty>, at: usize) -> Ty {
    args.into_iter().nth(at).unwrap_or_else(|| platform(""))
}

fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "string"
            | "id"
            | "integer"
            | "long"
            | "double"
            | "decimal"
            | "boolean"
            | "date"
            | "datetime"
            | "time"
            | "blob"
    )
}

fn is_collection(name: &str) -> bool {
    matches!(name, "list" | "set" | "map")
}

/// Whether a collection of `x` is never one of `y`, neither taking the
/// other: ids and strings pass for each other.
fn told_apart(x: &Ty, y: &Ty) -> bool {
    let kind = |t: &Ty| match t {
        Ty::Platform(n, _) if matches!(n.as_str(), "id" | "string") => Some(0),
        Ty::Platform(n, _) if n == "sobject" || is_record(n) => Some(1),
        Ty::Platform(n, _) if is_primitive(n) => Some(2),
        Ty::Class(_) => Some(3),
        _ => None,
    };
    match (kind(x), kind(y)) {
        (Some(a), Some(b)) => a != b || a > 1,
        _ => false,
    }
}

/// An object every org has, or one its own metadata declares.
fn is_record(name: &str) -> bool {
    name.ends_with("__c")
        || name.ends_with("__mdt")
        || name.ends_with("__e")
        || matches!(
            name,
            "account"
                | "asset"
                | "campaign"
                | "campaignmember"
                | "case"
                | "contact"
                | "contentversion"
                | "contract"
                | "event"
                | "lead"
                | "opportunity"
                | "opportunitycontactrole"
                | "opportunitylineitem"
                | "order"
                | "pricebook2"
                | "product2"
                | "profile"
                | "task"
                | "user"
        )
}

/// How a value of one named platform type is given to a parameter of
/// another.
fn platform_fit(from: &str, to: &str) -> Fit {
    let number = |n: &str| {
        ["integer", "long", "double", "decimal"]
            .iter()
            .position(|k| *k == n)
    };
    if let (Some(a), Some(b)) = (number(from), number(to)) {
        return if a < b { Fit::Converts } else { Fit::No };
    }
    match (from, to) {
        ("id", "string") | ("date", "datetime") => Fit::Converts,
        ("string", "id") => Fit::Maybe,
        (_, "sobject") if is_record(from) => Fit::Converts,
        (_, "exception") if from.ends_with("exception") => Fit::Converts,
        ("list" | "set", "iterable") => Fit::Converts,
        ("object" | "sobject", _) if !is_primitive(to) && !is_collection(to) => {
            Fit::Maybe
        }
        ("object", _) => Fit::Maybe,
        _ if is_primitive(from) || is_primitive(to) => Fit::No,
        _ if is_collection(from) || is_collection(to) => Fit::No,
        _ if is_record(from) && is_record(to) => Fit::No,
        _ => Fit::Maybe,
    }
}

fn arithmetic(a: &Ty, b: &Ty) -> Ty {
    let (Ty::Platform(a, _), Ty::Platform(b, _)) = (a, b) else {
        // `'x' + value` is a string whatever the value is.
        for t in [a, b] {
            if *t == platform("string") {
                return platform("string");
            }
        }
        return Ty::Unknown;
    };
    if a == "string" || b == "string" {
        return platform("string");
    }
    for n in ["decimal", "double", "long", "integer"] {
        if a == n || b == n {
            let number = |n: &str| matches!(n, "integer" | "long" | "double" | "decimal");
            if number(a) && number(b) {
                return platform(n);
            }
        }
    }
    if matches!(a.as_str(), "date" | "datetime" | "time") {
        return platform(a);
    }
    platform("")
}

/// The methods every value has.
fn every_object_has(name: &str) -> bool {
    matches!(name, "tostring" | "equals" | "hashcode" | "clone")
}

/// A name before a dot that can only be the platform's.
fn is_namespace(name: &str) -> bool {
    matches!(
        name,
        "apexpages"
            | "approval"
            | "auth"
            | "cache"
            | "canvas"
            | "chatteranswers"
            | "commercepayments"
            | "compression"
            | "connectapi"
            | "database"
            | "datasource"
            | "dataweave"
            | "dom"
            | "eventbus"
            | "externalservice"
            | "flow"
            | "formulaeval"
            | "functions"
            | "invocable"
            | "kbmanagement"
            | "label"
            | "messaging"
            | "metadata"
            | "page"
            | "pref_center"
            | "process"
            | "quickaction"
            | "reports"
            | "richmessaging"
            | "schema"
            | "search"
            | "sfc"
            | "sfdc_checkout"
            | "site"
            | "slack"
            | "support"
            | "system"
            | "territorymgmt"
            | "test"
            | "trigger"
            | "txnsecurity"
            | "userinfo"
            | "userprovisioning"
            | "visualeditor"
            | "wave"
    )
}

/// Whether `ns.Name` may be written for a class `Name` of the tree: a
/// package's own code can name its classes through its namespace.
fn may_be_own_namespace(ns: &str) -> bool {
    !ns.is_empty()
        && ns.len() <= 15
        && !ns.contains("__")
        && !ns.contains('.')
        && !is_namespace(ns)
        && !is_record(ns)
        && !is_primitive(ns)
        && !is_collection(ns)
}

fn trigger_variable(name: &str) -> Ty {
    let record = || platform("sobject");
    match name {
        "new" | "old" => Ty::Platform("list".into(), vec![record()]),
        "newmap" | "oldmap" => Ty::Platform("map".into(), vec![platform("id"), record()]),
        "size" => platform("integer"),
        "operationtype" => platform("triggeroperation"),
        _ => platform("boolean"),
    }
}

/// What a static method of the platform returns, where that is plain.
fn platform_static(on: &str, name: &str) -> Ty {
    let ty = match (on, name) {
        (_, "getsobjecttype") => "sobjecttype",
        ("string", "valueof" | "join" | "format" | "escapesinglequotes") => "string",
        ("integer", "valueof") => "integer",
        ("long", "valueof") => "long",
        ("double", "valueof") => "double",
        ("decimal", "valueof") => "decimal",
        ("boolean", "valueof") => "boolean",
        ("date", "today" | "newinstance" | "valueof" | "parse") => "date",
        ("system", "today") => "date",
        ("datetime", "now" | "newinstance" | "valueof" | "parse") => "datetime",
        ("system", "now") => "datetime",
        ("id", "valueof") => "id",
        ("blob", "valueof") => "blob",
        ("json", "serialize" | "serializepretty") => "string",
        ("userinfo", "getuserid") => "id",
        ("type", "forname") => "type",
        _ => "",
    };
    platform(ty)
}

/// What a method of a platform value returns: a collection's element, what
/// keeps its type, or a value of some platform type.
fn platform_method(on: &Ty, ty: &str, args: &[Ty], name: &str) -> Ty {
    let list = |t: Ty| Ty::Platform("list".into(), vec![t]);
    let args = || args.to_vec();
    match (ty, name) {
        (_, "clone" | "deepclone") => on.clone(),
        (_, "getsobjecttype") => platform("sobjecttype"),
        ("sobjecttype", "getdescribe") => platform("describesobjectresult"),
        ("sobjectfield", "getdescribe") => platform("describefieldresult"),
        ("httprequest" | "httpresponse", "getbody") => platform("string"),
        ("list", "get" | "remove") => element(args(), 0),
        ("map", "get" | "put" | "remove") => element(args(), 1),
        ("map", "values") => list(element(args(), 1)),
        ("map", "keyset") => Ty::Platform("set".into(), vec![element(args(), 0)]),
        ("list" | "set" | "iterable", "iterator") => {
            Ty::Platform("iterator".into(), vec![element(args(), 0)])
        }
        ("iterator", "next") => element(args(), 0),
        ("list" | "set" | "map", "size") => platform("integer"),
        ("list" | "set" | "map", "isempty" | "contains" | "containskey") => {
            platform("boolean")
        }
        ("string", "split") => list(platform("string")),
        ("string", "length" | "indexof" | "lastindexof") => platform("integer"),
        (
            "string",
            "tolowercase" | "touppercase" | "trim" | "substring" | "replace"
            | "replaceall" | "left" | "right" | "capitalize" | "abbreviate"
            | "substringbefore" | "substringafter" | "removeend" | "removestart",
        ) => platform("string"),
        (_, "tostring") => platform("string"),
        ("date" | "datetime", "adddays" | "addmonths" | "addyears") => platform(ty),
        _ => platform(""),
    }
}

fn spelled_alike(a: &ApexType, b: &ApexType) -> bool {
    a.name.eq_ignore_ascii_case(&b.name)
        && a.args.len() == b.args.len()
        && a.args.iter().zip(&b.args).all(|(a, b)| spelled_alike(a, b))
}
