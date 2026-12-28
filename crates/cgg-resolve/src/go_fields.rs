//! Go receivers whose type the source writes elsewhere: `s.db.Get()`,
//! `x := s.db; x.Get()`, `s.c.Copy().Run()`, `s.items[i].Run()`.
//!
//! Go is statically typed, and the type of a field or of a result is
//! written once, where it is declared. [`GoTypes`] indexes every package of
//! the run once (its structs' fields and embedded types, its methods, the
//! result types, its variables), so a call through a chain of fields, calls
//! and elements binds to the one method the compiler would pick, wherever
//! that is declared. The chains, and what each local holds, are the
//! plugin's (`FileFacts::go`, `cgg_lang::go_values`).
//!
//! The head of the chain (`s`) is typed by the ordinary propagation
//! ([`crate::type_hints`]): [`open`] adds a probe reference for it,
//! [`settle`] reads the answer, follows the fields and takes the probes
//! away. A chain that cannot be followed to its end keeps the reading it
//! had. What is found goes on [`FileFacts::ns_calls`] (a method of the
//! tree) or [`FileFacts::dep_receivers`] (a dependency's type). The
//! functions written into struct fields ([`FileFacts::field_values`]) are
//! read the same way.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use cgg_core::{
    FieldValue, FileFacts, GoExpr, GoGeneric, GoHanded, GoHead, GoHeld, GoSlot, GoStep,
    GoType, GoValue, NsCall, RefRecord, ids::FileId,
};

use crate::modules::{go_import_names, go_result_type};
use crate::spans::SpanIndex;
use crate::type_hints::{enclosing_def, is_plain_ident};

/// Where a definition starts.
type At = (FileId, u32);
/// A name, the function it is read in, and its binding's declaration and
/// scope start.
type ProbeKey = (String, Option<u32>, Option<(u32, u32)>);

/// Levels of embedding searched for a promoted member.
const EMBED_DEPTH: usize = 6;
/// Copies and aliases followed one after another.
const HOPS: usize = 8;
/// Calls of generic functions followed, one an argument of another.
const ARG_DEPTH: usize = 3;
/// Steps followed from one head.
const MAX_STEPS: usize = 64;
/// The name of a probe reference; no Go call has it.
const PROBE: &str = "\u{0}go-field";

/// A type as written, and the file whose imports it is written in.
type Written = (Arc<GoType>, FileId);
/// A type's name as written, and the same.
type Name = (String, FileId);
/// What the type parameters of a generic type or function stand for, by
/// position: `None` for one that is not known, empty when none is.
type Env = Arc<Vec<Option<Ty>>>;

#[derive(Debug, Default)]
struct Decl {
    /// Field → type. `None` when two declarations disagree (build tags).
    fields: HashMap<String, Option<Written>>,
    embeds: Vec<Embed>,
    alias: Option<Name>,
    /// `X` of `type A X`, for one that is no struct: `A` has the fields
    /// and elements of `X`, and none of its methods.
    underlying: Option<Written>,
    /// What each type parameter's constraint says of a value of it.
    constraints: Option<Written>,
}

/// A type a declaration embeds.
#[derive(Debug)]
struct Embed {
    text: String,
    file: FileId,
    /// `B[X]`, when it is given type arguments.
    given: Option<Arc<GoType>>,
}

#[derive(Debug, Default)]
struct Package {
    /// The package clause: the qualified names' prefix.
    name: String,
    dir: String,
    types: HashMap<String, Decl>,
    /// Type → method → where it is declared (several under build tags).
    methods: HashMap<String, HashMap<String, Vec<At>>>,
    /// Function → its declarations.
    functions: HashMap<String, Vec<At>>,
    /// Package-level variable → its type; `None` when several disagree.
    vars: HashMap<String, Option<(Var, FileId)>>,
}

/// What a package-level variable's declaration says of its type.
#[derive(Debug, PartialEq, Eq)]
enum Var {
    /// `T`, or the call it is made by (`F()`).
    Text(String),
    Written(Arc<GoType>),
    /// `F[X]()`.
    Made(GoExpr),
}

/// Every Go package of the run.
#[derive(Debug, Default)]
pub struct GoTypes {
    packages: Vec<Package>,
    package_of: HashMap<FileId, usize>,
    /// Import path (from `go.mod`) → its packages.
    by_path: HashMap<String, Vec<usize>>,
    /// A directory's last segment → `(segments, package)`.
    by_dir: HashMap<String, Vec<(Vec<String>, usize)>>,
    /// The `go.mod` module paths of the tree.
    modules: HashSet<String>,
    /// The result types of a function or method that says any.
    results: HashMap<At, Arc<GoType>>,
    /// The generic functions.
    generics: HashMap<At, GoGeneric>,
    /// Every method name of the tree.
    method_names: HashSet<String>,
    /// File → its imports: `(path, alias)`, and whether a `go.mod` covers
    /// the file.
    imports: HashMap<FileId, (Vec<(String, String)>, bool)>,
}

/// What a type expression names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    /// A named type of a package of the tree, and its type arguments.
    Tree(usize, String, Env),
    /// A dependency's type: import path, and the type's name (empty when
    /// only its origin is known: a field of another dependency's type).
    Dep(String, String, Inner, Env),
    /// A type written out: a slice, a function, an anonymous struct; and
    /// what the type parameters it names stand for.
    Open(Arc<GoType>, FileId, Env),
}

/// Whether what a dependency's value holds is the dependency's too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inner {
    Own,
    /// Its members are; its elements may be anything's (`lo.Filter(xs, f)`
    /// gives a slice of what `xs` has).
    Members,
    /// `atomic.Pointer[T]`: `Load` gives a `T`.
    Unknown,
}

/// A member of a type, found the way Go selects it.
enum Member {
    /// A method: the declaring type, and its declarations. `certain`
    /// unless an embedded type cgg cannot see may hide it.
    Method {
        package: usize,
        owner: String,
        defs: Vec<At>,
        certain: bool,
        env: Env,
    },
    /// A field of this type.
    Field(Written, Env),
    /// Not the tree's: promoted from a dependency's embedded type.
    Dep(String),
}

/// A type another embeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Embedded {
    /// `<import path>.<Type>`, or `<package>.<Type>` for a package of the
    /// tree no `go.mod` gives a path.
    pub(crate) path: String,
    /// The file declaring it, or, outside the tree, the one embedding it.
    pub(crate) file: FileId,
}

/// A named type of the tree and its type arguments.
type Shape = (usize, String, Env);

/// What an import path names.
enum Import {
    Tree(Vec<usize>),
    Dep(String),
}

impl GoTypes {
    pub fn build(all_facts: &[FileFacts]) -> Self {
        let mut out = GoTypes::default();
        let mut keys: HashMap<(String, &str), usize> = HashMap::new();
        for f in all_facts.iter().filter(|f| f.language == "go") {
            let Some(clause) = f.imports.iter().find(|r| r.kind == "package-root") else {
                continue;
            };
            let path = f.path_in_tree().replace('\\', "/");
            let dir = path.rsplit_once('/').map_or("", |(d, _)| d).to_string();
            let p = *keys
                .entry((dir.clone(), clause.path.as_str()))
                .or_insert_with(|| {
                    let segs: Vec<String> = dir
                        .split('/')
                        .filter(|s| !s.is_empty() && *s != ".")
                        .map(str::to_string)
                        .collect();
                    let i = out.packages.len();
                    out.packages.push(Package {
                        name: clause.path.clone(),
                        dir: dir.clone(),
                        ..Package::default()
                    });
                    // `package x_test` is never what an import reaches.
                    if !clause.path.ends_with("_test")
                        && let Some(last) = segs.last()
                    {
                        out.by_dir.entry(last.clone()).or_default().push((segs, i));
                    }
                    i
                });
            out.package_of.insert(f.file, p);
            out.modules.extend(f.packages.iter().cloned());
            let mut imports = Vec::new();
            for i in &f.imports {
                match i.kind.as_str() {
                    "package-path" if !clause.path.ends_with("_test") => {
                        let slot = out.by_path.entry(i.alias.clone()).or_default();
                        if !slot.contains(&p) {
                            slot.push(p);
                        }
                    }
                    "import" => {
                        imports.push((
                            i.path.trim().to_string(),
                            i.alias.trim().to_string(),
                        ));
                    }
                    _ => {}
                }
            }
            out.imports
                .insert(f.file, (imports, !f.packages.is_empty()));
            out.packages[p].add(f);
            if let Some(go) = &f.go {
                let generics = go.generics.iter();
                out.generics
                    .extend(generics.map(|(at, g)| ((f.file, *at), g.clone())));
            }
            match &f.go {
                Some(go) => {
                    out.results.extend(go.results.iter().map(|(at, rs)| {
                        ((f.file, *at), Arc::new(GoType::Func(rs.clone())))
                    }))
                }
                None => out.results.extend(f.definitions.iter().filter_map(|d| {
                    let first = GoType::Named(go_result_type(&d.signature_hint)?);
                    let ty = Arc::new(GoType::Func(vec![first]));
                    Some(((f.file, d.start_byte), ty))
                })),
            }
        }
        let methods = out.packages.iter().flat_map(|p| p.methods.values());
        out.method_names = methods.flat_map(|m| m.keys().cloned()).collect();
        out
    }

    fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// The package `path` names, seen from a file `in_module` or not: as
    /// `modules::ModuleIndex::go_files` reads an import.
    fn import(&self, path: &str, in_module: bool) -> Import {
        if let Some(p) = self.by_path.get(path) {
            return Import::Tree(p.clone());
        }
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        let ending = |want: &[&str]| -> Vec<usize> {
            want.last()
                .and_then(|l| self.by_dir.get(*l))
                .into_iter()
                .flatten()
                .filter(|(dir, _)| {
                    dir.len() >= want.len()
                        && dir[dir.len() - want.len()..].iter().eq(want.iter())
                })
                .map(|(_, p)| *p)
                .collect()
        };
        let own = |m: &String| {
            path.strip_prefix(m.as_str())
                .is_some_and(|r| r.is_empty() || r.starts_with('/'))
        };
        if in_module && !self.modules.iter().any(own) {
            let mut vendored = vec!["vendor"];
            vendored.extend(&segs);
            let found = ending(&vendored);
            return if found.is_empty() {
                Import::Dep(path.to_string())
            } else {
                Import::Tree(found)
            };
        }
        for k in 0..segs.len() {
            let found = ending(&segs[k..]);
            if !found.is_empty() {
                return Import::Tree(found);
            }
        }
        if in_module {
            Import::Tree(Vec::new())
        } else {
            Import::Dep(path.to_string())
        }
    }

    /// The package the name `q` binds in `file`.
    fn qualifier(&self, file: FileId, q: &str) -> Option<Import> {
        let (imports, in_module) = self.imports.get(&file)?;
        if let Some((path, _)) = imports
            .iter()
            .find(|(path, alias)| go_import_names(path, alias).iter().any(|n| n == q))
        {
            return Some(self.import(path, *in_module));
        }
        // A package whose clause is not its directory's name.
        imports
            .iter()
            .filter(|(_, alias)| alias.is_empty())
            .find_map(|(path, _)| match self.import(path, *in_module) {
                Import::Tree(ps) if ps.iter().any(|p| self.packages[*p].name == q) => {
                    Some(Import::Tree(ps))
                }
                _ => None,
            })
    }

    /// The one package of `ps` for which `has` holds.
    fn sole(&self, ps: &[usize], has: impl Fn(&Package) -> bool) -> Option<usize> {
        let mut found = ps.iter().copied().filter(|p| has(&self.packages[*p]));
        let one = found.next()?;
        found.next().is_none().then_some(one)
    }

    /// What `text` names in `file`: `T`, `pkg.T`, or the first result of
    /// `f()` or `pkg.F()`.
    fn read(&self, text: &str, file: FileId) -> Option<Ty> {
        let Some(f) = text.strip_suffix("()") else {
            return self.named(text, file, Env::default());
        };
        let function = match f.split_once('.') {
            None => self.function(&[*self.package_of.get(&file)?], f)?,
            Some((q, f)) => match self.qualifier(file, q)? {
                Import::Tree(ps) => self.function(&ps, f)?,
                Import::Dep(path) => return dep_function(path),
            },
        };
        self.step(function, &GoStep::Call(0), file)
    }

    /// The type `text` (`T`, `pkg.T`) names in `file`, given `env`.
    fn named(&self, text: &str, file: FileId, env: Env) -> Option<Ty> {
        let mut text = text.to_string();
        let mut file = file;
        let mut env = env;
        for _ in 0..HOPS {
            let (scope, name) = match text.split_once('.') {
                None => (vec![*self.package_of.get(&file)?], text.as_str()),
                Some((q, name)) => match self.qualifier(file, q)? {
                    Import::Tree(ps) => (ps, name),
                    Import::Dep(path) => {
                        let inner = if env.is_empty() {
                            Inner::Own
                        } else {
                            Inner::Unknown
                        };
                        return Some(Ty::Dep(path, name.to_string(), inner, env));
                    }
                },
            };
            let p = self.sole(&scope, |p| p.declares(name))?;
            let decl = self.packages[p].types.get(name);
            let Some((to, at)) = decl.and_then(|d| d.alias.as_ref()) else {
                return Some(Ty::Tree(p, name.to_string(), env));
            };
            // `type A = B[X]`.
            if let Some((ty, at)) = decl.and_then(|d| d.underlying.as_ref())
                && let GoType::Inst(_, args) = &**ty
            {
                env = self.given(args, *at, &env);
            }
            (text, file) = (to.clone(), *at);
        }
        None
    }

    /// The types `args` of a list of type arguments `file` writes.
    fn given(&self, args: &[GoType], file: FileId, env: &Env) -> Env {
        Arc::new(args.iter().map(|a| self.typed(a, file, env)).collect())
    }

    /// Whether a type `file` writes names one of the tree, or one that
    /// cannot be told.
    fn may_be_ours(&self, ty: &GoType, file: FileId) -> bool {
        match ty {
            GoType::Named(n) => {
                !matches!(self.named(n, file, Env::default()), Some(Ty::Dep(..)))
            }
            GoType::Inst(n, args) => {
                self.may_be_ours(&GoType::Named(n.clone()), file)
                    || args.iter().any(|a| self.may_be_ours(a, file))
            }
            GoType::Param(_) | GoType::Own(..) => true,
            GoType::List(e) | GoType::Chan(e) => self.may_be_ours(e, file),
            GoType::Map(kv) => {
                self.may_be_ours(&kv.0, file) || self.may_be_ours(&kv.1, file)
            }
            GoType::Func(tys) => tys.iter().any(|t| self.may_be_ours(t, file)),
            GoType::Struct(fields) => {
                fields.iter().any(|(_, t)| self.may_be_ours(t, file))
            }
            GoType::Interface | GoType::Unknown => false,
        }
    }

    /// A type as `file` writes it.
    fn written(&self, ty: &Arc<GoType>, file: FileId, env: &Env) -> Option<Ty> {
        match &**ty {
            GoType::Named(..)
            | GoType::Inst(..)
            | GoType::Param(_)
            | GoType::Own(..)
            | GoType::Unknown => self.typed(ty, file, env),
            _ => Some(Ty::Open(ty.clone(), file, env.clone())),
        }
    }

    fn typed(&self, ty: &GoType, file: FileId, env: &Env) -> Option<Ty> {
        match ty {
            GoType::Named(n) => self.named(n, file, Env::default()),
            GoType::Inst(n, args) => {
                match self.named(n, file, self.given(args, file, env))? {
                    // Given none of the tree's types, all it has is its own.
                    Ty::Dep(path, name, _, env)
                        if !args.iter().any(|a| self.may_be_ours(a, file)) =>
                    {
                        Some(Ty::Dep(path, name, Inner::Own, env))
                    }
                    ty => Some(ty),
                }
            }
            GoType::Param(i) => env.get(*i as usize)?.clone(),
            GoType::Own(t, i) => {
                let pkg = &self.packages[*self.package_of.get(&file)?];
                let (list, file) = pkg.types.get(t)?.constraints.as_ref()?;
                let GoType::Func(list) = &**list else {
                    return None;
                };
                match list.get(*i as usize)? {
                    GoType::Own(..) => None,
                    ty => self.typed(ty, *file, &Env::default()),
                }
            }
            GoType::Unknown => None,
            ty => Some(Ty::Open(Arc::new(ty.clone()), file, env.clone())),
        }
    }

    /// The function `name` of one of the packages, as its results.
    fn function(&self, ps: &[usize], name: &str) -> Option<Ty> {
        let p = self.sole(ps, |p| p.functions.contains_key(name))?;
        self.results_of(self.packages[p].functions.get(name)?, &Env::default())
    }

    /// The type of the variable `name` of one of the packages.
    fn var(&self, ps: &[usize], name: &str) -> Option<Ty> {
        let p = self.sole(ps, |p| p.vars.contains_key(name))?;
        match self.packages[p].vars.get(name)?.as_ref()? {
            (Var::Text(text), file) => self.read(text, *file),
            (Var::Written(ty), file) => self.written(ty, *file, &Env::default()),
            (Var::Made(e), file) => {
                let GoHead::Name(name) = &e.head else {
                    return None;
                };
                let (f, steps) = match self.qualifier(*file, name) {
                    None => {
                        let own = *self.package_of.get(file)?;
                        (self.function(&[own], name)?, &e.steps[..])
                    }
                    Some(Import::Tree(ps)) => match e.steps.split_first()? {
                        (GoStep::Field(f), steps) => (self.function(&ps, f)?, steps),
                        _ => return None,
                    },
                    Some(Import::Dep(path)) => {
                        let ours = e.steps.iter().any(|s| match s {
                            GoStep::Inst(args) => {
                                args.iter().any(|a| self.may_be_ours(a, *file))
                            }
                            _ => false,
                        });
                        return dep_function(path).filter(|_| !ours);
                    }
                };
                self.walk(f, steps, *file)
            }
        }
    }

    /// What the declarations of one function (several under build tags)
    /// agree it returns.
    fn results_of(&self, defs: &[At], env: &Env) -> Option<Ty> {
        let first = self.results.get(defs.first()?)?;
        defs[1..]
            .iter()
            .all(|d| self.results.get(d) == Some(first))
            .then(|| Ty::Open(first.clone(), defs[0].0, env.clone()))
    }

    /// The type under a named one, through `type A B; type B []T`.
    fn underlying(&self, mut p: usize, mut t: String, mut env: Env) -> Option<Ty> {
        for _ in 0..HOPS {
            let (ty, file) = self.packages[p].types.get(&t)?.underlying.as_ref()?;
            match self.written(ty, *file, &env)? {
                Ty::Tree(np, nt, given) => (p, t, env) = (np, nt, given),
                ty => return Some(ty),
            }
        }
        None
    }

    /// The type whose declaration gives `t` its fields and embedded types:
    /// itself, or `B` of `type A B`. A dependency's is its path.
    fn shape(&self, p: usize, t: &str, env: &Env) -> Result<Shape, String> {
        let mut at = (p, t.to_string(), env.clone());
        for _ in 0..HOPS {
            let under = self.packages[at.0].types.get(&at.1);
            let Some((ty, file)) = under.and_then(|d| d.underlying.as_ref()) else {
                break;
            };
            match self.written(ty, *file, &at.2) {
                Some(Ty::Tree(p, t, env)) => at = (p, t, env),
                Some(Ty::Dep(path, ..)) => return Err(path),
                _ => break,
            }
        }
        Ok(at)
    }

    /// What `step`, written in `at`, gives of a value of type `ty`.
    fn step(&self, ty: Ty, step: &GoStep, at: FileId) -> Option<Ty> {
        // Arguments tell nothing of a function that is not generic.
        if matches!(step, GoStep::Infer(_)) {
            return Some(ty);
        }
        let (ty, file, env) = match ty {
            Ty::Dep(path, name, inner, env) => {
                if let Some(i) = std_element(&path, &name, step) {
                    return env.get(i)?.clone();
                }
                let own = match step {
                    GoStep::Field(_) | GoStep::Call(_) => inner != Inner::Unknown,
                    _ => inner == Inner::Own,
                };
                // `p.Load` of an `atomic.Pointer[T]`, then its call.
                if let GoStep::Field(f) = step
                    && std_element(&path, &format!("{name}.{f}"), &GoStep::Call(0))
                        .is_some()
                {
                    return Some(Ty::Dep(path, format!("{name}.{f}"), inner, env));
                }
                return own.then(|| Ty::Dep(path, String::new(), inner, Env::default()));
            }
            Ty::Tree(p, t, env) => match step {
                GoStep::Field(f) => {
                    return match self.member(p, &t, &env, f)? {
                        Member::Field((ty, file), env) => self.written(&ty, file, &env),
                        Member::Dep(path) => Some(Ty::Dep(
                            path,
                            String::new(),
                            Inner::Members,
                            Env::default(),
                        )),
                        Member::Method { defs, env, .. } => self.results_of(&defs, &env),
                    };
                }
                _ => match self.underlying(p, t, env)? {
                    Ty::Open(ty, file, env) => (ty, file, env),
                    ty => return self.step(ty, step, at),
                },
            },
            Ty::Open(ty, file, env) => (ty, file, env),
        };
        let part = match (&*ty, step) {
            (GoType::Struct(fields), GoStep::Field(f)) => {
                match fields.iter().find(|(n, _)| n == f) {
                    Some((_, t)) => t,
                    None => {
                        return self.step(
                            self.promoting(fields, file, &env, f)?,
                            step,
                            at,
                        );
                    }
                }
            }
            (GoType::Func(results), GoStep::Call(i)) => results.get(*i as usize)?,
            // `f[int](x)`: an instantiation.
            (GoType::Func(_), GoStep::Inst(args)) => {
                let env = self.given(args, at, &Env::default());
                return Some(Ty::Open(ty, file, env));
            }
            (GoType::Func(_), GoStep::Index) => return Some(Ty::Open(ty, file, env)),
            (GoType::List(e), GoStep::Index | GoStep::Inst(_) | GoStep::RangeSecond) => e,
            (GoType::Map(kv), GoStep::Index | GoStep::Inst(_) | GoStep::RangeSecond) => {
                &kv.1
            }
            (GoType::Map(kv), GoStep::RangeFirst) => &kv.0,
            (GoType::Chan(e), GoStep::Receive | GoStep::RangeFirst) => e,
            _ => return None,
        };
        self.typed(part, file, &env)
    }

    /// Reads, off the type `ty` of an argument, what the type parameters
    /// that the parameter type `want` (of `file`) names stand for. Two
    /// arguments that disagree leave one unknown.
    fn infer(
        &self,
        want: &GoType,
        ty: &Ty,
        file: FileId,
        depth: usize,
        found: &mut [Vec<Ty>],
    ) {
        if depth > HOPS {
            return;
        }
        let one = |step: GoStep| self.step(ty.clone(), &step, file);
        let shape = match ty {
            Ty::Tree(p, t, env) if !matches!(want, GoType::Inst(..)) => {
                self.underlying(*p, t.clone(), env.clone())
            }
            _ => None,
        };
        let open = match shape.as_ref().unwrap_or(ty) {
            Ty::Open(ty, ..) => Some(&**ty),
            _ => None,
        };
        match (want, open) {
            (GoType::Param(i), _) => {
                if let Some(slot) = found.get_mut(*i as usize) {
                    slot.push(ty.clone());
                }
            }
            (GoType::List(e), Some(GoType::List(_))) => {
                if let Some(ty) = one(GoStep::Index) {
                    self.infer(e, &ty, file, depth + 1, found);
                }
            }
            (GoType::Chan(e), Some(GoType::Chan(_))) => {
                if let Some(ty) = one(GoStep::Receive) {
                    self.infer(e, &ty, file, depth + 1, found);
                }
            }
            (GoType::Map(kv), Some(GoType::Map(_))) => {
                for (want, step) in
                    [(&kv.0, GoStep::RangeFirst), (&kv.1, GoStep::RangeSecond)]
                {
                    if let Some(ty) = one(step) {
                        self.infer(want, &ty, file, depth + 1, found);
                    }
                }
            }
            (GoType::Func(results), Some(GoType::Func(_))) => {
                for (i, want) in results.iter().enumerate() {
                    if let Some(ty) = one(GoStep::Call(i as u32)) {
                        self.infer(want, &ty, file, depth + 1, found);
                    }
                }
            }
            (GoType::Inst(n, args), _) => {
                let (of, env) = match (self.named(n, file, Env::default()), ty) {
                    (Some(Ty::Tree(p, t, _)), Ty::Tree(q, u, env)) => {
                        ((p, &t) == (*q, u), env)
                    }
                    (Some(Ty::Dep(p, t, ..)), Ty::Dep(q, u, _, env)) => {
                        ((&p, &t) == (q, u), env)
                    }
                    _ => return,
                };
                for (want, ty) in args.iter().zip(env.iter()).filter(|_| of) {
                    if let Some(ty) = ty {
                        self.infer(want, ty, file, depth + 1, found);
                    }
                }
            }
            _ => {}
        }
    }

    /// The one embedded type of a struct written out that has `name`.
    fn promoting(
        &self,
        fields: &[(String, GoType)],
        file: FileId,
        env: &Env,
        name: &str,
    ) -> Option<Ty> {
        let embedded = fields.iter().filter_map(|(field, ty)| {
            let (GoType::Named(n) | GoType::Inst(n, _)) = ty else {
                return None;
            };
            (n.rsplit('.').next() == Some(field.as_str()))
                .then(|| self.typed(ty, file, env))
                .flatten()
        });
        let mut has = embedded.filter(|ty| match ty {
            Ty::Tree(p, t, env) => self.member(*p, t, env, name).is_some(),
            _ => true,
        });
        let ty = has.next()?;
        has.next().is_none().then_some(ty)
    }

    /// The member `name` of a type: the shallowest one, through embedded
    /// types. `None` when there is none, or cgg cannot tell which.
    fn member(&self, package: usize, ty: &str, env: &Env, name: &str) -> Option<Member> {
        let mut level: Vec<Shape> = vec![(package, ty.to_string(), env.clone())];
        let mut seen: HashSet<(usize, String)> =
            HashSet::from([(package, ty.to_string())]);
        let mut unseen = false;
        let mut dep: Option<String> = None;
        // An embedded type cgg cannot see sits nearer than this level: at
        // the same depth, two of one name would not compile.
        let mut hidden = false;
        for _ in 0..EMBED_DEPTH {
            let mut found: Option<Member> = None;
            // A type and the one its fields are written in.
            let shapes: Vec<_> =
                level.iter().map(|(p, t, e)| self.shape(*p, t, e)).collect();
            for ((p, t, env), shape) in level.iter().zip(&shapes) {
                let decl = shape
                    .as_ref()
                    .ok()
                    .and_then(|(p, t, _)| self.packages[*p].types.get(t));
                let field = decl.and_then(|d| d.fields.get(name));
                let methods = |p: usize, t: &str, env: &Env| {
                    let m = self.packages[p].methods.get(t)?.get(name)?;
                    Some((p, t.to_string(), m, env.clone()))
                };
                let method = methods(*p, t, env).or_else(|| {
                    // An interface's methods are its underlying type's.
                    let (p, t, env) = shape.as_ref().ok()?;
                    let of = decl?.underlying.as_ref()?;
                    (*of.0 == GoType::Interface)
                        .then(|| methods(*p, t, env))
                        .flatten()
                });
                let one = match (method, field) {
                    (Some((package, owner, defs, env)), _) => Member::Method {
                        env,
                        package,
                        owner,
                        defs: defs.clone(),
                        certain: !hidden,
                    },
                    (None, Some(Some(ty))) if !hidden => {
                        let env = shape.as_ref().map(|(_, _, e)| e.clone());
                        Member::Field(ty.clone(), env.unwrap_or_default())
                    }
                    (None, Some(_)) => return None,
                    (None, None) => continue,
                };
                if found.replace(one).is_some() {
                    return None;
                }
            }
            if found.is_some() {
                return found;
            }
            hidden = unseen || dep.is_some();
            let mut next = Vec::new();
            for shape in &shapes {
                let (p, t, env) = match shape {
                    Ok(at) => at,
                    // `type A pkg.B`.
                    Err(path) => {
                        dep.get_or_insert(path.clone());
                        continue;
                    }
                };
                let Some(decl) = self.packages[*p].types.get(t) else {
                    continue;
                };
                for e in &decl.embeds {
                    let ty = match &e.given {
                        Some(ty) => self.typed(ty, e.file, env),
                        None => self.named(&e.text, e.file, Env::default()),
                    };
                    match ty {
                        Some(Ty::Tree(p, t, env)) => {
                            if seen.insert((p, t.clone())) {
                                next.push((p, t, env));
                            }
                        }
                        Some(Ty::Dep(path, ..)) => {
                            dep.get_or_insert(path);
                        }
                        _ => unseen = true,
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            level = next;
        }
        dep.filter(|_| !unseen).map(Member::Dep)
    }

    /// Every type each embedding type embeds, itself or through one it
    /// embeds, nearest first; and, by position, which of these lists a
    /// method's receiver type has.
    pub(crate) fn embedded_by_method(&self) -> (Vec<Vec<Embedded>>, HashMap<At, usize>) {
        let mut paths: HashMap<usize, &str> = HashMap::new();
        for (path, ps) in &self.by_path {
            for p in ps {
                let slot = paths.entry(*p).or_insert(path);
                *slot = (*slot).min(path);
            }
        }
        let mut chains = Vec::new();
        let mut of_method = HashMap::new();
        for (p, pkg) in self.packages.iter().enumerate() {
            for (t, methods) in &pkg.methods {
                if pkg.types.get(t).is_none_or(|d| d.embeds.is_empty()) {
                    continue;
                }
                for at in methods.values().flatten() {
                    of_method.insert(*at, chains.len());
                }
                chains.push(self.embedded(p, t, &paths));
            }
        }
        (chains, of_method)
    }

    fn embedded(
        &self,
        package: usize,
        ty: &str,
        paths: &HashMap<usize, &str>,
    ) -> Vec<Embedded> {
        let mut out = Vec::new();
        let mut level = vec![(package, ty.to_string())];
        let mut seen: HashSet<(usize, String)> = level.iter().cloned().collect();
        for _ in 0..EMBED_DEPTH {
            let mut next = Vec::new();
            for (p, t) in &level {
                let Some(decl) = self.packages[*p].types.get(t) else {
                    continue;
                };
                for Embed { text, file, .. } in &decl.embeds {
                    match self.named(text, *file, Env::default()) {
                        Some(Ty::Tree(p, t, _)) => {
                            if !seen.insert((p, t.clone())) {
                                continue;
                            }
                            let pkg = &self.packages[p];
                            let path = paths.get(&p).copied().unwrap_or(&pkg.name);
                            let file = pkg.declared_in(&t).unwrap_or(*file);
                            out.push(Embedded {
                                path: format!("{path}.{t}"),
                                file,
                            });
                            next.push((p, t));
                        }
                        Some(Ty::Dep(path, t, ..)) => out.push(Embedded {
                            path: format!("{path}.{t}"),
                            file: *file,
                        }),
                        _ => {}
                    }
                }
            }
            level = next;
        }
        out
    }

    /// The type `steps` lead to from `ty`.
    fn walk(&self, ty: Ty, steps: &[GoStep], file: FileId) -> Option<Ty> {
        steps.iter().try_fold(ty, |ty, s| self.step(ty, s, file))
    }
}

/// What a dependency's function returns, unless it returns what it is
/// given.
fn dep_function(path: String) -> Option<Ty> {
    (!cgg_core::stdlib::GO_GENERIC_PACKAGES.contains(&path.as_str()))
        .then(|| Ty::Dep(path, String::new(), Inner::Members, Env::default()))
}

/// Which type argument of a standard library's generic type `step` gives:
/// `p.Load()` of an `atomic.Pointer[T]`, an element of an `iter.Seq[T]`.
fn std_element(path: &str, name: &str, step: &GoStep) -> Option<usize> {
    use cgg_core::stdlib::GoGives;
    let gives = match step {
        GoStep::Call(0) => GoGives::Result,
        GoStep::RangeFirst => GoGives::First,
        GoStep::RangeSecond => GoGives::Second,
        _ => return None,
    };
    cgg_core::stdlib::GO_GENERIC_MEMBERS
        .iter()
        .find(|(p, t, by, _)| *by == gives && *t == name && *p == path)
        .map(|(_, _, _, i)| *i)
}

impl Package {
    fn declares(&self, ty: &str) -> bool {
        self.types.contains_key(ty) || self.methods.contains_key(ty)
    }

    /// The first file, in id order, that gives type `t` a field, an
    /// embedded type or a method.
    fn declared_in(&self, t: &str) -> Option<FileId> {
        let decl = self.types.get(t).into_iter().flat_map(|d| {
            let fields = d.fields.values().flatten().map(|(_, f)| *f);
            fields.chain(d.embeds.iter().map(|e| e.file))
        });
        let methods = self.methods.get(t).into_iter().flat_map(|m| m.values());
        decl.chain(methods.flatten().map(|(f, _)| *f)).min()
    }

    fn add(&mut self, f: &FileFacts) {
        for a in &f.type_aliases {
            self.types.entry(a.name.clone()).or_default().alias =
                Some((a.replacement.clone(), f.file));
        }
        let go = f.go.as_deref();
        for (name, ty) in go.iter().flat_map(|g| &g.underlying) {
            self.types.entry(name.clone()).or_default().underlying =
                Some((Arc::new(ty.clone()), f.file));
        }
        for (name, tys) in go.iter().flat_map(|g| &g.constraints) {
            self.types.entry(name.clone()).or_default().constraints =
                Some((Arc::new(GoType::Func(tys.clone())), f.file));
        }
        let written: HashMap<(&str, &str), &GoType> = go
            .iter()
            .flat_map(|g| &g.fields)
            .map(|(t, field, ty)| ((t.as_str(), field.as_str()), ty))
            .collect();
        for ft in &f.field_types {
            let decl = self.types.entry(ft.owner.clone()).or_default();
            let ty = match written.get(&(ft.owner.as_str(), ft.field.as_str())) {
                Some(ty) => (*ty).clone(),
                None if ft.type_name.is_empty() => GoType::Unknown,
                None => GoType::Named(ft.type_name.clone()),
            };
            let new = Some((Arc::new(ty), f.file));
            match decl.fields.get_mut(&ft.field) {
                Some(old) => {
                    if old.as_ref().map(|(t, _)| t) != new.as_ref().map(|(t, _)| t) {
                        *old = None;
                    }
                }
                None => {
                    decl.fields.insert(ft.field.clone(), new);
                }
            }
        }
        let own = |qn: &str| -> Option<String> {
            let t = qn.strip_prefix(self.name.as_str())?.strip_prefix('.')?;
            (!t.contains('.')).then(|| t.to_string())
        };
        let embeds: Vec<(String, &[String])> = f
            .classes
            .iter()
            .filter_map(|c| Some((own(&c.class_qn)?, c.base_types.as_slice())))
            .collect();
        for (t, bases) in embeds {
            let decl = self.types.entry(t.clone()).or_default();
            for b in bases {
                if !decl.embeds.iter().any(|e| e.text == *b) {
                    let field = b.rsplit('.').next().unwrap_or(b);
                    let given = written.get(&(t.as_str(), field));
                    let given = given.filter(|g| matches!(g, GoType::Inst(..)));
                    decl.embeds.push(Embed {
                        text: b.clone(),
                        file: f.file,
                        given: given.map(|g| Arc::new((*g).clone())),
                    });
                }
            }
        }
        for d in &f.definitions {
            let mut segs = d.qualified_name.split('.');
            match (segs.next(), segs.next(), segs.next(), segs.next()) {
                (Some(_), Some(t), Some(m), None) => self
                    .methods
                    .entry(t.to_string())
                    .or_default()
                    .entry(m.to_string())
                    .or_default()
                    .push((f.file, d.start_byte)),
                (Some(_), Some(name), None, None) => {
                    self.functions
                        .entry(name.to_string())
                        .or_default()
                        .push((f.file, d.start_byte));
                }
                _ => {}
            }
        }
        let written = go.iter().flat_map(|g| &g.vars);
        let written = written.map(|(n, ty)| (n, Var::Written(Arc::new(ty.clone()))));
        let made = go.iter().flat_map(|g| &g.made);
        let made = made.map(|(n, e)| (n, Var::Made(e.clone())));
        let mut here: Vec<(&String, Var)> = written.chain(made).collect();
        let known: HashSet<&String> = here.iter().map(|(n, _)| *n).collect();
        // What the type leaves out of `B[X]` is in `GoFacts`.
        let named = f.module_types.iter();
        let named = named.filter(|m| !known.contains(&m.var_name));
        here.extend(named.map(|m| (&m.var_name, Var::Text(m.type_name.clone()))));
        for (name, var) in here {
            let new = Some((var, f.file));
            match self.vars.get_mut(name) {
                Some(old) if *old != new => *old = None,
                Some(_) => {}
                None => {
                    self.vars.insert(name.clone(), new);
                }
            }
        }
    }
}

/// A value and what is read from it.
struct Chain {
    head: Head,
    steps: Vec<GoStep>,
}

enum Head {
    /// The probe for the chain's first name, by index among the probes.
    Probe(usize),
    Known(Ty),
    /// A call of a generic function, which the first of the chain's steps
    /// makes: what `args` are says what it returns.
    Generic(Ty, Box<GoGeneric>, Vec<Option<Chain>>),
}

/// A function written into a field of `owner`.
struct Handed {
    owner: Chain,
    value: Handler,
}

enum Handler {
    Function(Vec<At>),
    /// A method of the value's type.
    Method(Chain),
}

/// A value, and the place it is written into.
struct Given {
    to: Slot,
    value: Chain,
}

/// See [`GoHeld`].
struct Holder {
    by: String,
    slot: u32,
    any: bool,
}

enum Slot {
    /// The parameter of this position of a function: a chain that ends at
    /// it, or a method of the chain's value.
    Arg(Chain, Option<String>, usize),
    /// The same of a function of the tree.
    Own(Vec<At>, usize),
    Place(Chain),
}

/// What [`open`] found, for [`settle`].
#[derive(Default)]
pub(crate) struct Chains {
    /// The calls whose receiver is a chain, by reference index.
    calls: Vec<(usize, Chain)>,
    /// One for each of `FileFacts::field_values`.
    values: Vec<Option<Handed>>,
    /// Those of `GoFacts::handed`.
    given: Vec<Given>,
    /// The reference count before the probes.
    before: usize,
}

/// Finds the calls whose receiver is a chain, and adds a probe reference
/// for each chain's head that is typed by its declaration.
pub(crate) fn open(facts: &mut FileFacts, types: &GoTypes) -> Chains {
    let mut out = Chains {
        before: facts.references.len(),
        ..Chains::default()
    };
    if facts.language != "go" || types.is_empty() {
        return out;
    }
    let mut values: HashMap<&str, Vec<&GoValue>> = HashMap::new();
    let mut receivers: HashMap<(u32, u32), &GoExpr> = HashMap::new();
    if let Some(go) = &facts.go {
        for v in &go.values {
            values.entry(v.name.as_str()).or_default().push(v);
        }
        for r in &go.receivers {
            receivers.insert((r.site_byte, r.len), &r.value);
        }
    }
    let handed: &[GoHanded] = facts.go.as_ref().map_or(&[], |g| &g.handed);
    if facts.field_values.is_empty()
        && handed.is_empty()
        && !facts.references.iter().any(|r| candidate(&values, r))
    {
        return out;
    }
    let mut opener = Opener {
        facts,
        types,
        values,
        locals: crate::scope::FileLocals::build(facts),
        spans: SpanIndex::build(&facts.definitions),
        probes: HashMap::new(),
        added: Vec::new(),
        depth: 0,
    };
    for (i, r) in facts.references.iter().enumerate() {
        if !candidate(&opener.values, r) {
            continue;
        }
        let receiver = dotted(&r.receiver_hint).or_else(|| {
            let key = (r.site_byte, r.receiver_hint.len() as u32);
            receivers.get(&key).map(|e| (*e).clone())
        });
        if let Some(chain) =
            receiver.and_then(|e| opener.follow(e, r.site_byte, r.site_line, false))
        {
            out.calls.push((i, chain));
        }
    }
    for v in &facts.field_values {
        out.values.push(opener.field_value(v));
    }
    out.given = handed.iter().filter_map(|h| opener.given(h)).collect();
    let mut added = opener.added;
    facts.references.append(&mut added);
    out
}

/// Whether [`open`] looks into a reference: one through more than a name,
/// or through a local that says what it holds.
fn candidate(values: &HashMap<&str, Vec<&GoValue>>, r: &RefRecord) -> bool {
    !r.typed_receiver
        && !r.property_read
        && (r.receiver_hint.contains(['.', '(', '['])
            || values.contains_key(r.receiver_hint.as_str()))
}

/// `s.store.db`, read as a name and its fields.
fn dotted(receiver: &str) -> Option<GoExpr> {
    let mut segs = receiver.split('.');
    if !receiver.split('.').all(is_plain_ident) {
        return None;
    }
    Some(GoExpr {
        head: GoHead::Name(segs.next()?.to_string()),
        steps: segs.map(|s| GoStep::Field(s.to_string())).collect(),
    })
}

struct Opener<'a> {
    facts: &'a FileFacts,
    types: &'a GoTypes,
    values: HashMap<&'a str, Vec<&'a GoValue>>,
    locals: crate::scope::FileLocals,
    spans: SpanIndex,
    /// One probe for each name, function and binding: what it is typed as
    /// does not change between its uses.
    probes: HashMap<ProbeKey, usize>,
    added: Vec<RefRecord>,
    /// How many calls of generic functions hold the value being followed.
    depth: usize,
}

impl Opener<'_> {
    /// The chain `receiver` is at `at`, back through the locals that say
    /// what they hold. `short`: also one that is a name alone, or a
    /// package's variable.
    fn follow(
        &mut self,
        receiver: GoExpr,
        mut at: u32,
        site_line: u32,
        short: bool,
    ) -> Option<Chain> {
        let GoExpr {
            mut head,
            mut steps,
        } = receiver;
        let mut moved = false;
        let (name, bound) = loop {
            let name = match head {
                GoHead::Name(name) => name,
                GoHead::Type(ty) => {
                    return Some(Chain {
                        head: Head::Known(self.types.typed(
                            &ty,
                            self.facts.file,
                            &Env::default(),
                        )?),
                        steps,
                    });
                }
            };
            let bound = self.locals.binding_decl_at(&name, at);
            let value = bound.as_ref().and_then(|b| {
                self.values
                    .get(name.as_str())?
                    .iter()
                    .filter(|v| {
                        v.decl_byte == b.decl
                            && b.start <= v.start_byte
                            && v.start_byte <= at
                            && at < v.end_byte
                    })
                    .max_by_key(|v| v.start_byte)
            });
            let Some(v) = value.filter(|v| {
                v.value_byte < at && v.source.steps.len() + steps.len() <= MAX_STEPS
            }) else {
                break (name, bound);
            };
            head = v.source.head.clone();
            steps.splice(0..0, v.source.steps.iter().cloned());
            at = v.value_byte;
            moved = true;
        };
        if steps.is_empty() && !short {
            return None;
        }
        // A binding is its function's: `s.c` outside every one is not one.
        if bound.is_none() {
            // `pkg.Var.M()` is `modules::resolve_go`'s.
            let long = short || moved || steps.len() > 1;
            match self.types.qualifier(self.facts.file, &name) {
                Some(import) => {
                    if !long || steps.is_empty() {
                        return None;
                    }
                    let GoStep::Field(member) = steps.remove(0) else {
                        return None;
                    };
                    if let Import::Tree(ps) = &import
                        && let Some(head) =
                            self.generic(ps, &member, &mut steps, at, site_line)
                    {
                        return Some(Chain { head, steps });
                    }
                    if matches!(import, Import::Dep(_)) {
                        // `dep.F[T](x)` may give a `T`.
                        match steps.first() {
                            Some(GoStep::Inst(args))
                                if args.iter().any(|a| {
                                    self.types.may_be_ours(a, self.facts.file)
                                }) =>
                            {
                                return None;
                            }
                            Some(GoStep::Inst(_) | GoStep::Infer(_)) => {
                                steps.remove(0);
                            }
                            _ => {}
                        }
                    }
                    let head = match import {
                        Import::Tree(ps) => {
                            self.package_member(&ps, &member, &mut steps)?
                        }
                        Import::Dep(path)
                            if matches!(steps.first(), Some(GoStep::Call(_))) =>
                        {
                            steps.remove(0);
                            dep_function(path)?
                        }
                        Import::Dep(path) => {
                            Ty::Dep(path, String::new(), Inner::Members, Env::default())
                        }
                    };
                    return Some(Chain {
                        head: Head::Known(head),
                        steps,
                    });
                }
                None => {
                    let own = self.types.package_of.get(&self.facts.file).copied();
                    if let Some(p) = own
                        && let Some(head) =
                            self.generic(&[p], &name, &mut steps, at, site_line)
                    {
                        return Some(Chain { head, steps });
                    }
                    if let Some(p) = own
                        && let Some(ty) = self.package_member(&[p], &name, &mut steps)
                    {
                        return Some(Chain {
                            head: Head::Known(ty),
                            steps,
                        });
                    }
                }
            }
        }
        let key = (
            name.clone(),
            enclosing_def(self.facts, &self.spans, at).map(|d| d.start_byte),
            bound.map(|b| (b.decl, b.start)),
        );
        let added = &mut self.added;
        let probe = *self.probes.entry(key).or_insert_with(|| {
            added.push(RefRecord {
                name: PROBE.to_string(),
                receiver_hint: name,
                site_line,
                site_byte: at,
                ..RefRecord::default()
            });
            added.len() - 1
        });
        Some(Chain {
            head: Head::Probe(probe),
            steps,
        })
    }

    /// The head of a call of the generic function `name`, whose arguments,
    /// read at `at`, it takes off `steps`.
    fn generic(
        &mut self,
        ps: &[usize],
        name: &str,
        steps: &mut Vec<GoStep>,
        at: u32,
        site_line: u32,
    ) -> Option<Head> {
        let types = self.types;
        if !matches!(steps.first(), Some(GoStep::Infer(_))) || self.depth >= ARG_DEPTH {
            return None;
        }
        let p = types.sole(ps, |p| p.functions.contains_key(name))?;
        let defs = &types.packages[p].functions[name];
        let of = types.generics.get(defs.first()?).filter(|g| g.count > 0)?;
        let function = types.results_of(defs, &Env::default())?;
        let GoStep::Infer(mut args) = steps.remove(0) else {
            return None;
        };
        // `must(f())`: each result of `f` is an argument.
        if let [Some(one)] = args.as_slice()
            && of.params.len() > 1
            && matches!(one.steps.last(), Some(GoStep::Call(0)))
        {
            let one = one.clone();
            let nth = |i: usize| {
                let mut e = one.clone();
                if let Some(GoStep::Call(n)) = e.steps.last_mut() {
                    *n = i as u32;
                }
                Some(e)
            };
            args = (0..of.params.len()).map(nth).collect();
        }
        self.depth += 1;
        let args = args
            .into_iter()
            .map(|a| self.follow(a?, at, site_line, true))
            .collect();
        self.depth -= 1;
        Some(Head::Generic(function, Box::new(of.clone()), args))
    }

    /// The type of a package's variable, function, or (`T(x)`, whose call
    /// it takes off `steps`) type.
    fn package_member(
        &self,
        ps: &[usize],
        name: &str,
        steps: &mut Vec<GoStep>,
    ) -> Option<Ty> {
        if let Some(ty) = self
            .types
            .function(ps, name)
            .or_else(|| self.types.var(ps, name))
        {
            return Some(ty);
        }
        let given =
            |s: &GoStep| matches!(s, GoStep::Index | GoStep::Inst(_) | GoStep::Infer(_));
        let call = steps.iter().position(|s| !given(s))?;
        if steps[call] != GoStep::Call(0) {
            return None;
        }
        let p = self.types.sole(ps, |p| p.declares(name))?;
        let env = steps.drain(..=call).find_map(|s| match s {
            GoStep::Inst(args) => {
                let file = self.facts.file;
                Some(self.types.given(&args, file, &Env::default()))
            }
            _ => None,
        });
        let env = env.unwrap_or_default();
        let alias = self.types.packages[p].types.get(name);
        match alias.and_then(|d| d.alias.as_ref()) {
            Some((text, file)) => self.types.named(text, *file, env),
            None => Some(Ty::Tree(p, name.to_string(), env)),
        }
    }

    /// Where a value goes, and the chain it is.
    fn given(&mut self, h: &GoHanded) -> Option<Given> {
        let types = self.types;
        let line = 0;
        let to = match &h.to {
            GoSlot::Place(e) => {
                Slot::Place(self.follow(e.clone(), h.site_byte, line, true)?)
            }
            GoSlot::Arg(f, i) => {
                let i = *i as usize;
                let mut f = f.clone();
                let bound = |n: &str| self.locals.binding_decl_at(n, h.site_byte);
                let own = match (&f.head, f.steps.as_slice()) {
                    (GoHead::Name(n), []) if bound(n).is_none() => {
                        Some((vec![*types.package_of.get(&self.facts.file)?], n.clone()))
                    }
                    (GoHead::Name(q), [GoStep::Field(n)]) if bound(q).is_none() => {
                        match types.qualifier(self.facts.file, q) {
                            Some(Import::Tree(ps)) => Some((ps, n.clone())),
                            Some(Import::Dep(path)) => {
                                let ty = Ty::Dep(
                                    path,
                                    n.clone(),
                                    Inner::Members,
                                    Env::default(),
                                );
                                let to = Chain {
                                    head: Head::Known(ty),
                                    steps: Vec::new(),
                                };
                                let value = self.follow(
                                    h.value.clone(),
                                    h.site_byte,
                                    line,
                                    true,
                                )?;
                                return Some(Given {
                                    to: Slot::Arg(to, None, i),
                                    value,
                                });
                            }
                            None => None,
                        }
                    }
                    _ => None,
                };
                match own {
                    Some((ps, n)) => {
                        match types.sole(&ps, |p| p.functions.contains_key(&n)) {
                            Some(p) => {
                                Slot::Own(types.packages[p].functions[&n].clone(), i)
                            }
                            // `T(x)`: a conversion, to a type of the tree.
                            None => return None,
                        }
                    }
                    None => {
                        let method = match f.steps.pop() {
                            Some(GoStep::Field(m)) => Some(m),
                            Some(s) => {
                                f.steps.push(s);
                                None
                            }
                            None => None,
                        };
                        Slot::Arg(self.follow(f, h.site_byte, line, true)?, method, i)
                    }
                }
            }
        };
        let value = self.follow(h.value.clone(), h.site_byte, line, true)?;
        Some(Given { to, value })
    }

    /// What a field and the function written into it lead to. `None` for a
    /// value that names no function or method of the tree.
    fn field_value(&mut self, v: &FieldValue) -> Option<Handed> {
        let types = self.types;
        let file = self.facts.file;
        let head = if v.through.is_empty() {
            &v.name
        } else {
            &v.through
        };
        let bound = self.locals.binding_decl_at(head, v.site_byte).is_some();
        let functions = |ps: &[usize]| {
            types
                .sole(ps, |p| p.functions.contains_key(&v.name))
                .map(|p| types.packages[p].functions[&v.name].clone())
        };
        // A function literal written there.
        let named = v.through.is_empty() && v.name.starts_with("handler_at_");
        let mut defs = self.facts.definitions.iter().filter(|_| named);
        let minted = defs.find(|d| {
            d.start_byte == v.site_byte && d.variant == cgg_core::DefVariant::NamedClosure
        });
        let value = if let Some(d) = minted {
            Handler::Function(vec![(file, d.start_byte)])
        } else if v.through.is_empty() {
            if bound {
                return None;
            }
            Handler::Function(functions(&[*types.package_of.get(&file)?])?)
        } else {
            match types.qualifier(file, &v.through).filter(|_| !bound) {
                Some(Import::Tree(ps)) => Handler::Function(functions(&ps)?),
                Some(Import::Dep(_)) => return None,
                None if types.method_names.contains(&v.name) => Handler::Method(
                    self.follow(dotted(&v.through)?, v.site_byte, v.site_line, true)?,
                ),
                None => return None,
            }
        };
        let owner = if v.assigned {
            self.follow(dotted(&v.owner)?, v.site_byte, v.site_line, true)?
        } else {
            Chain {
                head: Head::Known(types.read(&v.owner, file)?),
                steps: Vec::new(),
            }
        };
        Some(Handed { owner, value })
    }
}

/// Binds the calls [`open`] found whose chains can be followed, and takes
/// the probes away.
pub(crate) fn settle(facts: &mut FileFacts, types: &GoTypes, chains: Chains) {
    if facts.language != "go" || types.is_empty() {
        return;
    }
    if facts.references.len() > chains.before {
        facts.untyped_receivers.retain(|(_, n, _)| n != PROBE);
        facts.written_receivers.retain(|(_, n, _)| n != PROBE);
    }
    // The type each probe was given.
    let heads: Vec<Option<Ty>> = facts
        .references
        .drain(chains.before..)
        .map(|p| {
            typed(&p)
                .then(|| types.read(&p.receiver_hint, facts.file))
                .flatten()
        })
        .collect();
    let file = facts.file;
    let follow = |c: Chain| types.chain(&c, &heads, file);
    let mut handed = chains.values.into_iter();
    facts.field_values.retain_mut(|v| {
        let Some(h) = handed.next().flatten() else {
            return false;
        };
        let targets = match h.value {
            Handler::Function(defs) => Some(defs),
            Handler::Method(chain) => match follow(chain) {
                Some(Ty::Tree(p, t, env)) => match types.member(p, &t, &env, &v.name) {
                    Some(Member::Method { defs, .. }) => Some(defs),
                    _ => None,
                },
                _ => None,
            },
        };
        let (Some(targets), Some(Ty::Dep(path, ty, ..))) = (targets, follow(h.owner))
        else {
            return false;
        };
        v.owner = format!("{path}.{ty}");
        v.targets = targets;
        true
    });
    let mut held: BTreeSet<GoHeld> = BTreeSet::new();
    for g in &chains.given {
        if let Some(ty) = types.chain(&g.value, &heads, file)
            && !matches!(ty, Ty::Dep(..))
            && let Some(by) = types.holder(&g.to, &heads, file)
        {
            types.hold(ty, &by, 0, &mut held);
        }
    }
    if let Some(go) = facts.go.as_deref_mut() {
        go.handed = Vec::new();
        go.held = held.into_iter().collect();
    }
    let mut read: HashMap<String, Option<Ty>> = HashMap::new();
    let mut calls = chains.calls.into_iter().peekable();
    for i in 0..facts.references.len() {
        let chain = calls.next_if(|(at, _)| *at == i);
        let ty = match chain.and_then(|(_, chain)| follow(chain)) {
            Some(ty) => Some(ty),
            // A receiver the propagation typed (`s *Server`, `x := f()`).
            None => {
                let r = &facts.references[i];
                if !typed(r) || r.property_read {
                    continue;
                }
                match read.get(&r.receiver_hint) {
                    Some(ty) => ty.clone(),
                    None => {
                        let ty = types.read(&r.receiver_hint, facts.file);
                        read.insert(r.receiver_hint.clone(), ty.clone());
                        ty
                    }
                }
            }
        };
        if let Some(ty) = ty {
            types.bind(facts, i, ty);
        }
    }
}

/// Whether the receiver is a type a declaration gives, not a guess.
fn typed(r: &RefRecord) -> bool {
    (r.retyped_receiver || r.typed_receiver) && !r.weak_receiver_type
}

impl GoTypes {
    /// What outside the tree has a value written into `to`.
    fn holder(&self, to: &Slot, heads: &[Option<Ty>], file: FileId) -> Option<Holder> {
        // An interface of the standard library whose methods cgg knows.
        let listed = |path: &str, name: &str| {
            !path.contains('.') && {
                let name = format!("{}.{name}", path.rsplit('/').next().unwrap_or(path));
                let mut known = cgg_core::stdlib::GO_STDLIB_INTERFACES.iter();
                known.any(|(n, _)| *n == name)
            }
        };
        let of = |path: String, name: &str, slot: usize| Holder {
            any: match slot {
                0 => listed(&path, name),
                _ => cgg_core::stdlib::GO_VALUE_PACKAGES.contains(&path.as_str()),
            },
            by: match name.is_empty() {
                true => path,
                false => format!("{path}.{name}"),
            },
            slot: slot as u32,
        };
        // A parameter of a function of the tree.
        let own = |defs: &[At], i: usize, env: &Env| {
            let at = defs.first()?;
            let g = self.generics.get(at)?;
            let last = g.params.len().checked_sub(1)?;
            let ty = g.params.get(if g.variadic { i.min(last) } else { i })?;
            match self.typed(ty, at.0, env)? {
                Ty::Dep(path, n, ..) => Some(of(path, &n, 0)),
                _ => None,
            }
        };
        match to {
            Slot::Own(defs, i) => own(defs, *i, &Env::default()),
            Slot::Place(c) => match self.chain(c, heads, file)? {
                Ty::Dep(path, n, ..) => Some(match c.steps.last() {
                    Some(GoStep::Field(f)) if n.is_empty() => of(path, f, 0),
                    _ => of(path, &n, 0),
                }),
                _ => None,
            },
            Slot::Arg(c, method, i) => match (self.chain(c, heads, file)?, method) {
                (Ty::Dep(path, n, ..), None) => Some(of(path, &n, i + 1)),
                (Ty::Dep(path, ..), Some(m)) => Some(of(path, m, i + 1)),
                (Ty::Tree(p, t, env), Some(m)) => match self.member(p, &t, &env, m)? {
                    Member::Method { defs, env, .. } => own(&defs, *i, &env),
                    Member::Dep(path) => Some(of(path, m, i + 1)),
                    Member::Field(..) => None,
                },
                _ => None,
            },
        }
    }

    /// Records that `by` has a value of type `ty`. What prints or encodes a
    /// value does so to what it holds too.
    fn hold(&self, ty: Ty, by: &Holder, depth: usize, out: &mut BTreeSet<GoHeld>) {
        if depth > EMBED_DEPTH {
            return;
        }
        let (p, t, env) = match ty {
            Ty::Tree(p, t, env) => (p, t, env),
            Ty::Open(_, file, _) => {
                for step in [GoStep::Index, GoStep::RangeFirst] {
                    if let Some(ty) = self.step(ty.clone(), &step, file) {
                        self.hold(ty, by, depth + 1, out);
                    }
                }
                return;
            }
            Ty::Dep(..) => return,
        };
        let decl = self.packages[p].types.get(&t);
        let embedded = |d: &Decl, field: &str| {
            let mut names = d.embeds.iter().map(|e| e.text.rsplit('.').next());
            names.any(|n| n == Some(field))
        };
        let data = decl.is_some_and(|d| {
            d.fields
                .keys()
                .any(|f| f.starts_with(char::is_uppercase) && !embedded(d, f))
        });
        let held = GoHeld {
            by: by.by.clone(),
            slot: by.slot,
            any: by.any || depth > 0,
            dir: self.packages[p].dir.clone(),
            name: t.clone(),
            data,
            open: self.opaque(p, &t),
        };
        if !out.insert(held) {
            return;
        }
        let Some(decl) = decl else {
            return;
        };
        let fields = decl.fields.values().flatten();
        for (ty, file) in fields.chain(&decl.underlying) {
            if let Some(ty) = self.written(ty, *file, &env) {
                self.hold(ty, by, depth + 1, out);
            }
        }
    }

    /// Whether a type embeds one outside the tree, itself or through
    /// another.
    fn opaque(&self, p: usize, t: &str) -> bool {
        let mut at = vec![(p, t.to_string())];
        for _ in 0..EMBED_DEPTH {
            let mut next = Vec::new();
            for (p, t) in &at {
                for e in self.packages[*p]
                    .types
                    .get(t)
                    .iter()
                    .flat_map(|d| &d.embeds)
                {
                    match self.named(&e.text, e.file, Env::default()) {
                        Some(Ty::Tree(p, t, _)) => next.push((p, t)),
                        _ => return true,
                    }
                }
            }
            if next.is_empty() {
                return false;
            }
            at = next;
        }
        true
    }

    /// The type a chain of a call in `file` leads to; `heads` are the
    /// types its probes were given.
    fn chain(&self, c: &Chain, heads: &[Option<Ty>], file: FileId) -> Option<Ty> {
        let head = match &c.head {
            Head::Probe(p) => heads[*p].clone()?,
            Head::Known(ty) => ty.clone(),
            Head::Generic(Ty::Open(ty, at, _), of, args) => {
                let mut found = vec![Vec::new(); of.count as usize];
                for (i, arg) in args.iter().enumerate() {
                    let last = of.params.len().wrapping_sub(1);
                    let Some(want) =
                        of.params.get(if of.variadic { i.min(last) } else { i })
                    else {
                        break;
                    };
                    if let Some(ty) =
                        arg.as_ref().and_then(|c| self.chain(c, heads, file))
                    {
                        self.infer(want, &ty, *at, 0, &mut found);
                    }
                }
                let env = found.into_iter().map(|mut tys| {
                    let one = tys.pop()?;
                    tys.iter().all(|t| *t == one).then_some(one)
                });
                Ty::Open(ty.clone(), *at, Arc::new(env.collect()))
            }
            Head::Generic(..) => return None,
        };
        self.walk(head, &c.steps, file)
    }

    /// Records what reference `i` of `facts`, on a receiver of type `ty`,
    /// calls.
    fn bind(&self, facts: &mut FileFacts, i: usize, ty: Ty) {
        let r = &mut facts.references[i];
        let mut weak = false;
        let hint = match ty {
            Ty::Dep(path, name, ..) => {
                let hint = (!name.is_empty()).then(|| {
                    let bound = self
                        .imports
                        .get(&facts.file)
                        .and_then(|(is, _)| is.iter().find(|(p, _)| *p == path))
                        .and_then(|(p, a)| go_import_names(p, a).pop());
                    let q = bound.unwrap_or_else(|| crate::heads::go_package_name(&path));
                    format!("{q}.{name}")
                });
                facts.dep_receivers.insert(i, path);
                hint
            }
            Ty::Open(ty, file, env) => {
                let GoType::Struct(fields) = &*ty else {
                    return;
                };
                if fields.iter().any(|(n, _)| *n == r.name) {
                    // `tt.run()` runs the function the field holds.
                    if !r.value_ref {
                        facts
                            .ns_calls
                            .insert(i, NsCall::new(r.name.clone(), vec![]));
                    }
                    return;
                }
                if let Some(ty) = self.promoting(fields, file, &env, &r.name) {
                    self.bind(facts, i, ty);
                }
                return;
            }
            Ty::Tree(p, t, env) => match self.member(p, &t, &env, &r.name) {
                Some(Member::Method {
                    package,
                    owner,
                    defs,
                    certain,
                    ..
                }) => {
                    weak = !certain;
                    let name = &self.packages[package].name;
                    let qn = format!("{name}.{owner}.{}", r.name);
                    facts.ns_calls.insert(i, NsCall::new(qn, defs));
                    Some(if self.package_of.get(&facts.file) == Some(&package) {
                        owner
                    } else {
                        format!("{name}.{owner}")
                    })
                }
                Some(Member::Dep(path)) => {
                    facts.dep_receivers.insert(i, path);
                    None
                }
                // `s.hook()` runs the function the field holds.
                Some(Member::Field(..)) if !r.value_ref => {
                    let qn = format!("{}.{t}.{}", self.packages[p].name, r.name);
                    facts.ns_calls.insert(i, NsCall::new(qn, vec![]));
                    None
                }
                Some(Member::Field(..)) | None => return,
            },
        };
        r.weak_receiver_type = weak;
        if let Some(hint) = hint
            && r.receiver_hint != hint
        {
            let written = std::mem::replace(&mut r.receiver_hint, hint);
            if !r.retyped_receiver {
                facts
                    .written_receivers
                    .push((r.site_byte, r.name.clone(), written));
            }
            r.retyped_receiver = true;
        }
    }
}
