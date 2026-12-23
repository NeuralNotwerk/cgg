//! Julia: which function `M.f()` names.
//!
//! A module's code may be spread over files: `include("x.jl")` runs the
//! file in the module around it, so a module's functions, submodules and
//! `using`s are those of every file its body includes. `M` is read where the
//! call is written: a submodule, the module itself, a name an `import` or
//! `using` binds, or a submodule a `using`d module exports. A path without
//! leading dots (`using Pkg`) names a package, `src/Pkg.jl` of the tree. The
//! methods other modules add (`M.f(x::T) = …`, or `f` after `import M: f`)
//! are the function's as well. The answer goes on the reference
//! ([`FileFacts::ns_calls`]); a path that leads nowhere in the tree leaves
//! the call as it was.
//!
//! A bare `f()` in a module's code is read there too: the module's own
//! function or one an import names, then what the modules it is `using`
//! export (`@reexport using` included). A name none of them holds is no
//! function of the tree, unless the module `include`s or is `using`
//! something the tree does not show. Code in no module keeps the reading by
//! file.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cgg_core::{FileFacts, ImportRecord, JuliaScopes, NsCall, ids::FileId};

/// How deep a chain of `include`s, or of imports that lead to imports, is
/// followed.
const MAX_DEPTH: u8 = 16;

/// Places a file's or a module's code is put in, on average: files that
/// include each other's trees would otherwise repeat without end.
const MAX_PLACES_PER_REGION: usize = 8;

/// A part of a file whose statements belong to one module: the body of a
/// module it declares, or (`None`) what is outside them all.
type Region = (usize, Option<usize>);

/// Where a definition is: its file's index and its own.
type Def = (usize, usize);

#[derive(Default)]
struct Module<'a> {
    name: &'a str,
    parent: Option<usize>,
    children: HashMap<&'a str, Vec<usize>>,
    /// Its own functions, by name.
    functions: HashMap<&'a str, Vec<Def>>,
    /// Methods other modules add to its functions.
    added: HashMap<&'a str, Vec<Def>>,
    imports: Vec<&'a ImportRecord>,
    exports: HashSet<&'a str>,
    /// The imports it exports as well (`@reexport using M`).
    reexports: Vec<&'a ImportRecord>,
    /// It `include`s a file the tree does not show.
    partial: bool,
    regions: Vec<Region>,
}

/// What a bare name is in a module.
#[derive(Clone, PartialEq, Eq)]
enum Bare {
    /// A function's methods, and whether the reading is in doubt: a module
    /// outside the tree has more of them, or the export is computed.
    Found(Vec<Def>, bool),
    /// No function of the tree.
    Absent,
    /// Something the tree does not show may bring it in.
    Unknown,
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    /// The name of every module of the tree.
    names: HashSet<&'a str>,
    /// The Julia files, by path.
    by_path: HashMap<PathBuf, usize>,
    modules: Vec<Module<'a>>,
    /// The modules a region is a part of: several when its file is
    /// included from several places.
    of_region: HashMap<Region, Vec<usize>>,
    /// Packages by name: the directory holding `src/`, and the module.
    packages: HashMap<&'a str, Vec<(PathBuf, usize)>>,
    places_left: usize,
    /// A module that computes its exports counts as exporting each function.
    computed_exports: Cell<bool>,
}

fn scopes(f: &FileFacts) -> &JuliaScopes {
    static NONE: JuliaScopes = JuliaScopes {
        modules: Vec::new(),
        includes: Vec::new(),
        exports: Vec::new(),
        reexports: Vec::new(),
    };
    f.julia_scopes.as_deref().unwrap_or(&NONE)
}

/// The innermost module of the file around a byte.
fn module_at(f: &FileFacts, at: u32) -> Option<usize> {
    scopes(f)
        .modules
        .iter()
        .rposition(|m| m.start_byte <= at && at < m.end_byte)
}

/// The module a module is written in.
fn module_around(f: &FileFacts, module: usize) -> Option<usize> {
    let all = &scopes(f).modules;
    let m = &all[module];
    all[..module]
        .iter()
        .rposition(|o| o.start_byte < m.start_byte && m.end_byte <= o.end_byte)
}

/// `include`d and scanned paths compared as written, `.` and `..` folded.
fn normal(p: &Path) -> PathBuf {
    crate::cross_file::normalize_lexically(p)
}

/// A dotted path split into its leading dots and its names.
fn split_path(path: &str) -> (usize, Vec<&str>) {
    let path = path.trim();
    let names = path.trim_start_matches('.');
    let dots = path.len() - names.len();
    (dots, names.split('.').map(str::trim).collect())
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let files: Vec<usize> = (0..facts.len())
            .filter(|&i| facts[i].language == "julia")
            .collect();
        let mut t = Tree {
            facts,
            names: files
                .iter()
                .flat_map(|&i| &scopes(&facts[i]).modules)
                .map(|m| m.name.as_str())
                .collect(),
            by_path: files.iter().map(|&i| (normal(&facts[i].path), i)).collect(),
            modules: Vec::new(),
            of_region: HashMap::new(),
            packages: HashMap::new(),
            places_left: files
                .iter()
                .map(|&i| (1 + scopes(&facts[i]).modules.len()) * MAX_PLACES_PER_REGION)
                .sum(),
            computed_exports: Cell::new(false),
        };
        let included: HashSet<usize> = files
            .iter()
            .flat_map(|&i| scopes(&facts[i]).includes.iter().map(move |(p, _)| (i, p)))
            .filter_map(|(i, p)| t.included_file(i, p).filter(|&to| to != i))
            .collect();
        // A file nothing includes starts a program (or a package) of its
        // own. One only a cycle includes is reached from none.
        for &i in &files {
            if !included.contains(&i) {
                t.start(i);
            }
        }
        for &i in &files {
            if !t.of_region.contains_key(&(i, None)) {
                t.start(i);
            }
        }
        t.find_packages();
        t.collect_added();
        t
    }

    fn included_file(&self, from: usize, path: &str) -> Option<usize> {
        let dir = self.facts[from].path.parent()?;
        self.by_path.get(&normal(&dir.join(path))).copied()
    }

    fn start(&mut self, file: usize) {
        let main = self.modules.len();
        self.modules.push(Module::default());
        self.place((file, None), main, 0);
    }

    /// Adds what a region holds to a module, and what its `include`s hold.
    fn place(&mut self, region: Region, module: usize, depth: u8) {
        let of = self.of_region.entry(region).or_default();
        if of.contains(&module) || depth > MAX_DEPTH || self.places_left == 0 {
            return;
        }
        of.push(module);
        self.places_left -= 1;
        let facts = self.facts;
        let (file, within) = region;
        let f = &facts[file];
        let s = scopes(f);
        let m = &mut self.modules[module];
        m.regions.push(region);
        m.imports.extend(
            f.imports
                .iter()
                .filter(|i| module_at(f, i.site_byte) == within),
        );
        m.reexports.extend(f.imports.iter().filter(|i| {
            module_at(f, i.site_byte) == within
                && s.reexports
                    .iter()
                    .any(|(from, to)| *from <= i.site_byte && i.site_byte < *to)
        }));
        m.exports.extend(
            s.exports
                .iter()
                .filter(|(_, at)| module_at(f, *at) == within)
                .map(|(n, _)| n.as_str()),
        );
        // The definitions come in source order, an outer one first.
        let mut outer_end = 0;
        for (di, d) in f.definitions.iter().enumerate() {
            let nested = d.start_byte < outer_end;
            outer_end = outer_end.max(d.end_byte);
            if !nested
                && !d.simple_name.contains('.')
                && module_at(f, d.start_byte) == within
            {
                m.functions
                    .entry(d.simple_name.as_str())
                    .or_default()
                    .push((file, di));
            }
        }
        for (mi, inner) in s.modules.iter().enumerate() {
            if module_around(f, mi) != within {
                continue;
            }
            let child = self.modules.len();
            self.modules.push(Module {
                name: &inner.name,
                parent: Some(module),
                ..Module::default()
            });
            self.modules[module]
                .children
                .entry(&inner.name)
                .or_default()
                .push(child);
            self.place((file, Some(mi)), child, depth);
        }
        for (path, at) in &s.includes {
            if module_at(f, *at) != within {
                continue;
            }
            match self.included_file(file, path) {
                Some(to) => self.place((to, None), module, depth + 1),
                None => self.modules[module].partial = true,
            }
        }
    }

    /// `src/Name.jl` declaring `module Name` is the package `Name`.
    fn find_packages(&mut self) {
        let facts = self.facts;
        for (path, &i) in &self.by_path {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(dir) = path.parent().filter(|d| d.ends_with("src")) else {
                continue;
            };
            let Some((mi, m)) =
                scopes(&facts[i])
                    .modules
                    .iter()
                    .enumerate()
                    .find(|(mi, m)| {
                        m.name == name && module_around(&facts[i], *mi).is_none()
                    })
            else {
                continue;
            };
            if let Some([one]) = self.of_region.get(&(i, Some(mi))).map(Vec::as_slice) {
                let root = dir.parent().unwrap_or(dir).to_path_buf();
                self.packages
                    .entry(m.name.as_str())
                    .or_default()
                    .push((root, *one));
            }
        }
    }

    /// The package `name` as a module of `from` loads it: the tree's one
    /// of that name, or the one whose directory holds the caller.
    fn package(&self, from: usize, name: &str) -> Option<usize> {
        match self.packages.get(name)?.as_slice() {
            [(_, m)] => Some(*m),
            several => {
                let (file, _) = *self.modules[from].regions.first()?;
                let at = normal(&self.facts[file].path);
                several
                    .iter()
                    .filter(|(root, _)| at.starts_with(root))
                    .max_by_key(|(root, _)| root.components().count())
                    .map(|(_, m)| *m)
            }
        }
    }

    /// The module a path of an import names, read in module `from`.
    fn module_path(&self, from: usize, path: &str, depth: u8) -> Option<usize> {
        let (dots, names) = split_path(path);
        self.walk(from, dots, &names, depth)
    }

    fn walk(&self, from: usize, dots: usize, names: &[&str], depth: u8) -> Option<usize> {
        let (first, rest) = names.split_first()?;
        let mut at = if dots > 0 {
            let mut base = from;
            for _ in 1..dots {
                base = self.modules[base].parent?;
            }
            if first.is_empty() {
                return Some(base);
            }
            self.named(base, first, depth)?
        } else if *first == "Main" {
            self.root(from)
        } else {
            self.package(from, first)?
        };
        for n in rest {
            at = self.named(at, n, depth)?;
        }
        Some(at)
    }

    fn root(&self, mut m: usize) -> usize {
        while let Some(p) = self.modules[m].parent {
            m = p;
        }
        m
    }

    /// The module `name` means inside module `at`.
    fn named(&self, at: usize, name: &str, depth: u8) -> Option<usize> {
        if depth > MAX_DEPTH {
            return None;
        }
        let m = &self.modules[at];
        if let Some(children) = m.children.get(name) {
            return match children.as_slice() {
                [one] => Some(*one),
                _ => None,
            };
        }
        if m.name == name {
            return Some(at);
        }
        if m.parent.is_none() && name == "Main" {
            return Some(at);
        }
        for i in m.imports.iter().filter(|i| i.alias == name) {
            let found = match i.kind.as_str() {
                "using" | "import" | "import-name" => {
                    self.module_path(at, &i.path, depth + 1)
                }
                _ => None,
            };
            if found.is_some_and(|f| f != at) {
                return found;
            }
        }
        self.used(at, name, depth)
            .find_map(|u| self.named(u, name, depth + 1))
    }

    /// The modules `using` opens in module `at` that export `name`.
    fn used<'s>(
        &'s self,
        at: usize,
        name: &'s str,
        depth: u8,
    ) -> impl Iterator<Item = usize> + 's {
        self.modules[at]
            .imports
            .iter()
            .filter(|i| i.kind == "using")
            .filter_map(move |i| {
                let u = self.module_path(at, &i.path, depth + 1)?;
                (u != at && self.exported(u, name, &mut HashSet::new())).then_some(u)
            })
    }

    /// Whether module `m` exports `name`, itself or by `@reexport`.
    fn exported(&self, m: usize, name: &str, seen: &mut HashSet<usize>) -> bool {
        if !seen.insert(m) {
            return false;
        }
        let of = &self.modules[m];
        of.exports.contains(name)
            // `@eval export $name`: it may be any of its functions.
            || self.computed_exports.get()
                && of.exports.contains("")
                && of.functions.contains_key(name)
            || of.reexports.iter().any(|i| {
                if i.kind != "using" {
                    return i.alias == name;
                }
                self.module_path(m, &i.path, 0)
                    .is_some_and(|u| self.exported(u, name, seen))
            })
    }

    /// Whether an import of module `at` leads to a module that has the name
    /// of one of the tree but that the tree does not lead to: what it brings
    /// in is not known.
    fn unclear(&self, at: usize, import: &ImportRecord) -> bool {
        let path = match import.kind.as_str() {
            "using" => import.path.as_str(),
            "import-name" => match import.path.rsplit_once('.') {
                Some((path, _)) => path,
                None => return false,
            },
            _ => return false,
        };
        let last = path.rsplit('.').next().unwrap_or(path);
        self.names.contains(last) && self.module_path(at, path, 0).is_none()
    }

    /// Whether everything that can bring a name into module `at` is read.
    fn whole(&self, at: usize) -> bool {
        let mut seen = HashSet::from([at]);
        let mut open = vec![at];
        while let Some(m) = open.pop() {
            let of = &self.modules[m];
            // What a used module imports reaches no further, except what it
            // exports again.
            let imports = if m == at { &of.imports } else { &of.reexports };
            if of.partial || imports.iter().any(|i| self.unclear(m, i)) {
                return false;
            }
            open.extend(
                imports
                    .iter()
                    .filter(|i| i.kind == "using")
                    .filter_map(|i| self.module_path(m, &i.path, 0))
                    .filter(|u| seen.insert(*u)),
            );
        }
        self.places_left > 0
    }

    /// The function a bare `name` is in code of module `at`.
    fn bare(&self, at: usize, name: &str) -> Bare {
        let mut computed = false;
        let mut found = self.owner_of(at, name, 0);
        if found.is_none() {
            self.computed_exports.set(true);
            found = self.owner_of(at, name, 0);
            self.computed_exports.set(false);
            computed = found.is_some();
        }
        if let Some((owner, own)) = found {
            // `import Base: show` then `show(x) = …`: `Base` has more
            // methods of it than the tree shows.
            let outside = self.modules[owner].imports.iter().any(|i| {
                matches!(i.kind.as_str(), "import-name" | "import") && i.alias == own
            });
            return Bare::Found(self.methods_of(owner, own), outside || computed);
        }
        if self.whole(at) {
            Bare::Absent
        } else {
            Bare::Unknown
        }
    }

    /// The module whose function `name` is inside module `at`, and the
    /// name it has there.
    fn owner_of<'n>(
        &'n self,
        at: usize,
        name: &'n str,
        depth: u8,
    ) -> Option<(usize, &'n str)> {
        if depth > MAX_DEPTH {
            return None;
        }
        let m = &self.modules[at];
        // `import M: f` then `f(x) = …` adds a method to `M.f`.
        for i in m.imports.iter().filter(|i| i.alias == name) {
            if matches!(i.kind.as_str(), "import-name" | "import")
                && let Some((path, last)) = i.path.rsplit_once('.')
                && let Some(from) = self.imported_from(at, path, depth)
                && from != at
            {
                return self.owner_of(from, last, depth + 1);
            }
        }
        if m.functions.contains_key(name) {
            return Some((at, name));
        }
        self.used(at, name, depth)
            .find_map(|u| self.owner_of(u, name, depth + 1))
    }

    /// The module before the last name of an import path: `..` of `..f`
    /// keeps its dots.
    fn imported_from(&self, at: usize, path: &str, depth: u8) -> Option<usize> {
        if path.chars().all(|c| c == '.') {
            // `.f` names the module itself, `..f` its parent: one of the
            // dots separated the last name.
            return self.walk(at, path.len() + 1, &[""], depth + 1);
        }
        self.module_path(at, path, depth + 1)
    }

    /// Methods written outside the module that owns their function.
    fn collect_added(&mut self) {
        let mut added: Vec<(usize, String, Def)> = Vec::new();
        for at in 0..self.modules.len() {
            for &(file, within) in &self.modules[at].regions {
                let f = &self.facts[file];
                for (di, d) in f.definitions.iter().enumerate() {
                    let Some((path, name)) = d.simple_name.rsplit_once('.') else {
                        continue;
                    };
                    if module_at(f, d.start_byte) != within {
                        continue;
                    }
                    if let Some(owner) = self.written(at, path)
                        && let Some((o, n)) = self.owner_of(owner, name, 0)
                    {
                        added.push((o, n.to_string(), (file, di)));
                    }
                }
            }
            for (name, defs) in &self.modules[at].functions {
                if let Some((o, n)) = self.owner_of(at, name, 0)
                    && o != at
                {
                    added.extend(defs.iter().map(|d| (o, n.to_string(), *d)));
                }
            }
        }
        for (o, name, def) in added {
            let m = &mut self.modules[o];
            if let Some((&name, _)) = m.functions.get_key_value(name.as_str()) {
                let slot = m.added.entry(name).or_default();
                if !slot.contains(&def) {
                    slot.push(def);
                }
            }
        }
    }

    /// The module a dotted path written in code names (`A.B` of `A.B.f()`).
    fn written(&self, at: usize, path: &str) -> Option<usize> {
        let mut names = path.split('.').map(str::trim);
        let mut m = self.named(at, names.next()?, 0)?;
        for n in names {
            m = self.named(m, n, 0)?;
        }
        Some(m)
    }

    /// The methods `path.name` names in code of module `at`, in order.
    fn methods(&self, at: usize, path: &str, name: &str) -> Vec<Def> {
        let Some((owner, name)) = self
            .written(at, path)
            .and_then(|m| self.owner_of(m, name, 0))
        else {
            return Vec::new();
        };
        self.methods_of(owner, name)
    }

    fn methods_of(&self, owner: usize, name: &str) -> Vec<Def> {
        let m = &self.modules[owner];
        let mut out: Vec<Def> = m
            .functions
            .get(name)
            .into_iter()
            .chain(m.added.get(name))
            .flatten()
            .copied()
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// Whether a function around the byte `at` defines a function `name` in its
/// body: the name is that local one in the whole body, before the
/// definition too.
fn local_function(f: &FileFacts, name: &str, at: u32) -> bool {
    f.definitions
        .iter()
        .filter(|d| d.simple_name == name)
        .any(|d| {
            f.definitions.iter().any(|o| {
                o.start_byte < d.start_byte
                    && d.end_byte <= o.end_byte
                    && o.start_byte <= at
                    && at < o.end_byte
            })
        })
}

/// What `answers` of the places a file is included from agree on.
fn agreed(mut answers: Vec<Bare>) -> Option<Bare> {
    if answers.iter().any(|a| matches!(a, Bare::Found(..))) {
        answers.retain(|a| matches!(a, Bare::Found(..)));
    }
    let first = answers.pop()?;
    (first != Bare::Unknown && answers.iter().all(|a| *a == first)).then_some(first)
}

/// Settles the calls written through a module path, and the bare calls in a
/// module's code, in every Julia file.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts
        .iter()
        .any(|f| f.language == "julia" && f.julia_scopes.is_some())
    {
        return;
    }
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    let mut base: Vec<(usize, usize)> = Vec::new();
    {
        let facts = &*facts;
        let julia = || {
            facts
                .iter()
                .enumerate()
                .filter(|(_, f)| f.language == "julia")
        };
        let defined: HashSet<&str> = julia()
            .flat_map(|(_, f)| &f.definitions)
            .map(|d| d.simple_name.as_str())
            .collect();
        let builtin = cgg_core::stdlib::stdlib_names("julia");
        let tree = Tree::build(facts);
        let mut known: HashMap<(usize, &str), Bare> = HashMap::new();
        for (fi, f) in julia() {
            let locals = crate::scope::FileLocals::build(f);
            for (ri, r) in f.references.iter().enumerate() {
                let plain = |s: &str| {
                    !s.is_empty()
                        && s.chars().all(|c| c.is_alphanumeric() || "_!.".contains(c))
                };
                if !r.receiver_hint.is_empty() || !plain(&r.name) {
                    continue;
                }
                let head = r.name.split('.').next().unwrap_or(&r.name);
                let places = tree
                    .of_region
                    .get(&(fi, module_at(f, r.site_byte)))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                let (name, answer) = if let Some((path, name)) = r.name.rsplit_once('.') {
                    if locals.binds(head, r.site_byte) {
                        continue;
                    }
                    let found = places
                        .iter()
                        .map(|&m| tree.methods(m, path, name))
                        .filter(|d| !d.is_empty())
                        .map(|d| Bare::Found(d, false))
                        .collect();
                    (name, agreed(found))
                } else {
                    let name = r.name.as_str();
                    // Code in no module is a script's.
                    if !defined.contains(name)
                        || !places.iter().any(|&m| tree.modules[m].parent.is_some())
                        || locals.binds(name, r.site_byte)
                        || local_function(f, name, r.site_byte)
                    {
                        continue;
                    }
                    let found = places
                        .iter()
                        .map(|&m| {
                            known
                                .entry((m, name))
                                .or_insert_with(|| tree.bare(m, name))
                                .clone()
                        })
                        .collect();
                    (name, agreed(found))
                };
                let (defs, doubt) = match answer {
                    Some(Bare::Found(defs, doubt)) => (defs, doubt),
                    Some(Bare::Absent) if builtin.is_some_and(|b| b.contains(name)) => {
                        base.push((fi, ri));
                        continue;
                    }
                    Some(Bare::Absent) => (Vec::new(), false),
                    _ => continue,
                };
                // A type's name also calls the constructor Julia writes.
                let of_type = defs
                    .iter()
                    .any(|(file, _)| facts[*file].type_names.iter().any(|t| t == name));
                let doubtful = doubt || of_type;
                // An outer constructor calls that one or another method,
                // not itself.
                let itself = |&&(file, di): &&Def| {
                    let d = &facts[file].definitions[di];
                    file == fi && d.start_byte <= r.site_byte && r.site_byte < d.end_byte
                };
                let others: Vec<Def> = defs
                    .iter()
                    .filter(|d| !(of_type && itself(d)))
                    .copied()
                    .collect();
                if others.is_empty() && !defs.is_empty() {
                    continue;
                }
                let defs: Vec<(FileId, u32)> = others
                    .iter()
                    .map(|&(file, di)| {
                        (facts[file].file, facts[file].definitions[di].start_byte)
                    })
                    .collect();
                let qn = match places {
                    [m, ..] if name == r.name => {
                        format!("{}.{name}", tree.modules[*m].name)
                    }
                    _ => r.name.clone(),
                };
                answers.push((fi, ri, NsCall { qn, defs, doubtful }));
            }
        }
    }
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, ri) in base {
        facts[fi].dep_receivers.insert(ri, "Base".to_string());
    }
}
