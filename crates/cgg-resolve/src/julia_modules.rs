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

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cgg_core::{FileFacts, ImportRecord, JuliaScopes, NsCall, ids::FileId};

/// How deep a chain of `include`s, or of imports that lead to imports, is
/// followed.
const MAX_DEPTH: u8 = 16;

/// `include`s followed per Julia file of the tree, on average: files that
/// include each other's trees would otherwise repeat without end.
const MAX_PLACES_PER_FILE: usize = 8;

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
    regions: Vec<Region>,
}

struct Tree<'a> {
    facts: &'a [FileFacts],
    /// The Julia files, by path.
    by_path: HashMap<PathBuf, usize>,
    modules: Vec<Module<'a>>,
    /// The modules a region is a part of: several when its file is
    /// included from several places.
    of_region: HashMap<Region, Vec<usize>>,
    /// Packages by name: the directory holding `src/`, and the module.
    packages: HashMap<&'a str, Vec<(PathBuf, usize)>>,
    places_left: usize,
}

fn scopes(f: &FileFacts) -> &JuliaScopes {
    static NONE: JuliaScopes = JuliaScopes {
        modules: Vec::new(),
        includes: Vec::new(),
        exports: Vec::new(),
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
            by_path: files.iter().map(|&i| (normal(&facts[i].path), i)).collect(),
            modules: Vec::new(),
            of_region: HashMap::new(),
            packages: HashMap::new(),
            places_left: files.len() * MAX_PLACES_PER_FILE,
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
            if module_at(f, *at) == within
                && let Some(to) = self.included_file(file, path)
            {
                self.place((to, None), module, depth + 1);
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
                (u != at && self.modules[u].exports.contains(name)).then_some(u)
            })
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

/// Settles the calls written through a module path in every Julia file.
pub fn settle(facts: &mut [FileFacts]) {
    let dotted = |f: &FileFacts| {
        f.language == "julia" && f.references.iter().any(|r| r.name.contains('.'))
    };
    if !facts
        .iter()
        .any(|f| f.language == "julia" && f.julia_scopes.is_some())
        || !facts.iter().any(dotted)
    {
        return;
    }
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    {
        let facts = &*facts;
        let tree = Tree::build(facts);
        for (fi, f) in facts.iter().enumerate().filter(|(_, f)| dotted(f)) {
            let locals = crate::scope::FileLocals::build(f);
            for (ri, r) in f.references.iter().enumerate() {
                let Some((path, name)) = r.name.rsplit_once('.') else {
                    continue;
                };
                let plain = |s: &str| {
                    !s.is_empty()
                        && s.chars().all(|c| c.is_alphanumeric() || "_!.".contains(c))
                };
                let head = path.split('.').next().unwrap_or(path);
                if !r.receiver_hint.is_empty()
                    || !plain(path)
                    || locals.binds(head, r.site_byte)
                {
                    continue;
                }
                let within = module_at(f, r.site_byte);
                let mut found: Vec<Vec<Def>> = tree
                    .of_region
                    .get(&(fi, within))
                    .into_iter()
                    .flatten()
                    .map(|&m| tree.methods(m, path, name))
                    .filter(|d| !d.is_empty())
                    .collect();
                found.sort_unstable();
                found.dedup();
                // The places that include the file read the path apart.
                let [defs] = found.as_slice() else {
                    continue;
                };
                // A type's name also calls the constructor Julia writes.
                let doubtful = defs
                    .iter()
                    .any(|(file, _)| facts[*file].type_names.iter().any(|t| t == name));
                let defs: Vec<(FileId, u32)> = defs
                    .iter()
                    .map(|&(file, di)| {
                        (facts[file].file, facts[file].definitions[di].start_byte)
                    })
                    .collect();
                answers.push((
                    fi,
                    ri,
                    NsCall {
                        qn: r.name.clone(),
                        defs,
                        doubtful,
                    },
                ));
            }
        }
    }
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
}
