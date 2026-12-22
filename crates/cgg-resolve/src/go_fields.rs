//! Go receivers read through struct fields: `s.db.Get()`, `x := s.db;
//! x.Get()`.
//!
//! Go is statically typed, and a field's type is written once, in its
//! struct. [`GoTypes`] indexes every package of the run once (its structs'
//! fields and embedded types, its methods, its functions' result types,
//! its variables), so a call through a chain of fields binds to the one
//! method the compiler would pick, wherever that is declared.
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

use cgg_core::{FieldValue, FileFacts, NsCall, RefRecord, ids::FileId};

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
/// The name of a probe reference; no Go call has it.
const PROBE: &str = "\u{0}go-field";

/// A type as written, and the file whose imports it is written in.
type Written = (String, FileId);

#[derive(Debug, Default)]
struct Decl {
    /// Field → type, empty for a type with no methods of its own (a map, a
    /// function). `None` when two declarations disagree (build tags).
    fields: HashMap<String, Option<Written>>,
    embeds: Vec<Written>,
    alias: Option<Written>,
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
    /// Function → its first result's type.
    results: HashMap<String, Written>,
    /// Package-level variable → its type; `None` when several disagree.
    vars: HashMap<String, Option<Written>>,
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
    /// Every method name of the tree.
    method_names: HashSet<String>,
    /// File → its imports: `(path, alias)`, and whether a `go.mod` covers
    /// the file.
    imports: HashMap<FileId, (Vec<(String, String)>, bool)>,
}

/// What a type expression names.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum Ty {
    /// A named type of a package of the tree.
    Tree(usize, String),
    /// A dependency's type: import path, and the type's name (empty when
    /// only its origin is known: a field of another dependency's type).
    Dep(String, String),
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
        let mut text = text.to_string();
        let mut file = file;
        for _ in 0..HOPS {
            let (scope, name) = match text.split_once('.') {
                None => (vec![*self.package_of.get(&file)?], text.as_str()),
                Some((q, name)) => match self.qualifier(file, q)? {
                    Import::Tree(ps) => (ps, name),
                    Import::Dep(path) => {
                        // What a dependency's function returns may be any
                        // package's.
                        let ty = if name.ends_with(')') { "" } else { name };
                        return Some(Ty::Dep(path, ty.to_string()));
                    }
                },
            };
            let next = if let Some(f) = name.strip_suffix("()") {
                let p = self.sole(&scope, |p| p.results.contains_key(f))?;
                self.packages[p].results.get(f)?.clone()
            } else {
                let p = self.sole(&scope, |p| {
                    p.types.contains_key(name) || p.methods.contains_key(name)
                })?;
                match self.packages[p]
                    .types
                    .get(name)
                    .and_then(|d| d.alias.as_ref())
                {
                    Some(alias) => alias.clone(),
                    None => return Some(Ty::Tree(p, name.to_string())),
                }
            };
            (text, file) = next;
        }
        None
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
            for (p, t) in &level {
                let pkg = &self.packages[*p];
                let field = pkg.types.get(t).and_then(|d| d.fields.get(name));
                let method = pkg.methods.get(t).and_then(|m| m.get(name));
                let one = match (method, field) {
                    (Some(defs), _) => Member::Method {
                        package: *p,
                        owner: t.clone(),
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
            for (p, t) in &level {
                let Some(decl) = self.packages[*p].types.get(t) else {
                    // A type that is no struct cgg read fields of
                    // (`type A B`): it may have fields after all.
                    continue;
                };
                for (text, file) in &decl.embeds {
                    match self.read(text, *file) {
                        Some(Ty::Tree(p, t)) => {
                            if seen.insert((p, t.clone())) {
                                next.push((p, t));
                            }
                        }
                        Some(Ty::Dep(path, _)) => {
                            dep.get_or_insert(path);
                        }
                        None => unseen = true,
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
                    match self.read(text, *file) {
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
                        Some(Ty::Dep(path, t)) => out.push(Embedded {
                            path: format!("{path}.{t}"),
                            file: *file,
                        }),
                        None => {}
                    }
                }
            }
            level = next;
        }
        out
    }

    /// The type `fields` lead to from `ty`.
    fn walk(&self, mut ty: Ty, fields: &[String]) -> Option<Ty> {
        for field in fields {
            ty = match &ty {
                // A dependency's field is of its own or its dependencies'
                // types.
                Ty::Dep(path, _) => Ty::Dep(path.clone(), String::new()),
                Ty::Tree(p, t) => match self.member(*p, t, field)? {
                    Member::Field((text, file)) => self.read(&text, file)?,
                    Member::Dep(path) => Ty::Dep(path, String::new()),
                    Member::Method { .. } => return None,
                },
            };
        }
        Some(ty)
    }
}

impl Package {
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
        for ft in &f.field_types {
            let decl = self.types.entry(ft.owner.clone()).or_default();
            let new = Some((ft.type_name.clone(), f.file));
            match decl.fields.get_mut(&ft.field) {
                Some(old) => {
                    if old.as_ref().is_none_or(|(t, _)| *t != ft.type_name) {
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
                    if let Some(t) = go_result_type(&d.signature_hint) {
                        self.results.insert(name.to_string(), (t, f.file));
                    }
                }
                _ => {}
            }
        }
        for m in &f.module_types {
            let new = Some((m.type_name.clone(), f.file));
            match self.vars.get_mut(&m.var_name) {
                Some(old) if *old != new => *old = None,
                Some(_) => {}
                None => {
                    self.vars.insert(m.var_name.clone(), new);
                }
            }
        }
    }
}

/// A value and the fields read from it.
struct Chain {
    head: Head,
    fields: Vec<String>,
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
    /// The calls whose receiver leads through fields, by reference index.
    calls: Vec<(usize, Chain)>,
    /// One for each of `FileFacts::field_values`.
    values: Vec<Option<Handed>>,
    /// The reference count before the probes.
    before: usize,
}

/// Finds the calls written through fields, and adds a probe reference for
/// each chain's head.
pub(crate) fn open(facts: &mut FileFacts, types: &GoTypes) -> Chains {
    let mut out = Chains {
        before: facts.references.len(),
        ..Chains::default()
    };
    if facts.language != "go" || types.is_empty() {
        return out;
    }
    let mut copies: HashMap<&str, Vec<&cgg_core::ValueCopy>> = HashMap::new();
    for c in &facts.value_copies {
        copies.entry(c.name.as_str()).or_default().push(c);
    }
    if facts.field_values.is_empty()
        && !facts.references.iter().any(|r| candidate(&copies, r))
    {
        return out;
    }
    let mut opener = Opener {
        facts,
        types,
        copies,
        locals: crate::scope::FileLocals::build(facts),
        spans: SpanIndex::build(&facts.definitions),
        probes: HashMap::new(),
        added: Vec::new(),
    };
    for (i, r) in facts.references.iter().enumerate() {
        if candidate(&opener.copies, r)
            && let Some(head) =
                opener.follow(&r.receiver_hint, r.site_byte, r.site_line, false)
        {
            out.calls.push((i, head));
        }
    }
    for v in &facts.field_values {
        out.values.push(opener.field_value(v));
    }
    let mut added = opener.added;
    facts.references.append(&mut added);
    out
}

/// Whether [`open`] looks into a reference: one through a field, or
/// through a local copying a value.
fn candidate(copies: &HashMap<&str, Vec<&cgg_core::ValueCopy>>, r: &RefRecord) -> bool {
    !r.typed_receiver
        && !r.property_read
        && (r.receiver_hint.contains('.')
            || copies.contains_key(r.receiver_hint.as_str()))
}

struct Opener<'a> {
    facts: &'a FileFacts,
    types: &'a GoTypes,
    copies: HashMap<&'a str, Vec<&'a cgg_core::ValueCopy>>,
    locals: crate::scope::FileLocals,
    spans: SpanIndex,
    /// One probe for each name, function and binding: what it is typed as
    /// does not change between its uses.
    probes: HashMap<ProbeKey, usize>,
    added: Vec<RefRecord>,
}

impl Opener<'_> {
    /// The chain `receiver` is at `at`, back through the locals that copy
    /// a value. `short`: also one that is a name alone, or a package's
    /// variable.
    fn follow(
        &mut self,
        receiver: &str,
        mut at: u32,
        site_line: u32,
        short: bool,
    ) -> Option<Chain> {
        let mut segs: Vec<&str> = receiver.split('.').collect();
        if !segs.iter().all(|s| is_plain_ident(s)) {
            return None;
        }
        for _ in 0..HOPS {
            let bound = self.locals.binding_decl_at(segs[0], at);
            let Some(copy) = self.copies.get(segs[0]).and_then(|cs| {
                cs.iter()
                    .filter(|c| c.start_byte <= at && at < c.end_byte)
                    .max_by_key(|c| c.start_byte)
                    .filter(|c| {
                        bound.as_ref().is_some_and(|b| {
                            b.decl == c.decl_byte && b.start == c.start_byte
                        })
                    })
            }) else {
                break;
            };
            segs.splice(..1, copy.source.split('.'));
            at = copy.value_byte;
        }
        if segs.len() < 2 && !short {
            return None;
        }
        let bound = self.locals.binding_decl_at(segs[0], at);
        let mut fields: Vec<String> = segs[1..].iter().map(|s| s.to_string()).collect();
        // `pkg.Var.field.M()`. (`pkg.Var.M()` is `modules::resolve_go`'s.)
        if bound.is_none()
            && let Some(Import::Tree(ps)) = self.types.qualifier(self.facts.file, segs[0])
        {
            if fields.is_empty()
                || !short && fields.len() < 2 && segs.len() == receiver.split('.').count()
            {
                return None;
            }
            let types = self.types;
            let var = fields.remove(0);
            let ty = types
                .sole(&ps, |p| p.vars.contains_key(&var))
                .and_then(|p| types.packages[p].vars.get(&var)?.as_ref())
                .and_then(|(text, file)| types.read(text, *file))?;
            return Some(Chain {
                head: Head::Known(ty),
                fields,
            });
        }
        let key = (
            segs[0].to_string(),
            enclosing_def(self.facts, &self.spans, at).map(|d| d.start_byte),
            bound.map(|b| (b.decl, b.start)),
        );
        let added = &mut self.added;
        let probe = *self.probes.entry(key).or_insert_with(|| {
            added.push(RefRecord {
                name: PROBE.to_string(),
                receiver_hint: segs[0].to_string(),
                site_line,
                site_byte: at,
                ..RefRecord::default()
            });
            added.len() - 1
        });
        Some(Chain {
            head: Head::Probe(probe),
            fields,
        })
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
        let value = if v.through.is_empty() {
            if bound {
                return None;
            }
            Handler::Function(functions(&[*types.package_of.get(&file)?])?)
        } else {
            match types.qualifier(file, &v.through).filter(|_| !bound) {
                Some(Import::Tree(ps)) => Handler::Function(functions(&ps)?),
                Some(Import::Dep(_)) => return None,
                None if types.method_names.contains(&v.name) => Handler::Method(
                    self.follow(&v.through, v.site_byte, v.site_line, true)?,
                ),
                None => return None,
            }
        };
        let owner = if v.assigned {
            self.follow(&v.owner, v.site_byte, v.site_line, true)?
        } else {
            Chain {
                head: Head::Known(types.read(&v.owner, file)?),
                fields: Vec::new(),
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
        types.walk(head?, &c.fields)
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
        let (Some(targets), Some(Ty::Dep(path, ty))) = (targets, follow(h.owner)) else {
            return false;
        };
        v.owner = format!("{path}.{ty}");
        v.targets = targets;
        true
    });
    let mut read: HashMap<String, Option<Ty>> = HashMap::new();
    let mut calls = chains.calls.into_iter().peekable();
    for i in 0..facts.references.len() {
        let ty = match calls.next_if(|(at, _)| *at == i) {
            Some((_, chain)) => follow(chain),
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
            Ty::Dep(path, name) => {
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
                    facts.ns_calls.insert(i, NsCall { qn, defs });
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
                    facts.ns_calls.insert(i, NsCall { qn, defs: vec![] });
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
