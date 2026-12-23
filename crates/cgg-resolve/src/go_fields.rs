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

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cgg_core::{
    FieldValue, FileFacts, GoExpr, GoHead, GoStep, GoType, GoValue, NsCall, RefRecord,
    ids::FileId,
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
/// Steps followed from one head.
const MAX_STEPS: usize = 64;
/// The name of a probe reference; no Go call has it.
const PROBE: &str = "\u{0}go-field";

/// A type as written, and the file whose imports it is written in.
type Written = (Arc<GoType>, FileId);
/// A type's name as written, and the same.
type Name = (String, FileId);

#[derive(Debug, Default)]
struct Decl {
    /// Field → type. `None` when two declarations disagree (build tags).
    fields: HashMap<String, Option<Written>>,
    embeds: Vec<Name>,
    alias: Option<Name>,
    /// `X` of `type A X`, for one that is no struct: `A` has the fields
    /// and elements of `X`, and none of its methods.
    underlying: Option<Written>,
}

#[derive(Debug, Default)]
struct Package {
    /// The package clause: the qualified names' prefix.
    name: String,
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
    /// Every method name of the tree.
    method_names: HashSet<String>,
    /// File → its imports: `(path, alias)`, and whether a `go.mod` covers
    /// the file.
    imports: HashMap<FileId, (Vec<(String, String)>, bool)>,
}

/// What a type expression names.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    /// A named type of a package of the tree.
    Tree(usize, String),
    /// A dependency's type: import path, and the type's name (empty when
    /// only its origin is known: a field of another dependency's type).
    Dep(String, String, Inner),
    /// A type written out: a slice, a function, an anonymous struct.
    Open(Arc<GoType>, FileId),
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
    },
    /// A field of this type.
    Field(Written),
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
            return self.named(text, file);
        };
        let function = match f.split_once('.') {
            None => self.function(&[*self.package_of.get(&file)?], f)?,
            Some((q, f)) => match self.qualifier(file, q)? {
                Import::Tree(ps) => self.function(&ps, f)?,
                Import::Dep(path) => return dep_function(path),
            },
        };
        self.step(function, &GoStep::Call(0))
    }

    /// The type `text` (`T`, `pkg.T`) names in `file`.
    fn named(&self, text: &str, file: FileId) -> Option<Ty> {
        let mut text = text.to_string();
        let mut file = file;
        for _ in 0..HOPS {
            let (scope, name) = match text.split_once('.') {
                None => (vec![*self.package_of.get(&file)?], text.as_str()),
                Some((q, name)) => match self.qualifier(file, q)? {
                    Import::Tree(ps) => (ps, name),
                    Import::Dep(path) => {
                        return Some(Ty::Dep(path, name.to_string(), Inner::Own));
                    }
                },
            };
            let p = self.sole(&scope, |p| p.declares(name))?;
            match self.packages[p]
                .types
                .get(name)
                .and_then(|d| d.alias.as_ref())
            {
                Some(alias) => (text, file) = alias.clone(),
                None => return Some(Ty::Tree(p, name.to_string())),
            }
        }
        None
    }

    /// A type as `file` writes it.
    fn written(&self, ty: &Arc<GoType>, file: FileId) -> Option<Ty> {
        match &**ty {
            GoType::Named(n) => self.named(n, file),
            GoType::Inst(n) => Some(match self.named(n, file)? {
                Ty::Dep(path, name, _) => Ty::Dep(path, name, Inner::Unknown),
                ty => ty,
            }),
            GoType::Unknown => None,
            _ => Some(Ty::Open(ty.clone(), file)),
        }
    }

    /// The function `name` of one of the packages, as its results.
    fn function(&self, ps: &[usize], name: &str) -> Option<Ty> {
        let p = self.sole(ps, |p| p.functions.contains_key(name))?;
        self.results_of(self.packages[p].functions.get(name)?)
    }

    /// The type of the variable `name` of one of the packages.
    fn var(&self, ps: &[usize], name: &str) -> Option<Ty> {
        let p = self.sole(ps, |p| p.vars.contains_key(name))?;
        match self.packages[p].vars.get(name)?.as_ref()? {
            (Var::Text(text), file) => self.read(text, *file),
            (Var::Written(ty), file) => self.written(ty, *file),
        }
    }

    /// What the declarations of one function (several under build tags)
    /// agree it returns.
    fn results_of(&self, defs: &[At]) -> Option<Ty> {
        let first = self.results.get(defs.first()?)?;
        defs[1..]
            .iter()
            .all(|d| self.results.get(d) == Some(first))
            .then(|| Ty::Open(first.clone(), defs[0].0))
    }

    /// The type under a named one, through `type A B; type B []T`.
    fn underlying(&self, mut p: usize, mut t: String) -> Option<Ty> {
        for _ in 0..HOPS {
            let (ty, file) = self.packages[p].types.get(&t)?.underlying.as_ref()?;
            match self.written(ty, *file)? {
                Ty::Tree(np, nt) => (p, t) = (np, nt),
                ty => return Some(ty),
            }
        }
        None
    }

    /// The type whose declaration gives `t` its fields and embedded types:
    /// itself, or `B` of `type A B`. A dependency's is its path.
    fn shape(&self, p: usize, t: &str) -> Result<(usize, String), String> {
        let mut at = (p, t.to_string());
        for _ in 0..HOPS {
            let under = self.packages[at.0].types.get(&at.1);
            let Some((ty, file)) = under.and_then(|d| d.underlying.as_ref()) else {
                break;
            };
            match self.written(ty, *file) {
                Some(Ty::Tree(p, t)) => at = (p, t),
                Some(Ty::Dep(path, ..)) => return Err(path),
                _ => break,
            }
        }
        Ok(at)
    }

    /// What `step` gives of a value of type `ty`.
    fn step(&self, ty: Ty, step: &GoStep) -> Option<Ty> {
        let (ty, file) = match ty {
            Ty::Dep(path, _, inner) => {
                let own = match step {
                    GoStep::Field(_) | GoStep::Call(_) => inner != Inner::Unknown,
                    _ => inner == Inner::Own,
                };
                return own.then(|| Ty::Dep(path, String::new(), inner));
            }
            Ty::Tree(p, t) => match step {
                GoStep::Field(f) => {
                    return match self.member(p, &t, f)? {
                        Member::Field((ty, file)) => self.written(&ty, file),
                        Member::Dep(path) => {
                            Some(Ty::Dep(path, String::new(), Inner::Members))
                        }
                        Member::Method { defs, .. } => self.results_of(&defs),
                    };
                }
                _ => match self.underlying(p, t)? {
                    Ty::Open(ty, file) => (ty, file),
                    ty => return self.step(ty, step),
                },
            },
            Ty::Open(ty, file) => (ty, file),
        };
        let part = match (&*ty, step) {
            (GoType::Struct(fields), GoStep::Field(f)) => {
                match fields.iter().find(|(n, _)| n == f) {
                    Some((_, t)) => t,
                    None => return self.step(self.promoting(fields, file, f)?, step),
                }
            }
            (GoType::Func(results), GoStep::Call(i)) => results.get(*i as usize)?,
            // `f[int](x)`: an instantiation.
            (GoType::Func(_), GoStep::Index) => return Some(Ty::Open(ty, file)),
            (GoType::List(e), GoStep::Index | GoStep::RangeSecond) => e,
            (GoType::Map(kv), GoStep::Index | GoStep::RangeSecond) => &kv.1,
            (GoType::Map(kv), GoStep::RangeFirst) => &kv.0,
            (GoType::Chan(e), GoStep::Receive | GoStep::RangeFirst) => e,
            _ => return None,
        };
        self.written(&Arc::new(part.clone()), file)
    }

    /// The one embedded type of a struct written out that has `name`.
    fn promoting(
        &self,
        fields: &[(String, GoType)],
        file: FileId,
        name: &str,
    ) -> Option<Ty> {
        let embedded = fields.iter().filter_map(|(field, ty)| {
            let (GoType::Named(n) | GoType::Inst(n)) = ty else {
                return None;
            };
            (n.rsplit('.').next() == Some(field.as_str()))
                .then(|| self.named(n, file))
                .flatten()
        });
        let mut has = embedded.filter(|ty| match ty {
            Ty::Tree(p, t) => self.member(*p, t, name).is_some(),
            _ => true,
        });
        let ty = has.next()?;
        has.next().is_none().then_some(ty)
    }

    /// The member `name` of a type: the shallowest one, through embedded
    /// types. `None` when there is none, or cgg cannot tell which.
    fn member(&self, package: usize, ty: &str, name: &str) -> Option<Member> {
        let mut level: Vec<(usize, String)> = vec![(package, ty.to_string())];
        let mut seen: HashSet<(usize, String)> = level.iter().cloned().collect();
        let mut unseen = false;
        let mut dep: Option<String> = None;
        // An embedded type cgg cannot see sits nearer than this level: at
        // the same depth, two of one name would not compile.
        let mut hidden = false;
        for _ in 0..EMBED_DEPTH {
            let mut found: Option<Member> = None;
            // A type and the one its fields are written in.
            let shapes: Vec<_> = level.iter().map(|(p, t)| self.shape(*p, t)).collect();
            for ((p, t), shape) in level.iter().zip(&shapes) {
                let decl = shape
                    .as_ref()
                    .ok()
                    .and_then(|(p, t)| self.packages[*p].types.get(t));
                let field = decl.and_then(|d| d.fields.get(name));
                let methods = |p: usize, t: &str| {
                    let m = self.packages[p].methods.get(t)?.get(name)?;
                    Some((p, t.to_string(), m))
                };
                let method = methods(*p, t).or_else(|| {
                    // An interface's methods are its underlying type's.
                    let (p, t) = shape.as_ref().ok()?;
                    let of = decl?.underlying.as_ref()?;
                    (*of.0 == GoType::Interface)
                        .then(|| methods(*p, t))
                        .flatten()
                });
                let one = match (method, field) {
                    (Some((package, owner, defs)), _) => Member::Method {
                        package,
                        owner,
                        defs: defs.clone(),
                        certain: !hidden,
                    },
                    (None, Some(Some(ty))) if !hidden => Member::Field(ty.clone()),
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
                let (p, t) = match shape {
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
                for (text, file) in &decl.embeds {
                    match self.named(text, *file) {
                        Some(Ty::Tree(p, t)) => {
                            if seen.insert((p, t.clone())) {
                                next.push((p, t));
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
                for (text, file) in &decl.embeds {
                    match self.named(text, *file) {
                        Some(Ty::Tree(p, t)) => {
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
                        Some(Ty::Dep(path, t, _)) => out.push(Embedded {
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
    fn walk(&self, ty: Ty, steps: &[GoStep]) -> Option<Ty> {
        steps.iter().try_fold(ty, |ty, s| self.step(ty, s))
    }
}

/// What a dependency's function returns, unless it returns what it is
/// given.
fn dep_function(path: String) -> Option<Ty> {
    (!cgg_core::stdlib::GO_GENERIC_PACKAGES.contains(&path.as_str()))
        .then(|| Ty::Dep(path, String::new(), Inner::Members))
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
            fields.chain(d.embeds.iter().map(|(_, f)| *f))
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
            let decl = self.types.entry(t).or_default();
            for b in bases {
                if !decl.embeds.iter().any(|(e, _)| e == b) {
                    decl.embeds.push((b.clone(), f.file));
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
        let made = f.module_types.iter();
        let made = made.map(|m| (&m.var_name, Var::Text(m.type_name.clone())));
        let written = go.iter().flat_map(|g| &g.vars);
        let written = written.map(|(n, ty)| (n, Var::Written(Arc::new(ty.clone()))));
        for (name, var) in made.chain(written) {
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

/// What [`open`] found, for [`settle`].
#[derive(Default)]
pub(crate) struct Chains {
    /// The calls whose receiver is a chain, by reference index.
    calls: Vec<(usize, Chain)>,
    /// One for each of `FileFacts::field_values`.
    values: Vec<Option<Handed>>,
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
    if facts.field_values.is_empty()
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
                        head: Head::Known(
                            self.types.written(&Arc::new(ty), self.facts.file)?,
                        ),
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
                        Import::Dep(path) => Ty::Dep(path, String::new(), Inner::Members),
                    };
                    return Some(Chain {
                        head: Head::Known(head),
                        steps,
                    });
                }
                None => {
                    if let Some(p) = self.types.package_of.get(&self.facts.file)
                        && let Some(ty) = self.package_member(&[*p], &name, &mut steps)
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
        let call = steps.iter().position(|s| *s != GoStep::Index)?;
        if steps[call] != GoStep::Call(0) {
            return None;
        }
        let p = self.types.sole(ps, |p| p.declares(name))?;
        steps.drain(..=call);
        let alias = self.types.packages[p].types.get(name);
        match alias.and_then(|d| d.alias.as_ref()) {
            Some((text, file)) => self.types.named(text, *file),
            None => Some(Ty::Tree(p, name.to_string())),
        }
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
    let follow = |c: Chain| {
        let head = match c.head {
            Head::Probe(p) => heads[p].clone(),
            Head::Known(ty) => Some(ty),
        };
        types.walk(head?, &c.steps)
    };
    let mut handed = chains.values.into_iter();
    facts.field_values.retain_mut(|v| {
        let Some(h) = handed.next().flatten() else {
            return false;
        };
        let targets = match h.value {
            Handler::Function(defs) => Some(defs),
            Handler::Method(chain) => match follow(chain) {
                Some(Ty::Tree(p, t)) => match types.member(p, &t, &v.name) {
                    Some(Member::Method { defs, .. }) => Some(defs),
                    _ => None,
                },
                _ => None,
            },
        };
        let (Some(targets), Some(Ty::Dep(path, ty, _))) = (targets, follow(h.owner))
        else {
            return false;
        };
        v.owner = format!("{path}.{ty}");
        v.targets = targets;
        true
    });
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
    /// Records what reference `i` of `facts`, on a receiver of type `ty`,
    /// calls.
    fn bind(&self, facts: &mut FileFacts, i: usize, ty: Ty) {
        let r = &mut facts.references[i];
        let mut weak = false;
        let hint = match ty {
            Ty::Dep(path, name, _) => {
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
            Ty::Open(ty, file) => {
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
                if let Some(ty) = self.promoting(fields, file, &r.name) {
                    self.bind(facts, i, ty);
                }
                return;
            }
            Ty::Tree(p, t) => match self.member(p, &t, &r.name) {
                Some(Member::Method {
                    package,
                    owner,
                    defs,
                    certain,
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
                Some(Member::Field(_)) if !r.value_ref => {
                    let qn = format!("{}.{t}.{}", self.packages[p].name, r.name);
                    facts.ns_calls.insert(i, NsCall::new(qn, vec![]));
                    None
                }
                Some(Member::Field(_)) | None => return,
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
