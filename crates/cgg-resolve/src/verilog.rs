//! Verilog and SystemVerilog: instances and calls (`plugins/verilog.rs`).
//!
//! This is the one resolver of Verilog sites, for calls inside a file and
//! across files. A name is looked up from the block outward: the scope and
//! what it includes, a class's bases, the packages the scope imports, then
//! the scope around it; from the file's own scope on to the place that
//! includes the file. `a.b.f()` is read from its first name on, through
//! instances, declared types and results.
//!
//! An edge is `high` when every step had one answer the source gives. A
//! copy picked by where it is, or a name found past a base or a package
//! the tree does not hold, is `medium`.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use cgg_core::{
    FileFacts, VerilogFacts, VerilogObjectKind, VerilogPart, VerilogScopeKind,
    VerilogSiteKind,
    audit::{AuditUnresolvedCall, UnresolvedReason},
    graph::{CallEdge, Confidence, Graph, Uncertainty, Via},
    ids::{CallableId, FileId, ResolverId},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::cross_file::CrossFileOutput;

/// Methods of queues, arrays, strings, enumerations and mailboxes, which a
/// receiver of unknown type may as well be.
const BUILT_IN_METHODS: &[&str] = &[
    "and",
    "atobin",
    "atohex",
    "atoi",
    "atooct",
    "atoreal",
    "await",
    "bintoa",
    "compare",
    "delete",
    "exists",
    "find",
    "find_first",
    "find_first_index",
    "find_index",
    "find_last",
    "find_last_index",
    "first",
    "get",
    "getc",
    "hextoa",
    "icompare",
    "index",
    "insert",
    "itoa",
    "kill",
    "last",
    "len",
    "map",
    "max",
    "min",
    "name",
    "new",
    "next",
    "num",
    "octtoa",
    "or",
    "peek",
    "pop_back",
    "pop_front",
    "prev",
    "product",
    "push_back",
    "push_front",
    "put",
    "putc",
    "randomize",
    "realtoa",
    "resume",
    "reverse",
    "rsort",
    "sample",
    "self",
    "shuffle",
    "size",
    "sort",
    "status",
    "substr",
    "sum",
    "suspend",
    "tolower",
    "toupper",
    "triggered",
    "try_get",
    "try_peek",
    "try_put",
    "unique",
    "unique_index",
    "xor",
];

/// Lookups one site may take, against files that include each other.
const FUEL: u32 = 4000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
struct At {
    file: usize,
    scope: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Thing {
    Scope(At),
    /// Index into the file's `objects`.
    Object(usize, u32),
}

struct Unit<'a> {
    id: FileId,
    path: &'a Path,
    facts: &'a VerilogFacts,
    /// Whether the file is test code.
    test: bool,
    /// The callable of each scope that is one.
    callables: Vec<Option<CallableId>>,
}

/// What a receiver is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Class(At),
    /// A module, an interface, a package, a block or a file.
    Scope(At),
    /// `$root`.
    Root,
    /// A value of the language's own type, or of a type the tree does not
    /// declare.
    Outside,
    Unknown,
}

/// The state of one lookup.
struct Search {
    /// Every step so far had one answer.
    sure: bool,
    /// A name was looked for in a class whose bases end outside the tree:
    /// what was found further out may be that base's.
    open: bool,
    fuel: u32,
}

impl Search {
    fn new() -> Self {
        Self {
            sure: true,
            open: false,
            fuel: FUEL,
        }
    }

    fn spend(&mut self) -> bool {
        self.fuel = self.fuel.saturating_sub(1);
        self.fuel > 0
    }
}

/// The Verilog of the run.
#[derive(Default)]
pub(crate) struct VerilogUnits<'a> {
    units: Vec<Unit<'a>>,
    by_id: FxHashMap<FileId, usize>,
    /// What each scope declares; modules, interfaces and packages apart.
    names: Vec<FxHashMap<(u32, &'a str), Vec<Thing>>>,
    /// Modules declared inside a module.
    nested: FxHashMap<(At, &'a str), Vec<At>>,
    modules: FxHashMap<&'a str, Vec<At>>,
    packages: FxHashMap<&'a str, Vec<At>>,
    /// What files declare outside every module and package.
    outer: FxHashMap<&'a str, Vec<Thing>>,
    includes: FxHashMap<At, Vec<usize>>,
    /// What the files a scope includes, and the ones those include, declare.
    text: FxHashMap<At, FxHashMap<&'a str, Vec<Thing>>>,
    /// The files each file includes, and the ones those include.
    reached: FxHashMap<usize, BTreeSet<usize>>,
    /// Where each file is included.
    included: Vec<Vec<At>>,
    /// Scope → its `import`s and `export`s, those of its includes with them.
    imports: FxHashMap<At, Vec<(&'a str, &'a str)>>,
    exports: FxHashMap<At, Vec<(&'a str, &'a str)>>,
    /// Bodies written outside their class, by class and name, and the class
    /// of each.
    bodies: FxHashMap<(At, &'a str), Vec<At>>,
    owners: FxHashMap<At, At>,
    /// Routines of classes and interfaces, by name.
    members: FxHashMap<&'a str, Vec<At>>,
    /// Names of every class, interface and `typedef`.
    types: FxHashSet<&'a str>,
    /// VHDL entities, in lower case.
    entities: FxHashMap<&'a str, Vec<(usize, CallableId)>>,
    /// Paths of the files that hold them.
    entity_paths: Vec<&'a Path>,
}

fn shared_directories(a: &Path, b: &Path) -> usize {
    let dir = |p: &Path| -> Vec<std::ffi::OsString> {
        p.parent()
            .map(|p| p.components().map(|c| c.as_os_str().to_owned()).collect())
            .unwrap_or_default()
    };
    dir(a)
        .iter()
        .zip(&dir(b))
        .take_while(|(a, b)| a == b)
        .count()
}

/// The ones of `all` whose path shares the longest directory with `here`.
fn nearest<'p, X: Copy>(here: &Path, all: &[X], path: impl Fn(X) -> &'p Path) -> Vec<X> {
    if all.len() < 2 {
        return all.to_vec();
    }
    let shared: Vec<usize> = all
        .iter()
        .map(|x| shared_directories(here, path(*x)))
        .collect();
    let best = shared.iter().max().copied();
    all.iter()
        .zip(&shared)
        .filter(|(_, s)| Some(**s) == best)
        .map(|(x, _)| *x)
        .collect()
}

impl<'a> VerilogUnits<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        by_span: &HashMap<(FileId, u32, u32), CallableId>,
    ) -> Self {
        let mut ix = VerilogUnits::default();
        for f in facts {
            let Some(v) = f.verilog.as_deref() else {
                continue;
            };
            ix.by_id.insert(f.file, ix.units.len());
            let callables = v
                .scopes
                .iter()
                .map(|s| {
                    s.span
                        .and_then(|(a, b)| by_span.get(&(f.file, a, b)).copied())
                })
                .collect();
            ix.units.push(Unit {
                id: f.file,
                path: &f.path,
                facts: v,
                test: cgg_core::classify_test_file(
                    Path::new(&*f.path_below_root()),
                    "verilog",
                )
                .is_some(),
                callables,
            });
        }
        if ix.units.is_empty() {
            return ix;
        }
        for f in facts.iter().filter(|f| f.language == "vhdl") {
            for d in &f.definitions {
                if d.attributes.first().is_some_and(|a| a == "entity")
                    && let Some(id) = by_span.get(&(f.file, d.start_byte, d.end_byte))
                {
                    ix.entity_paths.push(&f.path);
                    ix.entities
                        .entry(d.simple_name.as_str())
                        .or_default()
                        .push((ix.entity_paths.len() - 1, *id));
                }
            }
        }
        for file in 0..ix.units.len() {
            ix.declare(file);
        }
        ix.link_includes();
        ix.read_includes();
        ix.place_bodies();
        ix
    }

    fn declare(&mut self, file: usize) {
        let v: &'a VerilogFacts = self.units[file].facts;
        let mut names: FxHashMap<(u32, &'a str), Vec<Thing>> = FxHashMap::default();
        for (i, s) in v.scopes.iter().enumerate().skip(1) {
            let at = At {
                file,
                scope: i as u32,
            };
            let around = At {
                file,
                scope: s.around,
            };
            let name = s.name.as_str();
            if name.is_empty() {
                continue;
            }
            match s.kind {
                VerilogScopeKind::Module | VerilogScopeKind::Interface => {
                    if s.around == 0 {
                        self.modules.entry(name).or_default().push(at);
                    } else {
                        self.nested.entry((around, name)).or_default().push(at);
                    }
                    if s.kind == VerilogScopeKind::Interface {
                        self.types.insert(name);
                    }
                    continue;
                }
                VerilogScopeKind::Package => {
                    self.packages.entry(name).or_default().push(at);
                    continue;
                }
                VerilogScopeKind::Class => {
                    self.types.insert(name);
                }
                VerilogScopeKind::Routine => {
                    let owner = v.scopes[s.around as usize].kind;
                    if !s.owner.is_empty()
                        || matches!(
                            owner,
                            VerilogScopeKind::Class | VerilogScopeKind::Interface
                        )
                    {
                        self.members.entry(name).or_default().push(at);
                    }
                    if !s.owner.is_empty() {
                        continue;
                    }
                }
                VerilogScopeKind::File | VerilogScopeKind::Block => {}
            }
            names
                .entry((s.around, name))
                .or_default()
                .push(Thing::Scope(at));
        }
        for (i, o) in v.objects.iter().enumerate() {
            if o.kind == VerilogObjectKind::Type {
                self.types.insert(&o.name);
            }
            names
                .entry((o.scope, o.name.as_str()))
                .or_default()
                .push(Thing::Object(file, i as u32));
        }
        for ((scope, name), things) in &names {
            if *scope == 0 {
                self.outer.entry(name).or_default().extend(things);
            }
        }
        for (list, into) in [
            (&v.imports, &mut self.imports),
            (&v.exports, &mut self.exports),
        ] {
            for (scope, package, name) in list {
                into.entry(At {
                    file,
                    scope: *scope,
                })
                .or_default()
                .push((package, name));
            }
        }
        self.names.push(names);
    }

    fn link_includes(&mut self) {
        self.included = vec![Vec::new(); self.units.len()];
        let mut by_name: FxHashMap<&str, Vec<usize>> = FxHashMap::default();
        for (i, u) in self.units.iter().enumerate() {
            if let Some(n) = u.path.file_name().and_then(|n| n.to_str()) {
                by_name.entry(n).or_default().push(i);
            }
        }
        for file in 0..self.units.len() {
            for (scope, path) in &self.units[file].facts.includes {
                let path = Path::new(path);
                // `../rtl/f.vh` is found by what follows the dots.
                let tail: std::path::PathBuf = path
                    .components()
                    .filter(|c| matches!(c, std::path::Component::Normal(_)))
                    .collect();
                let found: Vec<usize> = tail
                    .file_name()
                    .and_then(|n| n.to_str())
                    .and_then(|n| by_name.get(n))
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|i| *i != file && self.units[*i].path.ends_with(&tail))
                    .collect();
                let at = At {
                    file,
                    scope: *scope,
                };
                for i in nearest(self.units[file].path, &found, |i| self.units[i].path) {
                    self.includes.entry(at).or_default().push(i);
                    self.included[i].push(at);
                }
            }
        }
    }

    /// Give each scope what the text it includes declares and imports.
    fn read_includes(&mut self) {
        let mut inner: FxHashMap<usize, Vec<usize>> = FxHashMap::default();
        for (at, files) in &self.includes {
            if at.scope == 0 {
                inner.insert(at.file, files.clone());
            }
        }
        let closure = |from: &[usize]| {
            let mut seen: BTreeSet<usize> = from.iter().copied().collect();
            let mut queue: Vec<usize> = from.to_vec();
            while let Some(f) = queue.pop() {
                for g in inner.get(&f).into_iter().flatten() {
                    if seen.insert(*g) {
                        queue.push(*g);
                    }
                }
            }
            seen
        };
        let mut found: Vec<(At, BTreeSet<usize>)> = self
            .includes
            .iter()
            .map(|(at, files)| (*at, closure(files)))
            .collect();
        found.sort_by_key(|(at, _)| *at);
        let (imports, exports) = (self.imports.clone(), self.exports.clone());
        for (at, mut files) in found {
            files.remove(&at.file);
            let mut text: FxHashMap<&'a str, Vec<Thing>> = FxHashMap::default();
            for f in &files {
                let v: &'a VerilogFacts = self.units[*f].facts;
                let file = At { file: *f, scope: 0 };
                for (from, into) in
                    [(&imports, &mut self.imports), (&exports, &mut self.exports)]
                {
                    if let Some(list) = from.get(&file) {
                        into.entry(at).or_default().extend(list);
                    }
                }
                let names = &self.names[*f];
                let scopes = v.scopes.iter().skip(1).filter(|s| s.around == 0);
                let objects = v.objects.iter().filter(|o| o.scope == 0);
                let declared: BTreeSet<&'a str> = scopes
                    .map(|s| s.name.as_str())
                    .chain(objects.map(|o| o.name.as_str()))
                    .collect();
                for name in declared {
                    if let Some(things) = names.get(&(0, name)) {
                        text.entry(name).or_default().extend(things);
                    }
                }
            }
            self.reached.entry(at.file).or_default().extend(&files);
            self.text.insert(at, text);
        }
    }

    fn place_bodies(&mut self) {
        let mut placed: Vec<(At, &'a str, At)> = Vec::new();
        for file in 0..self.units.len() {
            let v: &'a VerilogFacts = self.units[file].facts;
            for (i, s) in v.scopes.iter().enumerate() {
                if s.owner.is_empty() {
                    continue;
                }
                let around = At {
                    file,
                    scope: s.around,
                };
                let class =
                    self.typed(around, &s.owner.replace('.', "::"), &mut Search::new());
                if let (Place::Class(c) | Place::Scope(c), _) = class {
                    let at = At {
                        file,
                        scope: i as u32,
                    };
                    placed.push((c, s.name.as_str(), at));
                }
            }
        }
        for (class, name, at) in placed {
            self.bodies.entry((class, name)).or_default().push(at);
            self.owners.insert(at, class);
        }
    }

    fn scope(&self, at: At) -> &'a cgg_core::VerilogScope {
        &self.units[at.file].facts.scopes[at.scope as usize]
    }

    fn object(&self, file: usize, i: u32) -> &'a cgg_core::VerilogObject {
        &self.units[file].facts.objects[i as usize]
    }

    fn path(&self, at: At) -> &'a Path {
        self.units[at.file].path
    }

    /// The scope around `at`: the class of a body written outside it.
    fn around(&self, at: At) -> Option<At> {
        if let Some(class) = self.owners.get(&at) {
            return Some(*class);
        }
        (at.scope != 0).then(|| At {
            file: at.file,
            scope: self.scope(at).around,
        })
    }

    /// What scope `at` itself and the files included in it declare.
    fn here(&self, at: At, name: &str, s: &mut Search, out: &mut Vec<Thing>) {
        if !s.spend() {
            return;
        }
        if let Some(things) = self.names[at.file].get(&(at.scope, name)) {
            out.extend(things);
        }
        if let Some(bodies) = self.bodies.get(&(at, name)) {
            out.extend(bodies.iter().map(|b| Thing::Scope(*b)));
        }
        if let Some(things) = self.text.get(&at).and_then(|t| t.get(name)) {
            out.extend(things);
        }
    }

    /// The member `name` of `class`, its bases' included.
    fn member(&self, class: At, name: &str, s: &mut Search) -> Vec<Thing> {
        let mut at = class;
        for _ in 0..32 {
            let mut out = Vec::new();
            self.here(at, name, s, &mut out);
            if !out.is_empty() {
                return out;
            }
            let base = self.scope(at).ty.as_str();
            if base.is_empty() {
                return out;
            }
            match self.base(at, s) {
                Some(b) if b != at => at = b,
                _ => {
                    // What the base declares is not known.
                    s.open = true;
                    return Vec::new();
                }
            }
        }
        Vec::new()
    }

    /// The class `class` extends, when the tree holds it.
    fn base(&self, class: At, s: &mut Search) -> Option<At> {
        let ty = self.scope(class).ty.as_str();
        if ty.is_empty() || !s.spend() {
            return None;
        }
        match self.typed(self.around(class)?, ty, s) {
            (Place::Class(b), _) => Some(b),
            _ => None,
        }
    }

    /// The packages `name` can be, seen from `here`.
    fn package(&self, here: At, name: &str, s: &mut Search) -> Vec<At> {
        let Some(all) = self.packages.get(name) else {
            return Vec::new();
        };
        self.pick(here, all, s)
    }

    /// The ones of `all` in the file of `here`, else the nearest.
    fn pick(&self, here: At, all: &[At], s: &mut Search) -> Vec<At> {
        let own: Vec<At> = all
            .iter()
            .copied()
            .filter(|a| a.file == here.file)
            .collect();
        if !own.is_empty() {
            return own;
        }
        if all.len() > 1 {
            s.sure = false;
        }
        nearest(self.path(here), all, |a| self.path(a))
    }

    fn package_member(&self, packages: &[At], name: &str, s: &mut Search) -> Vec<Thing> {
        let mut out = Vec::new();
        for p in packages {
            self.here(*p, name, s, &mut out);
        }
        if !out.is_empty() {
            return out;
        }
        // `export q::*;` hands on what the package imports.
        for p in packages {
            for (from, what) in self.exports.get(p).into_iter().flatten() {
                if !(what.is_empty() || *what == name) || !s.spend() {
                    continue;
                }
                let sources: Vec<&str> = if *from == "*" {
                    let imports = self.imports.get(p).into_iter().flatten();
                    imports.map(|(q, _)| *q).collect()
                } else {
                    vec![*from]
                };
                for q in sources {
                    let q = self.package(*p, q, s);
                    if q != *packages {
                        out.extend(self.package_member(&q, name, s));
                    }
                }
            }
        }
        out
    }

    /// What the imports of scope `at` make of `name`.
    fn imported(&self, at: At, name: &str, s: &mut Search) -> Option<Vec<Thing>> {
        let imports = self.imports.get(&at)?;
        if let Some((package, _)) = imports.iter().find(|(_, n)| *n == name) {
            let found = self.package(at, package, s);
            // Named from a package: nothing further out is meant.
            return Some(self.package_member(&found, name, s));
        }
        let mut out: Vec<Thing> = Vec::new();
        for (package, _) in imports.iter().filter(|(_, n)| n.is_empty()) {
            let mut sure = Search {
                sure: true,
                open: false,
                fuel: s.fuel,
            };
            let packages = self.package(at, package, &mut sure);
            if packages.is_empty() {
                // It may come from a package the tree does not hold.
                if *package != "std" {
                    s.open = true;
                }
                continue;
            }
            let found = self.package_member(&packages, name, &mut sure);
            s.fuel = sure.fuel;
            if !found.is_empty() {
                s.sure &= sure.sure;
                for t in found {
                    if !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// What `name`, written in scope `at`, is.
    fn find(&self, at: At, name: &str, s: &mut Search) -> Vec<Thing> {
        let mut cur = at;
        loop {
            if !s.spend() {
                return Vec::new();
            }
            let mut out = Vec::new();
            if self.scope(cur).kind == VerilogScopeKind::Class {
                out = self.member(cur, name, s);
            } else {
                self.here(cur, name, s, &mut out);
            }
            if !out.is_empty() {
                return out;
            }
            if let Some(found) = self.imported(cur, name, s) {
                return found;
            }
            match self.around(cur) {
                Some(next) => cur = next,
                None => break,
            }
        }
        // The text of an included file stands where it is included.
        let places = &self.included[cur.file];
        if !places.is_empty() {
            let mut out: Vec<Thing> = Vec::new();
            let near = nearest(self.path(cur), places, |a| self.path(a));
            for p in near {
                for t in self.find(p, name, s) {
                    if !out.contains(&t) {
                        out.push(t);
                    }
                }
            }
            return out;
        }
        // Another file's, which one compilation may hold with this one.
        let others: Vec<Thing> = self
            .outer
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|t| self.file_of(*t) != at.file)
            .collect();
        if !others.is_empty() {
            s.sure = false;
        }
        nearest(self.path(cur), &others, |t| {
            self.units[self.file_of(t)].path
        })
    }

    fn file_of(&self, t: Thing) -> usize {
        match t {
            Thing::Scope(a) => a.file,
            Thing::Object(f, _) => f,
        }
    }

    /// The modules or interfaces `name` can be, written in scope `at`.
    fn module(&self, at: At, name: &str, s: &mut Search) -> Vec<At> {
        let mut cur = at;
        while let Some(around) = self.around(cur) {
            if let Some(found) = self.nested.get(&(cur, name)) {
                return found.clone();
            }
            cur = around;
        }
        let Some(all) = self.modules.get(name) else {
            return Vec::new();
        };
        if !all.iter().any(|a| a.file == at.file)
            && let Some(files) = self.reached.get(&at.file)
        {
            // A module of a file this one includes.
            let own: Vec<At> = all
                .iter()
                .copied()
                .filter(|a| files.contains(&a.file))
                .collect();
            if !own.is_empty() {
                return own;
            }
        }
        self.pick(at, all, s)
    }

    /// The type `ty`, written in scope `at`, and how many indices reach an
    /// element of it.
    fn typed(&self, at: At, ty: &str, s: &mut Search) -> (Place, u8) {
        if ty.is_empty() {
            return (Place::Outside, 0);
        }
        if ty == "?" || !s.spend() {
            return (Place::Unknown, 0);
        }
        // An outside base may declare a routine of any name, but a type the
        // tree declares and the file names is that type.
        let open = s.open;
        let found = self.named(at, ty, s);
        s.open = open;
        found
    }

    fn named(&self, at: At, ty: &str, s: &mut Search) -> (Place, u8) {
        let mut parts = ty.split("::");
        let first = parts.next().unwrap_or("");
        let mut place = None;
        let mut second = parts.next();
        let things = match second {
            Some(name) if self.packages.contains_key(first) => {
                second = parts.next();
                let packages = self.package(at, first, s);
                self.package_member(&packages, name, s)
            }
            _ => {
                let found = self.find(at, first, s);
                if found.is_empty() {
                    let modules = self.module(at, first, s);
                    place = Some(match modules.as_slice() {
                        [m] if self.scope(*m).kind == VerilogScopeKind::Interface => {
                            Place::Scope(*m)
                        }
                        [] if !self.types.contains(first) => Place::Outside,
                        _ => Place::Unknown,
                    });
                }
                found
            }
        };
        let (mut place, mut dims) = match place {
            Some(p) => (p, 0),
            None => self.type_of(&things, s),
        };
        while let Some(name) = second {
            let Place::Class(c) = place else {
                return (place, 0);
            };
            let found = self.member(c, name, s);
            (place, dims) = self.type_of(&found, s);
            second = parts.next();
        }
        (place, dims)
    }

    /// The type `things` name.
    fn type_of(&self, things: &[Thing], s: &mut Search) -> (Place, u8) {
        match things {
            [Thing::Scope(c)] if self.scope(*c).kind == VerilogScopeKind::Class => {
                (Place::Class(*c), 0)
            }
            [Thing::Object(file, i)] => {
                let o = self.object(*file, *i);
                if o.kind != VerilogObjectKind::Type {
                    return (Place::Unknown, 0);
                }
                let at = At {
                    file: *file,
                    scope: o.scope,
                };
                // `typedef c c;` of an outer `c`.
                if o.ty == o.name {
                    return (Place::Unknown, 0);
                }
                let (place, dims) = self.typed(at, &o.ty, s);
                (place, dims.saturating_add(o.dims))
            }
            _ => (Place::Unknown, 0),
        }
    }

    /// What `things`, one name indexed `indices` times and called or not,
    /// is a value of.
    fn value(&self, things: &[Thing], part: &VerilogPart, s: &mut Search) -> Place {
        let [thing] = things else {
            return Place::Unknown;
        };
        let (at, ty, dims) = match *thing {
            Thing::Scope(at) => {
                let scope = self.scope(at);
                match scope.kind {
                    VerilogScopeKind::Class => return Place::Class(at),
                    VerilogScopeKind::Routine => (at, scope.ty.as_str(), 0),
                    _ => return Place::Scope(at),
                }
            }
            Thing::Object(file, i) => {
                let o = self.object(file, i);
                let at = At {
                    file,
                    scope: o.scope,
                };
                match o.kind {
                    VerilogObjectKind::Instance => {
                        return match self.module(at, &o.ty, s).as_slice() {
                            [m] => Place::Scope(*m),
                            [] => Place::Outside,
                            _ => Place::Unknown,
                        };
                    }
                    VerilogObjectKind::Type => {
                        return self.type_of(things, s).0;
                    }
                    VerilogObjectKind::Prototype | VerilogObjectKind::Value => {
                        (at, o.ty.as_str(), o.dims)
                    }
                }
            }
        };
        let (place, more) = self.typed(at, ty, s);
        // A whole array has only the language's methods.
        if matches!(place, Place::Class(_) | Place::Scope(_) | Place::Unknown)
            && part.indices < dims.saturating_add(more)
        {
            return Place::Outside;
        }
        place
    }

    /// The class around `at`.
    fn this(&self, at: At) -> Option<At> {
        let mut cur = at;
        loop {
            if self.scope(cur).kind == VerilogScopeKind::Class {
                return Some(cur);
            }
            cur = self.around(cur)?;
        }
    }

    fn head(&self, at: At, part: &VerilogPart, s: &mut Search) -> Place {
        match part.name.as_str() {
            "this" => return self.this(at).map_or(Place::Unknown, Place::Class),
            "super" => {
                return match self.this(at).and_then(|c| self.base(c, s)) {
                    Some(b) => Place::Class(b),
                    None => Place::Outside,
                };
            }
            "$unit" => {
                return Place::Scope(At {
                    file: at.file,
                    scope: 0,
                });
            }
            "$root" => return Place::Root,
            _ => {}
        }
        if part.scoped {
            let packages = self.package(at, &part.name, s);
            if let [p] = packages.as_slice() {
                return Place::Scope(*p);
            }
            if !packages.is_empty() {
                return Place::Unknown;
            }
            return self.typed(at, &part.name, s).0;
        }
        let found = self.find(at, &part.name, s);
        if !found.is_empty() {
            return self.value(&found, part, s);
        }
        // The top of the hierarchy, or a module around this one's instance.
        match self.module(at, &part.name, s).as_slice() {
            [m] => Place::Scope(*m),
            _ => Place::Unknown,
        }
    }

    fn step(&self, at: At, place: Place, part: &VerilogPart, s: &mut Search) -> Place {
        let found = match place {
            Place::Class(c) => {
                let open = std::mem::take(&mut s.open);
                let found = self.member(c, &part.name, s);
                if found.is_empty() && s.open {
                    return Place::Outside;
                }
                s.open |= open;
                found
            }
            Place::Scope(m) => self.inside(m, &part.name, s),
            Place::Root => {
                return match self.module(at, &part.name, s).as_slice() {
                    [m] => Place::Scope(*m),
                    _ => Place::Unknown,
                };
            }
            other => return other,
        };
        if found.is_empty() {
            return Place::Unknown;
        }
        self.value(&found, part, s)
    }

    /// What module, package, block or file `m` declares under `name`.
    fn inside(&self, m: At, name: &str, s: &mut Search) -> Vec<Thing> {
        if self.scope(m).kind == VerilogScopeKind::Package {
            return self.package_member(&[m], name, s);
        }
        let mut out = Vec::new();
        self.here(m, name, s, &mut out);
        out
    }

    fn place(&self, at: At, path: &[VerilogPart], s: &mut Search) -> Place {
        let Some((first, rest)) = path.split_first() else {
            return Place::Unknown;
        };
        let mut place = self.head(at, first, s);
        for part in rest {
            place = self.step(at, place, part, s);
        }
        place
    }

    fn routines(&self, things: &[Thing]) -> Vec<At> {
        let mut out = Vec::new();
        for t in things {
            if let Thing::Scope(a) = t
                && self.scope(*a).kind == VerilogScopeKind::Routine
                && !out.contains(a)
            {
                out.push(*a);
            }
        }
        out
    }

    /// The tasks and functions `path`, a call in scope `at`, reaches.
    fn call(&self, at: At, path: &[VerilogPart], s: &mut Search) -> Vec<At> {
        let Some((last, receiver)) = path.split_last() else {
            return Vec::new();
        };
        if receiver.is_empty() {
            return self.routines(&self.find(at, &last.name, s));
        }
        let place = self.place(at, receiver, s);
        let found = match place {
            Place::Class(c) => self.member(c, &last.name, s),
            Place::Scope(m) => self.inside(m, &last.name, s),
            Place::Outside | Place::Root => Vec::new(),
            Place::Unknown => {
                s.sure = false;
                if BUILT_IN_METHODS.contains(&last.name.as_str()) {
                    return Vec::new();
                }
                // The one member of the name in the tree.
                return match self.members.get(last.name.as_str()).map(Vec::as_slice) {
                    Some([one]) => vec![*one],
                    _ => Vec::new(),
                };
            }
        };
        self.routines(&found)
    }

    /// The constructor `path = new(…)` runs.
    fn constructor(&self, at: At, path: &[VerilogPart], s: &mut Search) -> Vec<At> {
        match self.place(at, path, s) {
            Place::Class(c) => self.routines(&self.member(c, "new", s)),
            _ => Vec::new(),
        }
    }

    fn callables(&self, found: &[At]) -> Vec<CallableId> {
        let mut out = Vec::new();
        for a in found {
            if let Some(id) = self.units[a.file].callables[a.scope as usize]
                && !out.contains(&id)
            {
                out.push(id);
            }
        }
        out
    }

    /// The callable that holds scope `at`.
    fn caller(&self, at: At) -> Option<CallableId> {
        let mut scope = at.scope;
        loop {
            if let Some(id) = self.units[at.file].callables[scope as usize] {
                return Some(id);
            }
            if scope == 0 {
                return None;
            }
            scope = self.units[at.file].facts.scopes[scope as usize].around;
        }
    }

    /// The Verilog modules a VHDL component `name` can be bound to, seen
    /// from `here`: names compare without case.
    pub(crate) fn component(&self, here: &Path, name: &str) -> Vec<CallableId> {
        let mut all: Vec<At> = match self.modules.get(name) {
            Some(m) => m.clone(),
            None => {
                let mut names: Vec<&str> = self
                    .modules
                    .keys()
                    .copied()
                    .filter(|m| m.eq_ignore_ascii_case(name))
                    .collect();
                names.sort_unstable();
                names.iter().flat_map(|m| self.modules[m].clone()).collect()
            }
        };
        all.retain(|a| self.scope(*a).kind == VerilogScopeKind::Module);
        self.callables(&nearest(here, &all, |a| self.path(a)))
    }

    /// How many modules are called `name`, in any case.
    pub(crate) fn copies(&self, name: &str) -> usize {
        self.modules
            .iter()
            .filter(|(m, _)| m.eq_ignore_ascii_case(name))
            .map(|(_, all)| all.len())
            .sum()
    }

    /// Each method of a class with the method of its nearest base that a
    /// call through the base runs it for, and with the outside class its
    /// bases end in, when no base of the tree declares it.
    fn contracts(&self) -> Vec<(CallableId, Result<CallableId, &'a str>)> {
        let mut out = Vec::new();
        for (file, unit) in self.units.iter().enumerate() {
            for (i, scope) in unit.facts.scopes.iter().enumerate() {
                let at = At {
                    file,
                    scope: i as u32,
                };
                if scope.kind != VerilogScopeKind::Routine || scope.fixed {
                    continue;
                }
                let Some(class) = self
                    .around(at)
                    .filter(|c| self.scope(*c).kind == VerilogScopeKind::Class)
                else {
                    continue;
                };
                let Some(&id) = self.callables(&[at]).first() else {
                    continue;
                };
                let mut s = Search::new();
                let mut cur = class;
                let mut declared: Option<At> = None;
                for _ in 0..32 {
                    let Some(base) = self.base(cur, &mut s) else {
                        let outside = self.scope(cur).ty.as_str();
                        if declared.is_none() && !outside.is_empty() {
                            out.push((id, Err(outside)));
                        }
                        break;
                    };
                    let mut found = Vec::new();
                    self.here(base, &scope.name, &mut s, &mut found);
                    // A constructor overrides none, but an outside base's
                    // factory may run it.
                    if scope.name != "new"
                        && let Some(m) = self.routines(&found).first()
                    {
                        let nearest = *declared.get_or_insert(*m);
                        // Virtual once, virtual in every class below.
                        if self.scope(*m).dynamic {
                            if let Some(&up) = self.callables(&[nearest]).first() {
                                out.push((id, Ok(up)));
                            }
                            break;
                        }
                    }
                    cur = base;
                }
            }
        }
        out
    }
}

fn spans(graph: &Graph) -> HashMap<(FileId, u32, u32), CallableId> {
    graph
        .callables
        .values()
        .filter(|c| c.language == "verilog")
        .map(|c| ((c.file, c.start_byte, c.end_byte), c.id))
        .collect()
}

fn has_verilog(facts: &[FileFacts]) -> bool {
    facts.iter().any(|f| f.verilog.is_some())
}

/// `Via::Dynamic` edges from a virtual method to those that override it.
pub fn override_fanout(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    if !has_verilog(facts) {
        return Vec::new();
    }
    let mut out: Vec<CallEdge> = VerilogUnits::build(facts, &spans(graph))
        .contracts()
        .into_iter()
        .filter_map(|(id, up)| {
            let up = up.ok()?;
            let node = graph.callables.get(&up)?;
            Some(CallEdge {
                src: up,
                dst: id,
                site_line: node.start_line,
                site_byte: node.start_byte,
                confidence: Confidence::Low,
                via: Via::Dynamic,
                resolver: ResolverId::new("dispatch:inheritance"),
                weight: 1,
                uncertain: None,
                removed: false,
            })
        })
        .collect();
    out.sort_by_key(|e| (e.src, e.dst, e.site_byte));
    out
}

/// Methods a class outside the tree may declare and run, with that class.
pub(crate) fn outside_contracts(
    graph: &Graph,
    facts: &[FileFacts],
) -> HashMap<CallableId, String> {
    if !has_verilog(facts) {
        return HashMap::new();
    }
    VerilogUnits::build(facts, &spans(graph))
        .contracts()
        .into_iter()
        .filter_map(|(id, up)| up.err().map(|class| (id, class.to_string())))
        .collect()
}

/// Draw the edges of one Verilog file.
pub(crate) fn resolve_file(
    facts: &FileFacts,
    ix: &VerilogUnits<'_>,
    graph: &Graph,
    fanout_cap: usize,
) -> CrossFileOutput {
    let mut out = CrossFileOutput::default();
    let Some(&file) = ix.by_id.get(&facts.file) else {
        return out;
    };
    let unit = &ix.units[file];
    let edge = |src, dst, (line, byte), confidence, uncertain| CallEdge {
        src,
        dst,
        site_line: line,
        site_byte: byte,
        confidence,
        via: Via::Direct,
        resolver: ResolverId::new("verilog"),
        weight: 1,
        uncertain,
        removed: false,
    };
    let mut refs = facts.references.iter().peekable();
    for site in &unit.facts.sites {
        while refs.next_if(|r| r.site_byte < site.byte).is_some() {}
        let Some(r) = refs.peek().filter(|r| r.site_byte == site.byte) else {
            continue;
        };
        let at = At {
            file,
            scope: site.scope,
        };
        let mut s = Search::new();
        let mut src = ix.caller(at);
        let mut place = (r.site_line, r.site_byte);
        let mut targets = match &site.kind {
            VerilogSiteKind::Call => ix.callables(&ix.call(at, &site.path, &mut s)),
            VerilogSiteKind::New => ix.callables(&ix.constructor(at, &site.path, &mut s)),
            VerilogSiteKind::Instance | VerilogSiteKind::Bind(_) => {
                let modules = ix.module(at, &r.name, &mut s);
                // A model among the tests stands in for a part the design
                // takes from elsewhere.
                s.sure &= unit.test || modules.iter().all(|m| !ix.units[m.file].test);
                ix.callables(&modules)
            }
        };
        if targets.is_empty()
            && !matches!(site.kind, VerilogSiteKind::Call | VerilogSiteKind::New)
            && let Some(all) = ix.entities.get(r.name.to_ascii_lowercase().as_str())
        {
            s.sure = all.len() == 1;
            targets = nearest(unit.path, all, |(p, _)| ix.entity_paths[p])
                .into_iter()
                .map(|(_, id)| id)
                .collect();
        }
        if let VerilogSiteKind::Bind(target) = &site.kind {
            // The instance is the target's, whose file the edge names.
            let into = ix.callables(&ix.module(at, target, &mut s));
            let [one] = into.as_slice() else {
                continue;
            };
            src = Some(*one);
            if let Some(n) = graph.callables.get(one) {
                place = (n.start_line, n.start_byte);
            }
        }
        if targets.is_empty() {
            continue;
        }
        if targets.len() > fanout_cap {
            out.unresolved.push(AuditUnresolvedCall::new(
                src,
                facts.file,
                r.site_line,
                r.site_byte,
                r.name.clone(),
                r.receiver_hint.clone(),
                UnresolvedReason::FanoutCapExceeded {
                    candidates: targets.len() as u32,
                },
            ));
            continue;
        }
        let (confidence, uncertain) = if s.sure && !s.open && targets.len() == 1 {
            (Confidence::High, None)
        } else {
            (Confidence::Medium, Some(Uncertainty::Candidates))
        };
        match src {
            Some(src) => out.edges.extend(
                targets
                    .into_iter()
                    .map(|t| edge(src, t, place, confidence, uncertain)),
            ),
            // An initial value in a package or a class has no caller.
            None => out.top_level.push(crate::factories::TopLevelBinding {
                file: unit.id,
                site_byte: r.site_byte,
                site_line: r.site_line,
                name: r.name.clone(),
                targets,
                confidence,
                bound: true,
                exclusive: false,
            }),
        }
    }
    out
}
