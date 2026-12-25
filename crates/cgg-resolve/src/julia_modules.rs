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
//! something the tree does not show. Code in no module reads the functions of
//! its file and those it `include`s, and keeps the reading by file for the
//! rest.
//!
//! A function's methods are told apart by what a call passes: how many
//! arguments, and those whose type is certain ([`Shapes::takes`]). A call of
//! a value of a type of the tree (`m::Model`, then `m(x)`) reaches the
//! methods `(m::Model)(x) = …`.

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use cgg_core::{
    FileFacts, ImportRecord, JuliaCall, JuliaMethod, JuliaScopes, JuliaType, NsCall,
    ids::FileId,
};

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
    /// The types it declares.
    types: HashMap<&'a str, &'a JuliaType>,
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
    facts: Vec<&'a FileFacts>,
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
        types: Vec::new(),
        generics: Vec::new(),
        methods: Vec::new(),
        calls: Vec::new(),
        deferred: Vec::new(),
        extends: Vec::new(),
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
    fn build(facts: Vec<&'a FileFacts>) -> Self {
        let files: Vec<usize> = (0..facts.len())
            .filter(|&i| facts[i].language == "julia")
            .collect();
        let mut t = Tree {
            names: files
                .iter()
                .flat_map(|&i| &scopes(facts[i]).modules)
                .map(|m| m.name.as_str())
                .collect(),
            by_path: files.iter().map(|&i| (normal(&facts[i].path), i)).collect(),
            modules: Vec::new(),
            of_region: HashMap::new(),
            packages: HashMap::new(),
            places_left: files
                .iter()
                .map(|&i| (1 + scopes(facts[i]).modules.len()) * MAX_PLACES_PER_REGION)
                .sum(),
            computed_exports: Cell::new(false),
            facts,
        };
        let included: HashSet<usize> = files
            .iter()
            .flat_map(|&i| scopes(t.facts[i]).includes.iter().map(move |(p, _)| (i, p)))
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
        let (file, within) = region;
        let f = self.facts[file];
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
        for t in &s.types {
            if module_at(f, t.start_byte) == within {
                m.types.entry(&t.name).or_insert(t);
            }
        }
        for (name, at) in &s.generics {
            if module_at(f, *at) == within {
                m.functions.entry(name).or_default();
            }
        }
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
        for (path, &i) in &self.by_path {
            let Some(name) = path.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(dir) = path.parent().filter(|d| d.ends_with("src")) else {
                continue;
            };
            let f = self.facts[i];
            let Some((mi, m)) = scopes(f)
                .modules
                .iter()
                .enumerate()
                .find(|(mi, m)| m.name == name && module_around(f, *mi).is_none())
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

    /// The dotted path of a module, empty for code in none.
    fn path_of(&self, mut m: usize) -> String {
        let mut names = Vec::new();
        while let Some(p) = self.modules[m].parent {
            names.push(self.modules[m].name);
            m = p;
        }
        names.reverse();
        names.join(".")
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

    /// The module that declares the type `name` means inside module `at`,
    /// and its name there.
    fn owner_of_type(
        &self,
        at: usize,
        name: &str,
        depth: u8,
    ) -> Option<(usize, &'a str)> {
        if depth > MAX_DEPTH || name.is_empty() {
            return None;
        }
        let m = &self.modules[at];
        if let Some((&name, _)) = m.types.get_key_value(name) {
            return Some((at, name));
        }
        for i in m.imports.iter().filter(|i| i.alias == name) {
            if matches!(i.kind.as_str(), "import-name" | "import")
                && let Some((path, last)) = i.path.rsplit_once('.')
            {
                let from = self.imported_from(at, path, depth).filter(|f| *f != at)?;
                return self.owner_of_type(from, last, depth + 1);
            }
        }
        self.used(at, name, depth)
            .find_map(|u| self.owner_of_type(u, name, depth + 1))
    }

    /// The one module of the tree that declares a type `name`.
    fn only_owner_of_type(&self, name: &str) -> Option<(usize, &'a str)> {
        let mut found = self
            .modules
            .iter()
            .enumerate()
            .filter_map(|(i, m)| Some((i, *m.types.get_key_value(name)?.0)));
        found.next().filter(|_| found.next().is_none())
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
                let f = self.facts[file];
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

/// The types a literal has: its own and those above it.
const LITERAL_TYPES: &[(&str, &[&str])] = &[
    ("String", &["AbstractString"]),
    ("Int", &["Int64", "Signed", "Integer", "Real", "Number"]),
    ("Int64", &["Int", "Signed", "Integer", "Real", "Number"]),
    ("Float64", &["AbstractFloat", "Real", "Number"]),
    ("Bool", &["Integer", "Real", "Number"]),
    ("Char", &["AbstractChar"]),
    ("Symbol", &[]),
    ("Nothing", &[]),
];

/// Types of Julia's own that a value of a literal's type is one of only when
/// [`LITERAL_TYPES`] says so.
const JULIA_TYPES: &[&str] = &[
    "String",
    "AbstractString",
    "Int",
    "Int64",
    "Signed",
    "Unsigned",
    "Integer",
    "Real",
    "Number",
    "Float64",
    "AbstractFloat",
    "Bool",
    "Char",
    "AbstractChar",
    "Symbol",
    "Nothing",
    "Function",
    "Type",
    "Module",
    "Expr",
    "Regex",
    "IO",
    "Tuple",
    "NamedTuple",
    "Dict",
    "AbstractDict",
    "Vector",
    "Matrix",
    "Array",
    "AbstractVector",
    "AbstractMatrix",
    "AbstractArray",
];

/// Those of [`JULIA_TYPES`] nothing can be declared a subtype of.
const FINAL_TYPES: &[&str] = &[
    "String",
    "Int",
    "Int64",
    "Float64",
    "Bool",
    "Char",
    "Symbol",
    "Nothing",
    "Type",
    "Module",
    "Expr",
    "Regex",
    "Tuple",
    "NamedTuple",
    "Dict",
    "Vector",
    "Matrix",
    "Array",
];

/// The last name of a type as written: `Dense` of `Flux.Dense{T}`.
fn base(written: &str) -> &str {
    let t = written.split('{').next().unwrap_or(written).trim();
    t.rsplit('.').next().unwrap_or(t)
}

/// What the methods of the tree take, and its types.
struct Shapes<'a> {
    methods: HashMap<(usize, u32), &'a JuliaMethod>,
    starts: Vec<&'a FileFacts>,
    types: HashMap<&'a str, Vec<&'a JuliaType>>,
    /// The methods `(m::T)(x) = …`, by the module that declares `T` and
    /// its name there.
    callable: HashMap<(usize, &'a str), Vec<Def>>,
}

impl<'a> Shapes<'a> {
    fn build(tree: &Tree<'a>) -> Self {
        let facts = &tree.facts;
        let mut s = Shapes {
            methods: HashMap::new(),
            starts: facts.to_vec(),
            types: HashMap::new(),
            callable: HashMap::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            let scopes = scopes(f);
            for t in &scopes.types {
                s.types.entry(&t.name).or_default().push(t);
            }
            for m in &scopes.methods {
                s.methods.insert((fi, m.start_byte), m);
            }
            if scopes.methods.iter().all(|m| m.called_type.is_empty()) {
                continue;
            }
            for (di, d) in f.definitions.iter().enumerate() {
                let Some(m) = s
                    .methods
                    .get(&(fi, d.start_byte))
                    .filter(|m| !m.called_type.is_empty())
                else {
                    continue;
                };
                let places = tree.of_region.get(&(fi, module_at(f, d.start_byte)));
                for &at in places.into_iter().flatten() {
                    if let Some(of) = tree
                        .owner_of_type(at, &m.called_type, 0)
                        .or_else(|| tree.only_owner_of_type(&m.called_type))
                    {
                        let defs = s.callable.entry(of).or_default();
                        if !defs.contains(&(fi, di)) {
                            defs.push((fi, di));
                        }
                    }
                }
            }
        }
        s
    }

    /// The one type of the tree of a name.
    fn only(&self, name: &str) -> Option<&'a JuliaType> {
        match self.types.get(name)?.as_slice() {
            [one] => Some(one),
            _ => None,
        }
    }

    /// Whether every type of the tree of a name is a `struct`, which has no
    /// subtypes.
    fn concrete(&self, name: &str) -> bool {
        self.types
            .get(name)
            .is_some_and(|all| all.iter().all(|t| !t.is_abstract))
    }

    /// Whether a method can take a call: `false` only when its count of
    /// arguments or a type that is certain rules it out. A call whose types
    /// are not known may be to any method that takes its count.
    fn takes(&self, (file, di): Def, call: &JuliaCall) -> bool {
        let at = self.starts[file].definitions[di].start_byte;
        let Some(m) = self.methods.get(&(file, at)) else {
            return true;
        };
        m.braces == call.braces
            && m.max.is_none_or(|max| call.args <= max)
            && (call.open || call.args >= m.required)
            && call
                .types
                .iter()
                .zip(&m.types)
                .all(|(arg, param)| self.fits(arg, param))
    }

    /// Whether a value of type `arg` may be one of the declared type
    /// `param`; either is empty when not known.
    fn fits(&self, arg: &str, param: &str) -> bool {
        let (a, p) = (base(arg), base(param));
        if a.is_empty() || p.is_empty() || p == "Any" {
            return true;
        }
        if a == p {
            // `Val{401}` and `Val{404}`, `Type{MIME"text/html"}`.
            let literal = |t: &str| {
                let inside = t.split_once('{')?.1.strip_suffix('}')?.trim().to_string();
                (inside.starts_with(|c: char| c.is_ascii_digit() || c == ':')
                    || inside.starts_with("MIME\""))
                .then_some(inside)
            };
            return !matches!(a, "Val" | "Type")
                || match (literal(arg), literal(param)) {
                    (Some(x), Some(y)) => x == y,
                    _ => true,
                };
        }
        let ours = |t: &str| self.types.contains_key(t);
        if self.concrete(a) {
            if self.concrete(p) {
                return false;
            }
            if !ours(p) {
                return !FINAL_TYPES.contains(&p);
            }
            // An abstract type of the tree: one of those above `a`.
            let mut t = self.only(a);
            for _ in 0..MAX_DEPTH {
                let Some(of) = t else { return true };
                if of.parent == p {
                    return true;
                }
                if of.parent.is_empty() || of.parent == "Any" {
                    return false;
                }
                t = self.only(&of.parent);
            }
            return true;
        }
        if ours(a) {
            return true;
        }
        let Some((_, above)) = LITERAL_TYPES.iter().find(|(t, _)| *t == a) else {
            return true;
        };
        !(ours(p) || JULIA_TYPES.contains(&p) && !above.contains(&p))
    }

    /// Whether the constructor Julia writes for the type `name` may take a
    /// call: one argument per field, unless the type declares its own.
    fn default_constructor(&self, name: &str, call: Option<&JuliaCall>) -> bool {
        let (Some(t), Some(c)) = (self.only(name), call) else {
            return true;
        };
        if t.is_abstract || t.inner_constructor {
            return t.keywords && c.args == 0;
        }
        t.fields
            .is_none_or(|n| c.args == n || c.open && c.args <= n)
            || t.keywords && c.args == 0
    }

    /// The call the keyword constructor of a `@kwdef` type makes when
    /// `call` is of that one.
    fn fields_of(&self, name: &str, call: &JuliaCall) -> Option<JuliaCall> {
        let t = self.only(name)?;
        (t.keywords && call.args == 0 && !call.open).then_some(())?;
        Some(JuliaCall {
            args: t.fields?,
            types: Vec::new(),
            ..call.clone()
        })
    }

    /// The methods a call of a value of a type of the tree reaches, and
    /// whether that is in doubt: a value declared by an abstract type may
    /// have more of them.
    fn called(&self, tree: &Tree<'a>, at: usize, call: &JuliaCall) -> Bare {
        let (path, name) = match call.callee_type.split_once('{') {
            Some((t, _)) => t,
            None => &call.callee_type,
        }
        .trim()
        .rsplit_once('.')
        .map_or((None, call.callee_type.as_str()), |(p, n)| (Some(p), n));
        let name = base(name);
        if self.callable.is_empty() || !self.types.contains_key(name) {
            return Bare::Unknown;
        }
        let home = match path {
            Some(p) => tree.written(at, p),
            None => Some(at),
        };
        let mut owner = home.and_then(|m| tree.owner_of_type(m, name, 0));
        let mut doubt = false;
        let of = &tree.modules[at];
        if owner.is_none()
            && path.is_none()
            && !of.imports.iter().any(|i| i.alias == name)
            && (of.parent.is_none() || !tree.whole(at))
        {
            // A script, or something the tree does not show, may bring the
            // type in.
            owner = tree.only_owner_of_type(name);
            doubt = true;
        }
        let mut out = Vec::new();
        let mut first = true;
        let mut left = MAX_DEPTH;
        while let Some((m, name)) = owner.filter(|_| left > 0) {
            left -= 1;
            let of = tree.modules[m].types[name];
            doubt |= first && of.is_abstract;
            first = false;
            out.extend(
                self.callable
                    .get(&(m, name))
                    .into_iter()
                    .flatten()
                    .filter(|d| self.takes(**d, call)),
            );
            owner = tree.owner_of_type(m, &of.parent, 0);
        }
        out.sort_unstable();
        out.dedup();
        if out.is_empty() {
            Bare::Unknown
        } else {
            Bare::Found(out, doubt)
        }
    }
}

/// Names what an `include`d file holds under the module that includes it,
/// makes the uses of the tree's own macros and operators references, and
/// marks the methods added to functions of modules outside the tree. Before
/// the graph takes the names.
pub fn settle_names(facts: &mut [&mut FileFacts]) {
    if !facts.iter().any(|f| f.julia_scopes.is_some()) {
        return;
    }
    let mut prefixes: Vec<(usize, String)> = Vec::new();
    let mut extends: Vec<(usize, u32, String)> = Vec::new();
    let mut own: HashSet<String> = HashSet::new();
    {
        let tree = Tree::build(facts.iter().map(|f| &**f).collect());
        for (i, f) in tree.facts.iter().enumerate() {
            let places = tree.of_region.get(&(i, None));
            let mut paths = places.into_iter().flatten().map(|m| tree.path_of(*m));
            if let Some(path) = paths.next()
                && !path.is_empty()
                && paths.all(|p| p == path)
            {
                prefixes.push((i, path));
            }
            own.extend(
                f.definitions
                    .iter()
                    .map(|d| d.simple_name.as_str())
                    .filter(|n| n.starts_with('@') || !n.is_ascii())
                    .map(str::to_string),
            );
        }
        for (at, m) in tree.modules.iter().enumerate() {
            for i in &m.imports {
                if !matches!(i.kind.as_str(), "import" | "import-name") {
                    continue;
                }
                let Some(defs) = m.functions.get(i.alias.as_str()) else {
                    continue;
                };
                let Some((path, _)) = i.path.rsplit_once('.') else {
                    continue;
                };
                if path.is_empty() || path.starts_with('.') || tree.unclear(at, i) {
                    continue;
                }
                if tree.imported_from(at, path, 0).is_none() {
                    for &(file, di) in defs {
                        let start = tree.facts[file].definitions[di].start_byte;
                        extends.push((file, start, path.to_string()));
                    }
                }
            }
        }
    }
    extends.sort_unstable();
    extends.dedup();
    for (file, at, module) in extends {
        if let Some(s) = facts[file].julia_scopes.as_deref_mut() {
            s.extends.push((at, module));
        }
    }
    for (file, path) in prefixes {
        for d in &mut facts[file].definitions {
            d.qualified_name = format!("{path}.{}", d.qualified_name);
        }
    }
    for f in facts.iter_mut() {
        let Some(s) = f.julia_scopes.as_deref_mut() else {
            continue;
        };
        let used = std::mem::take(&mut s.deferred);
        f.references.extend(used.into_iter().filter(|r| {
            let name = match r.name.rfind('@') {
                Some(at) => &r.name[at..],
                None => r.name.as_str(),
            };
            own.contains(name)
        }));
    }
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
            .chain(
                julia()
                    .flat_map(|(_, f)| &scopes(f).generics)
                    .map(|(name, _)| name.as_str()),
            )
            .collect();
        let builtin = cgg_core::stdlib::stdlib_names("julia");
        let tree = Tree::build(facts.iter().collect());
        let shapes = Shapes::build(&tree);
        let mut known: HashMap<(usize, &str), Bare> = HashMap::new();
        for (fi, f) in julia() {
            let locals = crate::scope::FileLocals::build(f);
            let calls: HashMap<(u32, bool), &JuliaCall> = scopes(f)
                .calls
                .iter()
                .map(|c| ((c.site_byte, c.computed), c))
                .collect();
            let start = |&(file, di): &Def| {
                (facts[file].file, facts[file].definitions[di].start_byte)
            };
            for (ri, r) in f.references.iter().enumerate() {
                let plain = |s: &str| {
                    !s.is_empty()
                        && (s.chars().all(|c| c.is_alphanumeric() || "_!.@".contains(c))
                            // An operator of the tree's own (`⊕`).
                            || !s.is_ascii() && s.chars().count() == 1)
                };
                if !r.receiver_hint.is_empty() {
                    continue;
                }
                let call = calls
                    .get(&(r.site_byte, r.name.contains('(')))
                    .copied()
                    .filter(|_| !r.value_ref);
                if let Some(c) = call.filter(|c| !c.callee_type.is_empty()) {
                    let places = tree
                        .of_region
                        .get(&(fi, module_at(f, r.site_byte)))
                        .into_iter()
                        .flatten();
                    let found = places.map(|&m| shapes.called(&tree, m, c)).collect();
                    if let Some(Bare::Found(defs, doubtful)) = agreed(found) {
                        let defs = defs.iter().map(start).collect();
                        let qn = c.callee_type.clone();
                        answers.push((fi, ri, NsCall { qn, defs, doubtful }));
                        continue;
                    }
                }
                if !plain(&r.name) {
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
                    let mut found: Vec<Bare> = places
                        .iter()
                        .map(|&m| tree.methods(m, path, name))
                        .filter(|d| !d.is_empty())
                        .map(|d| Bare::Found(d, false))
                        .collect();
                    // `Base.show(io, x)`: a function of a module outside the
                    // tree, of which the file has some methods.
                    if found.is_empty() && defined.contains(r.name.as_str()) {
                        let added: Vec<Def> = f
                            .definitions
                            .iter()
                            .enumerate()
                            .filter(|(_, d)| d.simple_name == r.name)
                            .map(|(di, _)| (fi, di))
                            .collect();
                        if !added.is_empty() {
                            found.push(Bare::Found(added, true));
                        }
                    }
                    (name, agreed(found))
                } else {
                    let name = r.name.as_str();
                    // Code in no module is a script's: what it does not
                    // define itself keeps the reading by file.
                    let script =
                        !places.iter().any(|&m| tree.modules[m].parent.is_some());
                    if !defined.contains(name)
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
                    let answer = agreed(found);
                    // `using Other: f` of a module outside the tree names
                    // that one's.
                    let elsewhere = || {
                        answer == Some(Bare::Absent)
                            && f.imports.iter().any(|i| {
                                i.alias == name
                                    && i.kind == "import-name"
                                    && !i.path.starts_with('.')
                            })
                    };
                    if script && !matches!(answer, Some(Bare::Found(..))) && !elsewhere()
                    {
                        continue;
                    }
                    (name, answer)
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
                let written_by_julia = of_type && shapes.default_constructor(name, call);
                let mut doubtful = doubt || written_by_julia;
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
                let taking = |call: Option<&JuliaCall>| -> Vec<Def> {
                    let takes = |d: &&Def| call.is_none_or(|c| shapes.takes(**d, c));
                    others.iter().filter(takes).copied().collect()
                };
                let mut taken = taking(call);
                // The keyword constructor of a `@kwdef` type passes every
                // field to the type's own.
                if taken.is_empty()
                    && let Some(all) = call
                        .filter(|_| of_type)
                        .and_then(|c| shapes.fields_of(name, c))
                {
                    taken = taking(Some(&all));
                }
                // No method shown takes the call: one the tree does not show
                // does, or the reading of a signature is wrong.
                if taken.is_empty() && !others.is_empty() && !doubtful {
                    taken = others;
                    doubtful = true;
                }
                let defs: Vec<(FileId, u32)> = taken.iter().map(start).collect();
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
