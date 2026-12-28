//! C#: a method called on a value no written type stands beside
//! (`xs[0].Run()`, `foreach (var x in b.Items) x.Run()`,
//! `b.Get().Run()`), typed by the declarations it is read through.
//!
//! `cgg_lang::cs_values` records each such value by the values it is read
//! off. [`settle`] follows them: the members of the tree's types with their
//! type arguments put in, and what the base library's collections, tasks
//! and queries give of theirs ([`cgg_core::stdlib::csharp_types`]). A type
//! of the tree becomes the call's receiver type, by its path; a type
//! outside it a [`FileFacts::dep_receivers`] entry, which no method of the
//! tree is called on. A value whose type is not settled leaves its call as
//! it was.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cgg_core::csharp::{
    CS_NONE, CsDecl, CsFacts, CsKind, CsMember, CsMethod, CsType, CsValue,
};
use cgg_core::stdlib::csharp_types as std_types;
use cgg_core::stdlib::csharp_types::CsGives;
use cgg_core::{FileFacts, FileId};
use rayon::prelude::*;

use crate::cs_types::{CsTypes, Named, type_path};

/// How deep type arguments nest in a type that is followed.
const ARG_DEPTH: usize = 4;
/// Base types visited for one member.
const MAX_BASES: usize = 64;
/// Overloads, or extension methods of a name, read for one call.
const MAX_CANDIDATES: usize = 256;

type Args = Arc<[Ty]>;

#[derive(Clone, Debug, PartialEq)]
enum Ty {
    Unknown,
    Null,
    /// A type of the tree by path; whether that is a guess.
    Tree(Arc<str>, bool, Args),
    /// An enum of the tree.
    Enum(Arc<str>),
    /// A type outside the tree by its last name, or `""`.
    Out(Arc<str>, Args),
    Array(Arc<Ty>),
    Tuple(Arc<Vec<(String, Ty)>>),
    /// A delegate or local function, by what it returns.
    Function(Arc<Ty>),
}

/// What a call of `cgg` gets for its receiver.
enum Settled {
    Tree(String, String),
    Outside(String),
    /// A collection of the base library, as a type with arguments, which
    /// an extension of `IEnumerable<T>` takes.
    Sequence(String),
}

/// Types the calls of [`CsFacts::sites`] that propagation left untyped.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts
        .iter()
        .any(|f| f.csharp.as_ref().is_some_and(|c| !c.sites.is_empty()))
    {
        return;
    }
    let settled: Vec<Vec<(usize, Settled)>> = {
        let types = CsTypes::build(facts);
        let tree = Tree::build(facts, &types);
        facts.par_iter().map(|f| tree.file(f)).collect()
    };
    for (f, settled) in facts.iter_mut().zip(settled) {
        for (ri, to) in settled {
            let r = &mut f.references[ri];
            match to {
                Settled::Tree(name, path) => {
                    r.receiver_hint = name;
                    r.receiver_module = Some(path);
                    r.retyped_receiver = true;
                    r.weak_receiver_type = false;
                }
                Settled::Outside(name) => {
                    f.dep_receivers.insert(ri, name);
                }
                Settled::Sequence(name) => r.receiver_hint = name,
            }
        }
    }
}

/// A declaration or member, by file and position in its [`CsFacts`].
type At = (u32, u32);

#[derive(Default)]
struct TypeInfo<'a> {
    decls: Vec<At>,
    members: HashMap<&'a str, Vec<At>>,
}

struct Tree<'a> {
    types: &'a CsTypes<'a>,
    files: Vec<(FileId, &'a CsFacts)>,
    of: HashMap<FileId, u32>,
    /// Each file's declarations' whole paths.
    paths: Vec<Vec<Arc<str>>>,
    info: HashMap<Arc<str>, TypeInfo<'a>>,
    /// Extension methods by name.
    extensions: HashMap<&'a str, Vec<At>>,
    /// The enums and delegates, which [`CsTypes`] leaves out, by bare name.
    others: HashMap<&'a str, Vec<At>>,
    /// The types that declare a method, by its name.
    declaring: HashMap<&'a str, Vec<Arc<str>>>,
    /// Names a method of the tree extends some type with.
    extending: HashSet<&'a str>,
    /// Methods a type of the tree may have from a base outside it, or for
    /// one: something outside can be a value of that type.
    exposed: HashSet<&'a str>,
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts], types: &'a CsTypes<'a>) -> Self {
        let mut out = Tree {
            types,
            files: Vec::new(),
            of: HashMap::new(),
            paths: Vec::new(),
            info: HashMap::new(),
            extensions: HashMap::new(),
            others: HashMap::new(),
            declaring: HashMap::new(),
            extending: HashSet::new(),
            exposed: HashSet::new(),
        };
        for f in facts.iter().filter(|f| f.language == "csharp") {
            for d in &f.definitions {
                if d.signature_hint.contains("this ")
                    && crate::cross_file::csharp_extension_target(&d.signature_hint)
                        .is_some()
                {
                    out.extending.insert(&d.simple_name);
                }
            }
            let Some(cs) = f.csharp.as_deref() else {
                continue;
            };
            let fi = out.files.len() as u32;
            out.files.push((f.file, cs));
            out.of.insert(f.file, fi);
            let paths: Vec<Arc<str>> = cs
                .decls
                .iter()
                .map(|d| Arc::from(type_path(f, &d.qn)))
                .collect();
            for (i, d) in cs.decls.iter().enumerate() {
                let at = (fi, i as u32);
                out.info.entry(paths[i].clone()).or_default().decls.push(at);
                if d.kind != CsKind::Type {
                    let name = d.qn.rsplit('.').next().unwrap_or(&d.qn);
                    out.others.entry(name).or_default().push(at);
                }
            }
            for (i, m) in cs.members.iter().enumerate() {
                let at = (fi, i as u32);
                let info = out.info.entry(paths[m.owner as usize].clone()).or_default();
                info.members.entry(&m.name).or_default().push(at);
                if m.method.as_ref().is_some_and(|m| m.extension) {
                    out.extensions.entry(&m.name).or_default().push(at);
                }
            }
            out.paths.push(paths);
        }
        for (path, info) in &out.info {
            for (name, at) in &info.members {
                if at.iter().any(|at| out.member(*at).method.is_some()) {
                    out.declaring.entry(name).or_default().push(path.clone());
                }
            }
        }
        let mut exposed = HashSet::new();
        for (path, info) in &out.info {
            if out.has_outside_base(path) {
                exposed.extend(info.members.keys().copied());
            }
        }
        out.exposed = exposed;
        out
    }

    fn decl(&self, at: At) -> &'a CsDecl {
        &self.files[at.0 as usize].1.decls[at.1 as usize]
    }

    fn member(&self, at: At) -> &'a CsMember {
        &self.files[at.0 as usize].1.members[at.1 as usize]
    }

    /// Whether `path` or a type it inherits from has a base that is not of
    /// the tree, or not known.
    fn has_outside_base(&self, path: &Arc<str>) -> bool {
        let of = |p: &str| {
            let decls = self.info.get(p).map_or(&[][..], |i| &i.decls);
            decls.iter().any(|at| {
                self.decl(*at).bases.iter().any(|b| match b {
                    CsType::Named(n, _) => {
                        let around = &self.paths[at.0 as usize][at.1 as usize];
                        let around = around.rsplit_once('.').map_or("", |(o, _)| o);
                        let file = self.files[at.0 as usize].0;
                        !matches!(self.types.named_in(file, around, n), Named::One { .. })
                    }
                    _ => true,
                })
            })
        };
        of(path) || self.types.ancestors(path).into_iter().any(of)
    }

    fn file(&self, f: &FileFacts) -> Vec<(usize, Settled)> {
        let mut out = Vec::new();
        let Some(fi) = self.of.get(&f.file) else {
            return out;
        };
        let cs = self.files[*fi as usize].1;
        if cs.sites.is_empty() {
            return out;
        }
        // The calls of one name that start together (`b.With(1).With(2)`)
        // are recorded outermost first, the sites innermost first.
        let mut refs: HashMap<(u32, &str), Vec<usize>> = HashMap::new();
        for (i, r) in f.references.iter().enumerate() {
            if !r.receiver_hint.is_empty() && !r.value_ref && !r.property_read {
                refs.entry((r.site_byte, &r.name)).or_default().push(i);
            }
        }
        let mut ev = Eval {
            tree: self,
            fi: *fi,
            values: Vec::with_capacity(cs.values.len()),
            callees: HashMap::new(),
            names: HashMap::new(),
            bases: HashMap::new(),
        };
        for (owner, v) in &cs.values {
            let ty = ev.value(*owner, v);
            ev.values.push(ty);
        }
        let mut sites: HashMap<(u32, &str), Vec<u32>> = HashMap::new();
        for s in &cs.sites {
            sites.entry((s.site_byte, &s.name)).or_default().push(s.on);
        }
        for (key, on) in sites {
            let Some(at) = refs.get(&key).filter(|r| r.len() == on.len()) else {
                continue;
            };
            for (ri, v) in at.iter().rev().zip(on) {
                let (owner, value) = &cs.values[v as usize];
                let around = self.paths[*fi as usize].get(*owner as usize);
                let around = around.map_or("", |p| &**p);
                let to = self.settled(f, *ri, &ev.values[v as usize], |path| {
                    matches!(value, CsValue::Name(n) if matches!(
                        self.types.named_in(f.file, around, n),
                        Named::One { path: p, .. } if p == path
                    ))
                });
                out.extend(to.map(|t| (*ri, t)));
            }
        }
        out.sort_unstable_by_key(|(ri, _)| *ri);
        out
    }

    /// Whether a type outside the tree, which `path` extends, may have the
    /// method and no declaration of the tree says so: a type of the tree
    /// that is a `path` may declare what runs, or an extension of the
    /// outside type may be meant. Only the name tells.
    fn only_named(&self, path: &Arc<str>, name: &str) -> bool {
        let owners = self.declaring.get(name).map_or(&[][..], Vec::as_slice);
        let above = self.types.ancestors(path);
        let is = |o: &Arc<str>| o == path || above.contains(&&**o);
        !owners.iter().any(is)
            && self.has_outside_base(path)
            && (self.extending.contains(name)
                || owners
                    .iter()
                    .any(|o| self.types.ancestors(o).contains(&&**path)))
    }

    /// What the call `ri` gets. `is_type`: whether its receiver is the name
    /// of the type at a path.
    fn settled(
        &self,
        f: &FileFacts,
        ri: usize,
        ty: &Ty,
        is_type: impl Fn(&str) -> bool,
    ) -> Option<Settled> {
        let r = &f.references[ri];
        let hint = r.receiver_hint.trim_end_matches('?');
        let hint = hint.split('<').next().unwrap_or(hint);
        match ty {
            Ty::Tree(path, guess, _) => {
                let name = path.rsplit('.').next().unwrap_or(path);
                // The type is written, and read where it is.
                if hint == name && !r.weak_receiver_type
                    || (*guess || hint.ends_with(name)) && is_type(path)
                    || matches!(hint, "super" | "this")
                {
                    return None;
                }
                if self.only_named(path, &r.name) {
                    return None;
                }
                let sure = if *guess { "?" } else { "" };
                Some(Settled::Tree(name.to_string(), format!("{path}{sure}")))
            }
            Ty::Out(name, args)
                if !args.is_empty()
                    && hint == &**name
                    && r.receiver_hint == hint
                    && self.extending.contains(r.name.as_str())
                    && std_types::CS_ELEMENTS.iter().any(|(n, ..)| *n == hint) =>
            {
                Some(Settled::Sequence(format!("{hint}<>")))
            }
            Ty::Out(..) | Ty::Array(_) | Ty::Tuple(_) => {
                let known = r.typed_receiver
                    || r.retyped_receiver
                    || self.extending.contains(r.name.as_str())
                    || self.exposed.contains(r.name.as_str());
                let name = match ty {
                    Ty::Out(name, _) => name.to_string(),
                    _ => String::new(),
                };
                (!known).then_some(Settled::Outside(name))
            }
            _ => None,
        }
    }
}

/// A method a call may be to, with its type's arguments and its own.
#[derive(Clone)]
struct Candidate {
    at: At,
    class: Args,
    own: Vec<Option<Ty>>,
    /// Type parameters two arguments disagree on.
    torn: Vec<bool>,
    /// The parameter the first argument is for.
    shift: usize,
}

/// What a [`CsValue::Callee`] is.
#[derive(Clone)]
enum Target {
    Unknown,
    Tree(Vec<Candidate>),
    /// A delegate a member holds.
    Held(Ty),
    /// A sequence's own method, and the element.
    Sequence(Ty, Ty, CsGives, Args),
    /// Another member of a type outside the tree.
    Out(Ty, String, bool),
}

struct Eval<'t, 'a> {
    tree: &'t Tree<'a>,
    fi: u32,
    values: Vec<Ty>,
    callees: HashMap<u32, Target>,
    /// What a name means in a declaration.
    names: HashMap<(At, &'a str), Ty>,
    /// The same of a name in its base list.
    bases: HashMap<(At, &'a str), Ty>,
}

fn none() -> Args {
    Arc::from([])
}

fn depth(ty: &Ty) -> usize {
    1 + match ty {
        Ty::Tree(.., args) | Ty::Out(_, args) => args.iter().map(depth).max(),
        Ty::Array(t) | Ty::Function(t) => Some(depth(t)),
        Ty::Tuple(parts) => parts.iter().map(|(_, t)| depth(t)).max(),
        _ => None,
    }
    .unwrap_or(0)
}

fn out_of(name: &str, args: impl Into<Args>) -> Ty {
    let args: Args = args.into();
    match args.iter().any(|a| depth(a) >= ARG_DEPTH) {
        true => Ty::Unknown,
        false => Ty::Out(name.into(), args),
    }
}

/// Whether nothing of the tree, nor anything unknown, is in a type.
fn plain(ty: &Ty) -> bool {
    match ty {
        Ty::Unknown | Ty::Tree(..) | Ty::Enum(_) | Ty::Function(_) => false,
        Ty::Null => true,
        Ty::Out(_, args) => args.iter().all(plain),
        Ty::Array(t) => plain(t),
        Ty::Tuple(parts) => parts.iter().all(|(_, t)| plain(t)),
    }
}

fn given(table: &[(&str, usize, CsGives)], name: &str, args: &Args) -> Option<CsGives> {
    table
        .iter()
        .find(|(n, k, _)| *n == name && *k == args.len())
        .map(|(.., g)| *g)
}

/// A [`CsGives`] of these arguments, for those that need nothing else.
fn gives(what: CsGives, on: &Ty, args: &Args) -> Ty {
    let arg = |i: usize| args.get(i).cloned().unwrap_or(Ty::Unknown);
    match what {
        CsGives::Arg(i) => arg(i),
        CsGives::Sequence(i) => out_of("IEnumerable", [arg(i)]),
        CsGives::List(i) => out_of("List", [arg(i)]),
        CsGives::Array(i) => Ty::Array(Arc::new(arg(i))),
        CsGives::Pair => out_of("KeyValuePair", [arg(0), arg(1)]),
        CsGives::Group => out_of("IGrouping", [arg(0), arg(1)]),
        CsGives::Same => on.clone(),
        CsGives::Plain => Ty::Out("".into(), none()),
        _ => Ty::Unknown,
    }
}

impl<'a> Eval<'_, 'a> {
    fn at(&self, v: u32) -> Ty {
        self.values.get(v as usize).cloned().unwrap_or(Ty::Unknown)
    }

    fn value(&mut self, owner: u32, v: &'a CsValue) -> Ty {
        let here = (self.fi, owner);
        match v {
            CsValue::Null => Ty::Null,
            CsValue::Of(t) => self.written(here, t, &none(), &[]),
            CsValue::Function(t) => {
                Ty::Function(Arc::new(self.written(here, t, &none(), &[])))
            }
            CsValue::Name(path) => self.name(here, path),
            CsValue::This => self.this(here),
            CsValue::Base => {
                let Some(d) = self.decl(here) else {
                    return Ty::Unknown;
                };
                let args: Args = self.own_args(here);
                match d.bases.first() {
                    Some(b) => self.base(here, b, &args),
                    None => Ty::Unknown,
                }
            }
            CsValue::Member(on, name) => {
                let on = self.at(*on);
                self.read(&on, name)
            }
            CsValue::Callee {
                on,
                name,
                type_args,
                args,
            } => {
                let type_args: Vec<Ty> = type_args
                    .iter()
                    .map(|t| self.written(here, t, &none(), &[]))
                    .collect();
                let args: Vec<Ty> = args.iter().map(|a| self.at(*a)).collect();
                let target = match on {
                    Some(on) => {
                        let on = self.at(*on);
                        self.method(&on, name, &type_args, &args)
                    }
                    None => self.bare(here, name, &type_args, &args),
                };
                self.callees.insert(self.values.len() as u32, target);
                Ty::Unknown
            }
            CsValue::Call(callee, lambdas) => {
                let Some(target) = self.callees.get(callee).cloned() else {
                    return Ty::Unknown;
                };
                let lambdas: Vec<(usize, Ty)> = lambdas
                    .iter()
                    .map(|(i, v)| (*i as usize, self.at(*v)))
                    .collect();
                self.result(target, &lambdas)
            }
            CsValue::LambdaParam(callee, arg, i) => {
                match self.callees.get(callee).cloned() {
                    Some(Target::Sequence(_, each, ..)) if *i == 0 => each,
                    Some(Target::Tree(cands)) => self.agreed(cands, |ev, c| {
                        ev.lambda_param(c, *arg as usize, *i as usize)
                    }),
                    _ => Ty::Unknown,
                }
            }
            CsValue::Out(callee, arg) => match self.callees.get(callee).cloned() {
                Some(Target::Tree(cands)) => {
                    self.agreed(cands, |ev, c| match ev.param(&c, *arg as usize) {
                        Some(t) => ev.put_in(&c, t),
                        None => Ty::Unknown,
                    })
                }
                Some(Target::Out(on, name, _)) => {
                    std_member(&on, &format!("{name}(out)")).unwrap_or(Ty::Unknown)
                }
                _ => Ty::Unknown,
            },
            CsValue::Invoke(on) => invoked(&self.at(*on)),
            CsValue::Index(on) => {
                let on = self.at(*on);
                self.indexed(&on)
            }
            CsValue::Element(on) => {
                let on = self.at(*on);
                self.element(&on)
            }
            CsValue::Await(on) => match self.at(*on) {
                Ty::Out(name, args) => match given(std_types::CS_AWAITED, &name, &args) {
                    Some(g) => gives(g, &Ty::Unknown, &args),
                    None => Ty::Unknown,
                },
                _ => Ty::Unknown,
            },
            CsValue::Either(a, b) => match (self.at(*a), self.at(*b)) {
                (Ty::Null, t) | (t, Ty::Null) => t,
                (a, b) if a == b => a,
                _ => Ty::Unknown,
            },
            CsValue::Tuple(parts) => {
                let parts = parts.iter().map(|(n, v)| (n.clone(), self.at(*v)));
                let ty = Ty::Tuple(Arc::new(parts.collect()));
                match depth(&ty) > ARG_DEPTH {
                    true => Ty::Unknown,
                    false => ty,
                }
            }
            CsValue::Part(on, i) => match self.at(*on) {
                Ty::Tuple(parts) => {
                    let part = parts.get(*i as usize);
                    part.map_or(Ty::Unknown, |(_, t)| t.clone())
                }
                Ty::Out(name, args) if &*name == "KeyValuePair" => {
                    args.get(*i as usize).cloned().unwrap_or(Ty::Unknown)
                }
                // A record's own order, or a `Deconstruct` written out.
                Ty::Tree(path, _, args) => {
                    let i = *i as usize;
                    let (hits, ..) = self.find(&path, &args, "Deconstruct", |m| {
                        m.method.as_ref().is_some_and(|m| m.params.len() > i)
                    });
                    match hits.as_slice() {
                        [(at, args)] => {
                            let m = self.tree.member(*at);
                            let ty = m.method.as_ref().map(|m| &m.params[i]);
                            ty.map_or(Ty::Unknown, |t| {
                                self.written((at.0, m.owner), t, args, &[])
                            })
                        }
                        _ => Ty::Unknown,
                    }
                }
                _ => Ty::Unknown,
            },
            CsValue::Many(of) => out_of("IEnumerable", [self.at(*of)]),
        }
    }

    // ---- types ----

    fn decl(&self, at: At) -> Option<&'a CsDecl> {
        self.tree.files[at.0 as usize].1.decls.get(at.1 as usize)
    }

    /// The type a declaration is a part of.
    fn path(&self, at: At) -> Option<Arc<str>> {
        self.tree.paths[at.0 as usize].get(at.1 as usize).cloned()
    }

    /// What code in a generic type knows of its arguments.
    fn own_args(&mut self, at: At) -> Args {
        let params = self.decl(at).map_or(&[][..], |d| &d.params);
        params
            .iter()
            .map(|p| self.written(at, p, &none(), &[]))
            .collect()
    }

    fn this(&mut self, at: At) -> Ty {
        match self.path(at) {
            Some(path) => Ty::Tree(path, false, self.own_args(at)),
            None => Ty::Unknown,
        }
    }

    /// A type written in the declaration `at`, of these arguments.
    fn written(&mut self, at: At, ty: &'a CsType, class: &Args, own: &[Ty]) -> Ty {
        let out = match ty {
            CsType::Unknown => Ty::Unknown,
            CsType::OfType(i) => class.get(*i as usize).cloned().unwrap_or(Ty::Unknown),
            CsType::OfMethod(i) => own.get(*i as usize).cloned().unwrap_or(Ty::Unknown),
            CsType::Array(t) => match self.written(at, t, class, own) {
                Ty::Unknown => Ty::Unknown,
                t => Ty::Array(Arc::new(t)),
            },
            CsType::Tuple(parts) => Ty::Tuple(Arc::new(
                parts
                    .iter()
                    .map(|(n, t)| (n.clone(), self.written(at, t, class, own)))
                    .collect(),
            )),
            CsType::Named(name, args) => {
                let head = self.named(at, name);
                let args: Args = args
                    .iter()
                    .map(|t| self.written(at, t, class, own))
                    .collect();
                match head {
                    Ty::Tree(path, guess, _) => Ty::Tree(path, guess, args),
                    Ty::Out(name, _) => Ty::Out(name, args),
                    // A delegate's result is of its own arguments.
                    Ty::Function(_) if !args.is_empty() => Ty::Unknown,
                    other => other,
                }
            }
        };
        match depth(&out) > ARG_DEPTH {
            true => Ty::Unknown,
            false => out,
        }
    }

    /// What a name means as a type, without its arguments.
    fn named(&mut self, at: At, name: &'a str) -> Ty {
        if let Some(t) = self.names.get(&(at, name)) {
            return t.clone();
        }
        let file = self.tree.files[at.0 as usize].0;
        let around = self.path(at).unwrap_or_else(|| "".into());
        let last = name.rsplit(['.', ':']).next().unwrap_or(name);
        let out = match self.tree.types.named_in(file, &around, name) {
            Named::One { path, others } => {
                Ty::Tree(path.into(), !others.is_empty(), none())
            }
            Named::Several(_) => Ty::Unknown,
            Named::Unknown if !self.tree.types.outside(file, name) => Ty::Unknown,
            Named::Unknown => match self.tree.others.get(last).map(Vec::as_slice) {
                None => Ty::Out(last.into(), none()),
                Some([one]) => {
                    let d = self.tree.decl(*one);
                    match d.kind {
                        CsKind::Enum => Ty::Enum(last.into()),
                        _ if !d.params.is_empty() => Ty::Unknown,
                        _ => {
                            // Not through itself (`delegate D D();`).
                            self.names.insert((at, name), Ty::Unknown);
                            let path = self.path(*one).unwrap_or_else(|| "".into());
                            let invoke = self.tree.info.get(&path);
                            let invoke = invoke.and_then(|i| i.members.get("Invoke"));
                            match invoke.map(Vec::as_slice) {
                                Some([m]) => {
                                    let ty = &self.tree.member(*m).ty;
                                    let ty = self.written(*one, ty, &none(), &[]);
                                    Ty::Function(Arc::new(ty))
                                }
                                _ => Ty::Unknown,
                            }
                        }
                    }
                }
                Some(_) => Ty::Unknown,
            },
        };
        self.names.insert((at, name), out.clone());
        out
    }

    /// A base type a declaration writes.
    fn base(&mut self, at: At, base: &'a CsType, args: &Args) -> Ty {
        // Its name is read from around the type, not from inside.
        let CsType::Named(name, written) = base else {
            return self.written(at, base, args, &[]);
        };
        let head = match self.bases.get(&(at, name.as_str())) {
            Some(t) => t.clone(),
            None => {
                let path = self.path(at).unwrap_or_else(|| "".into());
                let around = path.rsplit_once('.').map_or("", |(o, _)| o);
                let file = self.tree.files[at.0 as usize].0;
                let t = match self.tree.types.named_in(file, around, name) {
                    Named::One { path, others } => {
                        Ty::Tree(path.into(), !others.is_empty(), none())
                    }
                    _ => Ty::Unknown,
                };
                self.bases.insert((at, name), t.clone());
                t
            }
        };
        let Ty::Tree(path, guess, _) = head else {
            return self.written(at, base, args, &[]);
        };
        let args: Args = written
            .iter()
            .map(|t| self.written(at, t, args, &[]))
            .collect();
        match args.iter().any(|a| depth(a) >= ARG_DEPTH) {
            true => Ty::Unknown,
            false => Ty::Tree(path, guess, args),
        }
    }

    // ---- members ----

    /// The nearest members of a type that `wanted` takes, each with its
    /// type's arguments; whether none can be missing; and the types
    /// outside the tree it inherits from.
    fn find(
        &mut self,
        path: &Arc<str>,
        args: &Args,
        name: &str,
        wanted: impl Fn(&CsMember) -> bool,
    ) -> (Vec<(At, Args)>, bool, Vec<Ty>) {
        let tree = self.tree;
        let mut next = vec![(path.clone(), args.clone())];
        let mut seen: HashSet<Arc<str>> = HashSet::new();
        let (mut closed, mut outside) = (true, Vec::new());
        while !next.is_empty() {
            let mut hits = Vec::new();
            let mut bases = Vec::new();
            for (path, args) in next {
                if seen.len() >= MAX_BASES || !seen.insert(path.clone()) {
                    continue;
                }
                let Some(info) = tree.info.get(&path) else {
                    closed = false;
                    continue;
                };
                // `T` and `T<U>` are two types.
                let ours = |at: &At| tree.decl(*at).params.len() == args.len();
                let known = info.decls.iter().any(ours);
                closed &= known;
                let named = info.members.get(name).map_or(&[][..], Vec::as_slice);
                closed &= named.len() <= MAX_CANDIDATES;
                for at in named.iter().take(MAX_CANDIDATES + 1) {
                    let m = tree.member(*at);
                    if (!known || ours(&(at.0, m.owner))) && wanted(m) {
                        hits.push((*at, args.clone()));
                    }
                }
                for at in info.decls.iter().filter(|at| !known || ours(at)) {
                    for b in &tree.decl(*at).bases {
                        bases.push((*at, b, args.clone()));
                    }
                }
            }
            if !hits.is_empty() {
                return (hits, closed, outside);
            }
            next = Vec::new();
            for (at, b, args) in bases {
                match self.base(at, b, &args) {
                    Ty::Tree(path, _, args) => next.push((path, args)),
                    t @ Ty::Out(..) => outside.push(t),
                    _ => closed = false,
                }
            }
        }
        (Vec::new(), closed, outside)
    }

    /// What these members' types agree on.
    fn types_of(&mut self, hits: Vec<(At, Args)>) -> Ty {
        let mut out: Option<Ty> = None;
        for (at, args) in hits {
            let m = self.tree.member(at);
            let ty = self.written((at.0, m.owner), &m.ty, &args, &[]);
            if out.as_ref().is_some_and(|o| *o != ty) {
                return Ty::Unknown;
            }
            out = Some(ty);
        }
        out.unwrap_or(Ty::Unknown)
    }

    fn read(&mut self, on: &Ty, name: &str) -> Ty {
        match on {
            Ty::Tree(path, _, args) => {
                let (hits, ..) = self.find(path, args, name, |m| m.method.is_none());
                self.types_of(hits)
            }
            Ty::Tuple(parts) => {
                let i = name.strip_prefix("Item").and_then(|i| i.parse().ok());
                let part = parts.iter().find(|(n, _)| n == name);
                part.or_else(|| parts.get(i.unwrap_or(0usize).wrapping_sub(1)))
                    .map_or(Ty::Unknown, |(_, t)| t.clone())
            }
            Ty::Out(..) | Ty::Array(_) => match std_member(on, name) {
                Some(t) => t,
                None if plain(on) => Ty::Out("".into(), none()),
                None => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    /// `A.B.C`, headed by a member of a type around or by a type.
    fn name(&mut self, at: At, path: &'a str) -> Ty {
        let head = path.split('.').next().unwrap_or(path);
        let mut ty = Ty::Unknown;
        let mut rest = path.get(head.len() + 1..).unwrap_or("");
        let mut around = Some(at).filter(|at| at.1 != CS_NONE);
        while let Some(at) = around {
            if let Ty::Tree(path, _, args) = self.this(at) {
                let (hits, closed, outside) =
                    self.find(&path, &args, head, |m| m.method.is_none());
                if !hits.is_empty() {
                    ty = self.types_of(hits);
                    if ty == Ty::Unknown {
                        return ty;
                    }
                    break;
                }
                // Perhaps a member of a base that is not in the tree, unless
                // a type has the name.
                if (!closed || !outside.is_empty())
                    && !matches!(self.named(at, head), Ty::Tree(..) | Ty::Enum(_))
                {
                    return Ty::Unknown;
                }
            }
            let outer = self.decl(at).and_then(|d| d.outer);
            around = outer.map(|o| (at.0, o));
        }
        if ty == Ty::Unknown {
            let mut end = head.len();
            loop {
                match self.named(at, &path[..end]) {
                    t @ (Ty::Tree(..) | Ty::Enum(_)) => {
                        ty = t;
                        rest = path.get(end + 1..).unwrap_or("");
                    }
                    // Past the type, and the types nested in it.
                    _ if ty != Ty::Unknown => break,
                    _ => {}
                }
                match path.get(end + 1..) {
                    Some(r) => end += 1 + r.find('.').unwrap_or(r.len()),
                    None => break,
                }
            }
        }
        for name in rest.split('.').filter(|n| !n.is_empty()) {
            ty = match (&ty, name) {
                // A member of the enum, or something read off one.
                (Ty::Enum(_), _) => ty,
                _ => self.read(&ty, name),
            };
        }
        ty
    }

    /// What a delegate, or a value of any other type, gives when called.
    fn held(&mut self, hits: Vec<(At, Args)>) -> Target {
        match hits.is_empty() {
            true => Target::Unknown,
            false => Target::Held(self.types_of(hits)),
        }
    }

    /// A method called without a receiver.
    fn bare(&mut self, at: At, name: &str, type_args: &[Ty], args: &[Ty]) -> Target {
        let mut around = Some(at).filter(|at| at.1 != CS_NONE);
        while let Some(at) = around {
            if let Ty::Tree(path, _, own) = self.this(at) {
                let (hits, closed, outside) =
                    self.find(&path, &own, name, |m| takes(m, type_args, args.len()));
                if !hits.is_empty() {
                    return self.candidates(hits, 0, type_args, args);
                }
                let (hits, ..) = self.find(&path, &own, name, |m| m.method.is_none());
                if !hits.is_empty() {
                    return self.held(hits);
                }
                if !closed || !outside.is_empty() {
                    return Target::Unknown;
                }
            }
            let outer = self.decl(at).and_then(|d| d.outer);
            around = outer.map(|o| (at.0, o));
        }
        Target::Unknown
    }

    /// `on.name<…>(args)`
    fn method(&mut self, on: &Ty, name: &str, type_args: &[Ty], args: &[Ty]) -> Target {
        if matches!(on, Ty::Unknown | Ty::Null) {
            return Target::Unknown;
        }
        if matches!(on, Ty::Function(_)) && name == "Invoke" {
            return Target::Held(on.clone());
        }
        let mut open = false;
        if let Ty::Tree(path, _, own) = on {
            let (hits, closed, outside) =
                self.find(path, own, name, |m| takes(m, type_args, args.len()));
            if !hits.is_empty() {
                return self.candidates(hits, 0, type_args, args);
            }
            let (hits, ..) = self.find(path, own, name, |m| m.method.is_none());
            if !hits.is_empty() {
                return self.held(hits);
            }
            open = !closed || !outside.is_empty();
        }
        // An extension method of the tree.
        let extensions = self.tree.extensions.get(name);
        let mut with_this = vec![on.clone()];
        with_this.extend(args.iter().cloned());
        if extensions.is_some_and(|e| e.len() > MAX_CANDIDATES) {
            return Target::Unknown;
        }
        let mut hits = Vec::new();
        for at in extensions.into_iter().flatten() {
            let m = self.tree.member(*at);
            let Some(method) = &m.method else { continue };
            if !takes(m, type_args, with_this.len()) || !method.extension {
                continue;
            }
            match self.fits((at.0, m.owner), &method.params[0], on) {
                Some(true) => hits.push((*at, none())),
                Some(false) => {}
                None => return Target::Unknown,
            }
        }
        if !hits.is_empty() {
            return self.candidates(hits, 1, type_args, &with_this);
        }
        let each = self.element(on);
        let own = std_member(on, name).is_some();
        if !own
            && !matches!(each, Ty::Unknown)
            && let Some((_, g)) = std_types::CS_SEQUENCE_METHODS
                .iter()
                .find(|(n, _)| *n == name)
        {
            return Target::Sequence(on.clone(), each, *g, type_args.to_vec().into());
        }
        if open || matches!(on, Ty::Tree(..)) {
            return Target::Unknown;
        }
        let nothing_ours =
            plain(on) && type_args.iter().all(plain) && args.iter().all(plain);
        Target::Out(on.clone(), name.to_string(), nothing_ours)
    }

    /// Whether a value of type `ty` can be what an extension method
    /// extends; `None` when that is not known.
    fn fits(&mut self, at: At, param: &'a CsType, ty: &Ty) -> Option<bool> {
        let to = match param {
            CsType::OfMethod(_) => return Some(true),
            CsType::Unknown => return None,
            _ => self.written(at, param, &none(), &[]),
        };
        match (&to, ty) {
            (Ty::Tree(a, ..), Ty::Tree(b, ..)) => {
                Some(a == b || self.tree.types.ancestors(b).contains(&&**a))
            }
            (Ty::Out(a, _), Ty::Out(b, _)) if a == b => Some(true),
            (Ty::Out(a, x), _) if a.starts_with("IEnumerable") && x.len() == 1 => {
                Some(self.element(ty) != Ty::Unknown)
            }
            (Ty::Array(_), Ty::Array(_)) => Some(true),
            (Ty::Enum(a), Ty::Enum(b)) => Some(a == b),
            (Ty::Unknown, _) => None,
            // An interface or base of a type outside the tree.
            (Ty::Out(..), Ty::Out(..) | Ty::Tree(..)) => None,
            _ => Some(false),
        }
    }

    fn candidates(
        &mut self,
        hits: Vec<(At, Args)>,
        shift: usize,
        type_args: &[Ty],
        args: &[Ty],
    ) -> Target {
        if hits.len() > MAX_CANDIDATES {
            return Target::Unknown;
        }
        let mut out = Vec::new();
        for (at, class) in hits {
            let m = self.tree.member(at);
            let Some(method) = &m.method else { continue };
            let n = method.type_params as usize;
            let mut c = Candidate {
                at,
                class,
                own: match type_args.is_empty() {
                    true => vec![None; n],
                    false => type_args.iter().cloned().map(Some).collect(),
                },
                torn: vec![false; n],
                shift: 0,
            };
            if type_args.is_empty() && n > 0 {
                for (i, a) in args.iter().enumerate() {
                    if let Some(p) = self.param(&c, i) {
                        self.infer(&mut c, p, a);
                    }
                }
            }
            c.shift = shift;
            out.push(c);
        }
        Target::Tree(out)
    }

    /// The type of the parameter an argument is for.
    fn param(&self, c: &Candidate, arg: usize) -> Option<&'a CsType> {
        let m = self.tree.member(c.at).method.as_ref()?;
        let i = arg + c.shift;
        match (m.variadic, m.params.last()) {
            (true, Some(CsType::Array(of))) if i + 1 >= m.params.len() => Some(of),
            _ => m.params.get(i),
        }
    }

    /// `ty` with what a candidate's type parameters are.
    fn put_in(&mut self, c: &Candidate, ty: &'a CsType) -> Ty {
        let own: Vec<Ty> = c
            .own
            .iter()
            .zip(&c.torn)
            .map(|(t, torn)| match t {
                Some(t) if !torn => t.clone(),
                _ => Ty::Unknown,
            })
            .collect();
        let owner = self.tree.member(c.at).owner;
        self.written((c.at.0, owner), ty, &c.class, &own)
    }

    /// Reads a candidate's type parameters off a parameter's type and what
    /// is passed for it.
    fn infer(&mut self, c: &mut Candidate, param: &'a CsType, ty: &Ty) {
        match (param, ty) {
            (_, Ty::Null) => {}
            (CsType::OfMethod(i), ty) => {
                let i = *i as usize;
                let Some(slot) = c.own.get_mut(i) else { return };
                match slot {
                    _ if *ty == Ty::Unknown => c.torn[i] = true,
                    Some(t) if t != ty => c.torn[i] = true,
                    Some(_) => {}
                    None => *slot = Some(ty.clone()),
                }
            }
            (CsType::Array(p), Ty::Array(t)) => self.infer(c, p, t),
            (CsType::Tuple(ps), Ty::Tuple(ts)) => {
                for ((_, p), (_, t)) in ps.iter().zip(ts.iter()) {
                    self.infer(c, p, t);
                }
            }
            (CsType::Named(name, ps), ty) if !ps.is_empty() => {
                let owner = self.tree.member(c.at).owner;
                let args = match (self.named((c.at.0, owner), name), ty) {
                    (Ty::Tree(to, ..), Ty::Tree(path, _, args)) => {
                        self.as_base(&to, path, args)
                    }
                    (Ty::Out(to, _), Ty::Out(of, args)) if to == *of => {
                        Some(args.clone())
                    }
                    (Ty::Out(to, _), ty)
                        if ps.len() == 1
                            && std_types::CS_ELEMENTS
                                .iter()
                                .any(|(n, k, _)| *n == &*to && *k == 1) =>
                    {
                        match self.element(ty) {
                            Ty::Unknown => None,
                            t => Some([t].into()),
                        }
                    }
                    _ => None,
                };
                if let Some(args) = args.filter(|a| a.len() == ps.len()) {
                    for (p, t) in ps.iter().zip(args.iter()) {
                        self.infer(c, p, t);
                    }
                }
            }
            _ => {}
        }
    }

    /// The arguments `path<args>` gives its base `to`.
    fn as_base(&mut self, to: &str, path: &Arc<str>, args: &Args) -> Option<Args> {
        let mut next = vec![(path.clone(), args.clone())];
        let mut seen = HashSet::new();
        while let Some((path, args)) = next.pop() {
            if &*path == to {
                return Some(args);
            }
            if seen.len() >= MAX_BASES || !seen.insert(path.clone()) {
                continue;
            }
            next.extend(self.bases_of(&path, &args).into_iter().filter_map(
                |b| match b {
                    Ty::Tree(p, _, a) => Some((p, a)),
                    _ => None,
                },
            ));
        }
        None
    }

    fn bases_of(&mut self, path: &Arc<str>, args: &Args) -> Vec<Ty> {
        let tree = self.tree;
        let decls = tree.info.get(path).map_or(&[][..], |i| &i.decls);
        let mut out = Vec::new();
        for at in decls {
            let d = tree.decl(*at);
            if d.params.len() == args.len() {
                out.extend(d.bases.iter().map(|b| self.base(*at, b, args)));
            }
        }
        out
    }

    /// The type of a lambda's parameter, by the delegate it is passed as.
    fn lambda_param(&mut self, c: Candidate, arg: usize, i: usize) -> Ty {
        match self.param(&c, arg).and_then(|p| delegate(p)) {
            Some((name, ps)) => {
                let n = ps.len() - usize::from(name == "Func");
                match ps.get(i).filter(|_| i < n) {
                    Some(p) => self.put_in(&c, p),
                    None => Ty::Unknown,
                }
            }
            None => Ty::Unknown,
        }
    }

    /// What every candidate gives, when that is one type.
    fn agreed(
        &mut self,
        cands: Vec<Candidate>,
        mut of: impl FnMut(&mut Self, Candidate) -> Ty,
    ) -> Ty {
        let mut out: Option<Ty> = None;
        for c in cands {
            let ty = of(self, c);
            if out.as_ref().is_some_and(|o| *o != ty) {
                return Ty::Unknown;
            }
            out = Some(ty);
        }
        out.unwrap_or(Ty::Unknown)
    }

    fn result(&mut self, target: Target, lambdas: &[(usize, Ty)]) -> Ty {
        let lambda = |i: usize| {
            let l = lambdas.iter().find(|(at, _)| *at == i);
            l.map_or(Ty::Unknown, |(_, t)| t.clone())
        };
        match target {
            Target::Unknown => Ty::Unknown,
            Target::Held(t) => invoked(&t),
            Target::Tree(cands) => self.agreed(cands, |ev, mut c| {
                for (i, t) in lambdas {
                    if let Some(("Func", ps)) = ev.param(&c, *i).and_then(|p| delegate(p))
                        && let Some(p) = ps.last()
                    {
                        ev.infer(&mut c, p, t);
                    }
                }
                let ty = &ev.tree.member(c.at).ty;
                ev.put_in(&c, ty)
            }),
            Target::Sequence(on, each, g, type_args) => match g {
                CsGives::Mapped => match lambda(0) {
                    Ty::Unknown => Ty::Unknown,
                    t => out_of("IEnumerable", [t]),
                },
                CsGives::Flattened => match self.element(&lambda(0)) {
                    Ty::Unknown => Ty::Unknown,
                    t => out_of("IEnumerable", [t]),
                },
                CsGives::Named => match &*type_args {
                    [t] => out_of("IEnumerable", [t.clone()]),
                    _ => Ty::Unknown,
                },
                CsGives::Grouped if lambdas.len() == 1 => {
                    out_of("IEnumerable", [out_of("IGrouping", [lambda(0), each])])
                }
                CsGives::Keyed if lambdas.len() == 1 => {
                    out_of("Dictionary", [lambda(0), each])
                }
                CsGives::Keyed => out_of("Dictionary", [lambda(0), lambda(1)]),
                g => gives(g, &on, &[each].into()),
            },
            Target::Out(on, name, nothing_ours) => match std_member(&on, &name) {
                Some(t) => t,
                None if nothing_ours && lambdas.is_empty() => Ty::Out("".into(), none()),
                None => Ty::Unknown,
            },
        }
    }

    /// What `foreach` over a value gives.
    fn element(&mut self, on: &Ty) -> Ty {
        match on {
            Ty::Array(t) => (**t).clone(),
            Ty::Out(name, args) => match given(std_types::CS_ELEMENTS, name, args) {
                Some(g) => gives(g, on, args),
                None => Ty::Unknown,
            },
            Ty::Tree(path, _, args) => {
                let mut next = vec![(path.clone(), args.clone())];
                let mut seen = HashSet::new();
                while let Some((path, args)) = next.pop() {
                    if seen.len() >= MAX_BASES || !seen.insert(path.clone()) {
                        continue;
                    }
                    for b in self.bases_of(&path, &args) {
                        match b {
                            Ty::Tree(p, _, a) => next.push((p, a)),
                            Ty::Out(name, args) => {
                                if let Some(g) =
                                    given(std_types::CS_ELEMENTS, &name, &args)
                                {
                                    return gives(g, &Ty::Unknown, &args);
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Ty::Unknown
            }
            _ => Ty::Unknown,
        }
    }

    fn indexed(&mut self, on: &Ty) -> Ty {
        let of = |t: &Ty| match t {
            Ty::Array(t) => Some((**t).clone()),
            Ty::Out(name, args) => match given(std_types::CS_ELEMENTS, name, args)? {
                CsGives::Pair => args.get(1).cloned(),
                CsGives::Arg(i) => args.get(i).cloned(),
                _ => None,
            },
            _ => None,
        };
        let Ty::Tree(path, _, args) = on else {
            return of(on).unwrap_or(Ty::Unknown);
        };
        let (hits, _, outside) = self.find(path, args, "[]", |_| true);
        match hits.is_empty() {
            false => self.types_of(hits),
            true => outside.iter().find_map(of).unwrap_or(Ty::Unknown),
        }
    }
}

/// Whether a call of so many arguments can be to a method.
fn takes(m: &CsMember, type_args: &[Ty], args: usize) -> bool {
    m.method.as_ref().is_some_and(|m: &CsMethod| {
        (m.required as usize) <= args
            && (args <= m.params.len() || m.variadic)
            && (type_args.is_empty() || type_args.len() == m.type_params as usize)
    })
}

/// `Func<…>`, `Action<…>`, `Predicate<…>` or an expression of one.
fn delegate(ty: &CsType) -> Option<(&str, &[CsType])> {
    let CsType::Named(name, args) = ty else {
        return None;
    };
    match name.rsplit('.').next()? {
        "Expression" => delegate(args.first()?),
        n @ ("Func" | "Action" | "Predicate") if !args.is_empty() => Some((n, args)),
        _ => None,
    }
}

fn invoked(ty: &Ty) -> Ty {
    match ty {
        Ty::Function(t) => (**t).clone(),
        Ty::Out(name, args) if &**name == "Func" => {
            args.last().cloned().unwrap_or(Ty::Unknown)
        }
        _ => Ty::Unknown,
    }
}

/// What the base library says a member of a type gives.
fn std_member(on: &Ty, name: &str) -> Option<Ty> {
    let Ty::Out(ty, args) = on else {
        return None;
    };
    if &**ty == "Func" && name == "Invoke" {
        return Some(invoked(on));
    }
    let dictionary = || {
        given(std_types::CS_ELEMENTS, ty, args).filter(|g| *g == CsGives::Pair)?;
        let mut of = std_types::CS_DICTIONARY_MEMBERS.iter();
        of.find(|(n, _)| *n == name).map(|(_, g)| *g)
    };
    std_types::CS_MEMBERS
        .iter()
        .find(|(t, k, m, _)| *t == &**ty && *k == args.len() && *m == name)
        .map(|(.., g)| *g)
        .or_else(dictionary)
        .map(|g| gives(g, on, args))
}
