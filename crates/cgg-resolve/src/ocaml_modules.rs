//! OCaml: what a name leads to.
//!
//! A value or module name means the latest binding before it whose scope
//! holds it: a `let`, a `module`, a parameter, or what an `open` or
//! `include` brings. A module path `A.B.f` starts from such a module, or
//! from a file: a module of the same directory, the one module of a library
//! the directory's `dune` stanzas name, or a module of a library that is
//! not wrapped. Module aliases, functor bodies and `include struct` are
//! followed. An `open` of a module that is not in the tree may bring the
//! name too: what is found past one is a guess. The answer goes on the
//! reference ([`FileFacts::ns_calls`]).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{
    FileFacts, NsCall, OcamlArg, OcamlBinding, OcamlBound, OcamlFillTo, OcamlModuleExpr,
    OcamlRead,
};

use crate::factories::TopLevelBinding;

/// How many modules a name is followed through.
const MAX_DEPTH: u8 = 48;

/// Submodules that by custom hold operators and `let`-operators only, so
/// that an `open` of one brings no other name.
const OPERATOR_MODULES: &[&str] = &[
    "Infix",
    "Infix_monad",
    "Syntax",
    "Let_syntax",
    "Monad_infix",
    "Operators",
    "O",
];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Kind {
    Value,
    Module,
}

/// A module of the tree, or none.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Place {
    /// A file's own level, or the `struct … end` that starts there.
    In(usize, Option<u32>),
    /// The module of a wrapped library with no file of its own.
    Library(usize),
    /// Of no file of the tree.
    External,
    /// A functor's parameter, a first-class module: one of those handed to
    /// it ([`Holes`]).
    Hole(usize, u32),
    Opaque,
}

#[derive(Clone, Copy, Debug)]
enum Target {
    /// A value, with the callable's start byte if it is one.
    Value(usize, Option<u32>),
    Module(Module),
}

#[derive(Clone, Copy, Debug)]
struct Module {
    place: Place,
    /// It is what the application at this byte of a file gives, and
    /// `place` is that functor's body.
    applied: Option<(usize, u32)>,
}

/// The module a path names.
#[derive(Clone, Copy, Debug)]
struct Reached {
    place: Place,
    doubt: bool,
    applied: Option<(usize, u32)>,
}

impl Reached {
    const fn at(place: Place, doubt: bool) -> Self {
        Reached {
            place,
            doubt,
            applied: None,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Answer {
    /// `doubt`: a module that cannot be read may bind the name later.
    Found { target: Target, doubt: bool },
    /// `external`, `opaque`: such a module was passed.
    Missing { external: bool, opaque: bool },
}

const MISSING: Answer = Answer::Missing {
    external: false,
    opaque: false,
};

struct Library<'a> {
    dir: &'a str,
    /// The library's own name; its module is this one capitalized.
    name: &'a str,
    wrapped: bool,
    modules: HashMap<String, usize>,
    depends: &'a [String],
}

/// The bindings of a file, by what is looked up.
#[derive(Default)]
struct Index<'a> {
    /// Indices into the file's bindings, in the order they take effect.
    named: HashMap<(Kind, &'a str), Vec<usize>>,
    spreads: Vec<usize>,
    /// The members of each structure.
    members: HashMap<(Option<u32>, Kind, &'a str), usize>,
    includes: HashMap<Option<u32>, Vec<usize>>,
}

struct Interface<'a> {
    own: HashSet<&'a str>,
    /// With those of its nested signatures.
    all: HashSet<&'a str>,
    open: bool,
    nested_open: bool,
}

type Cached<K> = RefCell<HashMap<K, Option<Answer>>>;

/// What a name of a library was found to be, by library and name.
type LibraryLookups<'a> = HashMap<(&'a str, String), Option<(Place, bool)>>;

struct Tree<'a> {
    facts: &'a [FileFacts],
    index: HashMap<usize, Index<'a>>,
    /// Files by directory and module name; `None` when two share it.
    units: HashMap<(&'a str, String), Option<usize>>,
    /// Without any `dune` file: files by module name alone.
    loose: HashMap<String, Option<usize>>,
    /// What the `.mli` beside a file shows of it.
    interfaces: HashMap<usize, Interface<'a>>,
    libraries: Vec<Library<'a>>,
    by_library: HashMap<&'a str, Vec<usize>>,
    /// What [`Self::library_module`] said for a directory and name.
    from_libraries: RefCell<LibraryLookups<'a>>,
    /// What each binding's module is.
    evaluated: Cached<(usize, usize)>,
    looked_up: Cached<(Place, Kind, String)>,
}

fn capitalized(name: &str) -> String {
    let mut c = name.chars();
    c.next()
        .map(|a| a.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn unit_name(f: &FileFacts) -> Option<String> {
    (f.language == "ocaml")
        .then(|| f.path.file_stem()?.to_str().map(capitalized))
        .flatten()
}

/// How many leading directories two paths share.
fn shared(a: &str, b: &str) -> usize {
    let parts = |s: &'_ str| -> Vec<String> {
        s.split(['/', '\\']).map(str::to_string).collect()
    };
    parts(a)
        .iter()
        .zip(parts(b).iter())
        .take_while(|(x, y)| x == y)
        .count()
}

impl<'a> Tree<'a> {
    fn build(facts: &'a [FileFacts]) -> Self {
        let mut t = Tree {
            facts,
            index: HashMap::new(),
            units: HashMap::new(),
            loose: HashMap::new(),
            interfaces: HashMap::new(),
            libraries: Vec::new(),
            by_library: HashMap::new(),
            from_libraries: RefCell::default(),
            evaluated: RefCell::default(),
            looked_up: RefCell::default(),
        };
        let mut by_dir: HashMap<(&str, &str), usize> = HashMap::new();
        let mut dune = false;
        // An interface with no implementation beside it (types only) is a
        // module too.
        let is_ml = |f: &FileFacts| f.path.extension().is_some_and(|e| e == "ml");
        let written: HashMap<std::path::PathBuf, usize> = facts
            .iter()
            .enumerate()
            .filter(|(_, f)| f.language == "ocaml" && is_ml(f))
            .map(|(fi, f)| (f.path.with_extension(""), fi))
            .collect();
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "ocaml" {
                continue;
            }
            t.index.insert(fi, Index::build(&f.ocaml_bindings));
            if !is_ml(f)
                && let Some(ml) = written.get(&f.path.with_extension(""))
            {
                if let Some(i) = &f.ocaml_interface {
                    let names = |own: bool| {
                        i.names
                            .iter()
                            .filter(|(_, top)| *top || !own)
                            .map(|(n, _)| n.as_str())
                            .collect()
                    };
                    let shown = Interface {
                        own: names(true),
                        all: names(false),
                        open: i.open,
                        nested_open: i.nested_open,
                    };
                    t.interfaces.insert(*ml, shown);
                }
                continue;
            }
            let (Some(name), Some(unit)) = (unit_name(f), &f.ocaml_unit) else {
                continue;
            };
            dune |= unit.libraries.is_some();
            t.units
                .entry((unit.group.as_str(), name.clone()))
                .and_modify(|u| *u = None)
                .or_insert(Some(fi));
            t.loose
                .entry(name.clone())
                .and_modify(|u| *u = None)
                .or_insert(Some(fi));
            let Some((l, own)) = unit
                .library
                .as_ref()
                .and_then(|l| Some((l, l.names.first()?)))
            else {
                continue;
            };
            let li = *by_dir.entry((&unit.group, own)).or_insert_with(|| {
                let li = t.libraries.len();
                t.libraries.push(Library {
                    dir: &unit.group,
                    name: own,
                    wrapped: l.wrapped,
                    modules: HashMap::new(),
                    depends: unit.libraries.as_deref().unwrap_or(&[]),
                });
                for n in &l.names {
                    let named = t.by_library.entry(n).or_default();
                    if !named.contains(&li) {
                        named.push(li);
                    }
                }
                li
            });
            t.libraries[li].modules.insert(name, fi);
        }
        if dune {
            t.loose.clear();
        }
        t
    }

    /// The library `name` for the files of `group`: where the tree has
    /// several, the nearest.
    fn library(&self, group: &str, name: &str) -> Option<usize> {
        let all = self.by_library.get(name)?;
        let near = |l: &usize| shared(self.libraries[*l].dir, group);
        let best = all.iter().map(near).max()?;
        let mut of = all.iter().filter(|l| near(l) == best);
        match (of.next(), of.next()) {
            (Some(l), None) => Some(*l),
            _ => None,
        }
    }

    /// The compilation unit, or library module, `name` is for a file; and
    /// whether that is a guess.
    fn unit(&self, file: usize, name: &str) -> Option<(Place, bool)> {
        let unit = self.facts[file].ocaml_unit.as_ref()?;
        if let Some(u) = self.units.get(&(unit.group.as_str(), name.to_string())) {
            return u
                .filter(|u| *u != file)
                .map(|u| (Place::In(u, None), false));
        }
        let Some(direct) = &unit.libraries else {
            return self
                .loose
                .get(name)
                .copied()
                .flatten()
                .filter(|_| !is_stdlib(name))
                .map(|u| (Place::In(u, None), true));
        };
        let key = (unit.group.as_str(), name.to_string());
        if let Some(known) = self.from_libraries.borrow().get(&key) {
            return *known;
        }
        let found = self.library_module(&unit.group, direct, name);
        self.from_libraries.borrow_mut().insert(key, found);
        found
    }

    /// The module `name` among the libraries `direct`, those they name
    /// after them.
    fn library_module(
        &self,
        group: &'a str,
        direct: &'a [String],
        name: &str,
    ) -> Option<(Place, bool)> {
        let mut seen: HashSet<usize> = HashSet::new();
        let mut level: Vec<(&str, &String)> = direct.iter().map(|l| (group, l)).collect();
        // Nearest first: a library named by the stanza itself, then what
        // those name.
        while !level.is_empty() {
            let mut next = Vec::new();
            let mut found: Vec<Place> = Vec::new();
            for (group, l) in level {
                let Some(li) = self.library(group, l) else {
                    continue;
                };
                if !seen.insert(li) {
                    continue;
                }
                let lib = &self.libraries[li];
                if !lib.wrapped {
                    found.extend(lib.modules.get(name).map(|u| Place::In(*u, None)));
                } else if capitalized(lib.name) == name {
                    found.push(match lib.modules.get(name) {
                        Some(u) => Place::In(*u, None),
                        None => Place::Library(li),
                    });
                }
                next.extend(lib.depends.iter().map(|d| (lib.dir, d)));
            }
            match found.as_slice() {
                [] => {}
                [one] => return Some((*one, false)),
                _ => return None,
            }
            level = next;
        }
        None
    }

    /// What `name` means at a byte of a file, and where the binding that
    /// says so comes into scope.
    fn lookup(
        &self,
        file: usize,
        kind: Kind,
        name: &str,
        at: u32,
        depth: u8,
    ) -> (Answer, u32) {
        let Some(ix) = self.index.get(&file) else {
            return (MISSING, 0);
        };
        let bindings = &self.facts[file].ocaml_bindings;
        let sees = |b: &OcamlBinding| b.from <= at && at < b.to;
        let own = ix.named.get(&(kind, name)).and_then(|all| {
            let end = all.partition_point(|&b| bindings[b].from <= at);
            all[..end].iter().rev().find(|&&b| sees(&bindings[b]))
        });
        let after = own.map_or(0, |&b| bindings[b].from);
        let end = ix.spreads.partition_point(|&b| bindings[b].from <= at);
        let spreads = ix.spreads[..end]
            .iter()
            .rev()
            .copied()
            .take_while(|&b| bindings[b].from >= after)
            .filter(|&b| sees(&bindings[b]));
        self.latest(file, spreads, own.copied(), (kind, name), depth)
    }

    /// The first of `spreads`, latest first, that brings the name, else the
    /// binding `own` before them; and where it comes into scope.
    fn latest(
        &self,
        file: usize,
        spreads: impl Iterator<Item = usize>,
        own: Option<usize>,
        (kind, name): (Kind, &str),
        depth: u8,
    ) -> (Answer, u32) {
        let from = |b: usize| self.facts[file].ocaml_bindings[b].from;
        let (mut external, mut opaque) = (false, false);
        // Found where the module's interface may be hiding it.
        let mut unshown: Option<(Answer, u32)> = None;
        let mut last = None;
        for b in spreads {
            match self.spread(file, b, kind, name, depth) {
                (
                    Answer::Missing {
                        external: e,
                        opaque: o,
                    },
                    _,
                ) => {
                    external |= e;
                    opaque |= o;
                }
                (found, hidden) => {
                    let found = (found.in_doubt(external || opaque), from(b));
                    if !hidden {
                        last = Some(found);
                        break;
                    }
                    unshown.get_or_insert(found);
                }
            }
        }
        let last = last.unwrap_or_else(|| match own {
            Some(b) => (
                self.bound(file, b, depth).in_doubt(external || opaque),
                from(b),
            ),
            None => (Answer::Missing { external, opaque }, 0),
        });
        match unshown {
            Some((found, at)) => {
                let either = matches!(last.0, Answer::Found { .. });
                (found.in_doubt(either), at)
            }
            None => last,
        }
    }

    /// The member `name` an `open` or `include` brings, and whether the
    /// module's interface, which includes a signature, does not list it.
    fn spread(
        &self,
        file: usize,
        binding: usize,
        kind: Kind,
        name: &str,
        depth: u8,
    ) -> (Answer, bool) {
        let b = &self.facts[file].ocaml_bindings[binding];
        if let OcamlBound::Open(OcamlModuleExpr::Path(p)) = &b.what
            && p.rsplit('.')
                .next()
                .is_some_and(|l| OPERATOR_MODULES.contains(&l))
            && let Answer::Found {
                target:
                    Target::Module(Module {
                        place: Place::External | Place::Opaque | Place::Hole(..),
                        ..
                    }),
                ..
            } = self.bound(file, binding, depth)
        {
            return (MISSING, false);
        }
        match self.bound(file, binding, depth) {
            Answer::Found {
                target: Target::Module(Module { place, .. }),
                doubt,
            } => {
                // Another file's `.mli` may keep the name to that file.
                let mut unshown = false;
                if let Place::In(of, structure) = place
                    && of != file
                    && let Some(i) = self.interfaces.get(&of)
                {
                    let (names, open) = match structure {
                        None => (&i.own, i.open),
                        Some(_) => (&i.all, i.nested_open),
                    };
                    unshown = !names.contains(name);
                    if unshown && !open {
                        return (MISSING, false);
                    }
                }
                let found = self.member(place, kind, name, depth + 1);
                (found.in_doubt(doubt), unshown)
            }
            _ => (
                Answer::Missing {
                    external: false,
                    opaque: true,
                },
                false,
            ),
        }
    }

    /// What a binding binds: its value, or the module it is written as.
    fn bound(&self, file: usize, binding: usize, depth: u8) -> Answer {
        let b = &self.facts[file].ocaml_bindings[binding];
        let expr = match &b.what {
            OcamlBound::Value(def) => {
                return Answer::Found {
                    target: Target::Value(file, *def),
                    doubt: false,
                };
            }
            OcamlBound::Module(e) | OcamlBound::Open(e) | OcamlBound::Include(e) => e,
        };
        if !matches!(
            expr,
            OcamlModuleExpr::Path(_) | OcamlModuleExpr::Applied(..)
        ) {
            // Before it took effect.
            return Answer::module(self.written(file, expr, b.from, depth));
        }
        let key = (file, binding);
        if let Some(known) = self.evaluated.borrow().get(&key) {
            // Read while it is being read: it names itself.
            return known
                .unwrap_or_else(|| Answer::module(Reached::at(Place::Opaque, false)));
        }
        self.evaluated.borrow_mut().insert(key, None);
        let before = b.from.saturating_sub(1);
        let answer = Answer::module(self.written(file, expr, before, depth));
        self.evaluated.borrow_mut().insert(key, Some(answer));
        answer
    }

    /// The module an expression at a byte of a file is.
    fn written(&self, file: usize, e: &OcamlModuleExpr, at: u32, depth: u8) -> Reached {
        let path = |p: &str| {
            let names: Vec<&str> = p.split('.').collect();
            self.path(file, &names, at, depth + 1)
        };
        match e {
            OcamlModuleExpr::Structure(s) => {
                Reached::at(Place::In(file, Some(*s)), false)
            }
            OcamlModuleExpr::Hole(h) => Reached::at(Place::Hole(file, *h), false),
            OcamlModuleExpr::Opaque => Reached::at(Place::Opaque, false),
            OcamlModuleExpr::Path(p) => path(p),
            // Of a functor that is itself an application's result, that
            // application's: its body is what is reached.
            OcamlModuleExpr::Applied(p, site) => {
                let reached = path(p);
                Reached {
                    applied: reached.applied.or(Some((file, *site))),
                    ..reached
                }
            }
        }
    }

    /// The module a path names at a byte of a file.
    fn path(&self, file: usize, names: &[&str], at: u32, depth: u8) -> Reached {
        let opaque = Reached::at(Place::Opaque, false);
        let outside = Reached::at(Place::External, false);
        let Some((head, rest)) = names.split_first() else {
            return opaque;
        };
        if depth > MAX_DEPTH {
            return opaque;
        }
        let mut reached = match self.lookup(file, Kind::Module, head, at, depth).0 {
            Answer::Found {
                target: Target::Module(m),
                doubt,
            } => Reached {
                place: m.place,
                doubt,
                applied: m.applied,
            },
            Answer::Found { .. } => return opaque,
            Answer::Missing {
                external,
                opaque: unread,
            } => match self.unit(file, head) {
                // `open Core`, then `List.f`: Core's, whatever file of
                // the tree is named `list.ml`.
                Some(_) if external && is_stdlib(head) => return outside,
                Some((place, guess)) => Reached::at(place, guess || external || unread),
                None if unread => return opaque,
                None => return outside,
            },
        };
        for name in rest {
            match self.member(reached.place, Kind::Module, name, depth + 1) {
                Answer::Found {
                    target: Target::Module(m),
                    doubt,
                } => {
                    reached = Reached {
                        place: m.place,
                        doubt: doubt || reached.doubt,
                        applied: m.applied,
                    };
                }
                Answer::Missing {
                    external: true,
                    opaque: false,
                } => return outside,
                _ => return opaque,
            }
        }
        reached
    }

    /// The member `name` of a module.
    fn member(&self, place: Place, kind: Kind, name: &str, depth: u8) -> Answer {
        let (file, structure) = match place {
            Place::In(file, structure) => (file, structure),
            Place::Library(l) => {
                let unit = self.libraries[l].modules.get(name);
                return match unit {
                    Some(u) if kind == Kind::Module => Answer::Found {
                        target: Target::Module(Module {
                            place: Place::In(*u, None),
                            applied: None,
                        }),
                        doubt: false,
                    },
                    _ => MISSING,
                };
            }
            Place::External => {
                return Answer::Missing {
                    external: true,
                    opaque: false,
                };
            }
            Place::Opaque | Place::Hole(..) => {
                return Answer::Missing {
                    external: false,
                    opaque: true,
                };
            }
        };
        let unread = Answer::Missing {
            external: false,
            opaque: true,
        };
        if depth > MAX_DEPTH {
            return unread;
        }
        let key = (place, kind, name.to_string());
        if let Some(known) = self.looked_up.borrow().get(&key) {
            return known.unwrap_or(unread);
        }
        self.looked_up.borrow_mut().insert(key.clone(), None);
        let ix = &self.index[&file];
        let bindings = &self.facts[file].ocaml_bindings;
        let own = ix.members.get(&(structure, kind, name)).copied();
        let after = own.map_or(0, |b| bindings[b].from);
        let includes = ix.includes.get(&structure);
        let includes = includes
            .into_iter()
            .flatten()
            .rev()
            .copied()
            .take_while(|&b| bindings[b].from >= after);
        let (answer, _) = self.latest(file, includes, own, (kind, name), depth);
        self.looked_up.borrow_mut().insert(key, Some(answer));
        answer
    }
}

impl Answer {
    fn module(r: Reached) -> Self {
        Answer::Found {
            target: Target::Module(Module {
                place: r.place,
                applied: r.applied,
            }),
            doubt: r.doubt,
        }
    }

    fn in_doubt(self, more: bool) -> Self {
        match self {
            Answer::Found { target, doubt } => Answer::Found {
                target,
                doubt: doubt || more,
            },
            missing => missing,
        }
    }
}

impl<'a> Index<'a> {
    fn build(bindings: &'a [OcamlBinding]) -> Self {
        let mut ix = Index::default();
        let mut order: Vec<usize> = (0..bindings.len()).collect();
        order.sort_by_key(|&b| (bindings[b].from, b));
        for b in order {
            let it = &bindings[b];
            let kind = match it.what {
                OcamlBound::Value(_) => Kind::Value,
                OcamlBound::Module(_) => Kind::Module,
                OcamlBound::Include(_) if !it.local => {
                    ix.spreads.push(b);
                    ix.includes.entry(it.structure).or_default().push(b);
                    continue;
                }
                OcamlBound::Open(_) | OcamlBound::Include(_) => {
                    ix.spreads.push(b);
                    continue;
                }
            };
            ix.named.entry((kind, &it.name)).or_default().push(b);
            if !it.local {
                ix.members.insert((it.structure, kind, &it.name), b);
            }
        }
        ix
    }
}

fn is_stdlib(name: &str) -> bool {
    cgg_core::stdlib::stdlib_names("ocaml").is_some_and(|names| names.contains(name))
}

/// A value name, or a module path with one at its end, as written with no
/// operator and no functor application.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\'' | '.'))
}

/// The modules handed to each functor's or function's parameter, and to
/// each `(val …)`.
struct Holes {
    filled: HashMap<(usize, u32), Hole>,
    /// Modules handed to a functor or function the tree does not show, by
    /// file, byte and line.
    handed_out: Vec<(usize, (u32, u32), Place)>,
}

#[derive(Default)]
struct Hole {
    /// In source order: the module, whether it is a guess, and the
    /// application that hands it.
    modules: Vec<(Place, bool, (usize, u32))>,
    /// Another module may be handed to it.
    open: bool,
}

/// How many modules a name is looked up in through holes.
const MAX_HANDED: usize = 256;

impl Holes {
    fn build(tree: &Tree<'_>) -> Self {
        let mut filled: HashMap<(usize, u32), Hole> = HashMap::new();
        // The holes of a functor's body or a function's `let`.
        let mut slots: HashMap<(usize, u32, &OcamlArg), Vec<u32>> = HashMap::new();
        let ocaml = || {
            tree.facts
                .iter()
                .enumerate()
                .filter(|(_, f)| f.language == "ocaml")
        };
        for (fi, f) in ocaml() {
            for s in &f.ocaml_slots {
                slots.entry((fi, s.owner, &s.arg)).or_default().push(s.hole);
                filled.entry((fi, s.hole)).or_default().open = true;
            }
        }
        // The functors nothing outside the tree can apply.
        let mut closed: HashMap<(usize, u32), &str> = HashMap::new();
        for (fi, f) in ocaml().filter(|(_, f)| !f.ocaml_slots.is_empty()) {
            let owners: HashSet<u32> = f.ocaml_slots.iter().map(|s| s.owner).collect();
            for b in &f.ocaml_bindings {
                if let OcamlBound::Module(OcamlModuleExpr::Structure(at)) = b.what
                    && owners.contains(&at)
                    && tree.applied_in_tree_only(fi, b)
                {
                    closed.insert((fi, at), &b.name);
                }
            }
        }
        // Functors applied, or handed on, where the tree does not say which.
        let mut unread: HashSet<&str> = HashSet::new();
        let mut handed_on: HashSet<Place> = HashSet::new();
        let mut handed_out: Vec<(usize, (u32, u32), Place)> = Vec::new();
        for (fi, f) in ocaml() {
            if f.ocaml_fills.is_empty() {
                continue;
            }
            let locals = std::cell::OnceCell::new();
            for fill in &f.ocaml_fills {
                let at = fill.site_byte;
                let to: Vec<(usize, u32)> = match &fill.to {
                    OcamlFillTo::Value => Vec::new(),
                    OcamlFillTo::Hole(h) => vec![(fi, *h)],
                    OcamlFillTo::Functor(path, arg) => {
                        let names: Vec<&str> = path.split('.').collect();
                        let functor = tree.path(fi, &names, at, 0);
                        match functor.place {
                            Place::In(file, Some(body)) => {
                                let own = functor.applied.unwrap_or((file, body));
                                if functor.applied.is_some() {
                                    handed_on.insert(functor.place);
                                }
                                slots
                                    .get(&(own.0, own.1, arg))
                                    .into_iter()
                                    .flatten()
                                    .map(|h| (own.0, *h))
                                    .collect()
                            }
                            Place::External => Vec::new(),
                            _ => {
                                unread.extend(names.last());
                                Vec::new()
                            }
                        }
                    }
                    OcamlFillTo::Function(path, arg) => {
                        let locals =
                            locals.get_or_init(|| crate::scope::FileLocals::build(f));
                        match tree.value(fi, path, at, locals) {
                            Some(Answer::Found {
                                target: Target::Value(file, Some(def)),
                                ..
                            }) => slots
                                .get(&(file, def, arg))
                                .into_iter()
                                .flatten()
                                .map(|h| (file, *h))
                                .collect(),
                            _ => Vec::new(),
                        }
                    }
                };
                let module = tree.written(fi, &fill.module, at, 0);
                handed_on.insert(module.place);
                if to.is_empty() {
                    handed_out.push((fi, (at, fill.site_line), module.place));
                }
                for hole in to {
                    let hole = filled.entry(hole).or_default();
                    hole.modules.push((module.place, module.doubt, (fi, at)));
                }
            }
        }
        for ((fi, body), name) in closed {
            if unread.contains(name) || handed_on.contains(&Place::In(fi, Some(body))) {
                continue;
            }
            for s in &tree.facts[fi].ocaml_slots {
                if s.owner == body
                    && let Some(h) = filled.get_mut(&(fi, s.hole))
                {
                    h.open = false;
                }
            }
        }
        Holes { filled, handed_out }
    }

    /// The modules `place` may be, a hole being those handed to it: by the
    /// application `by` where that is known. Sets `open` when there may be
    /// others.
    fn behind(
        &self,
        place: Place,
        doubt: bool,
        by: Option<(usize, u32)>,
        open: &mut bool,
    ) -> Vec<(Place, bool)> {
        let mut out: Vec<(Place, bool)> = Vec::new();
        let mut seen: HashSet<Place> = HashSet::new();
        let mut left = vec![(place, doubt)];
        while let Some((place, doubt)) = left.pop() {
            let Place::Hole(file, hole) = place else {
                match out.iter_mut().find(|(p, _)| *p == place) {
                    Some((_, d)) => *d &= doubt,
                    None => out.push((place, doubt)),
                }
                continue;
            };
            // A recursive functor hands its own parameter on.
            if !seen.insert(place) {
                continue;
            }
            let Some(hole) = self.filled.get(&(file, hole)) else {
                *open = true;
                continue;
            };
            let before = left.len();
            left.extend(
                hole.modules
                    .iter()
                    .rev()
                    .filter(|(_, _, site)| Some(*site) == by)
                    .map(|(p, d, _)| (*p, *d || doubt)),
            );
            if left.len() > before {
                continue;
            }
            *open |= hole.open || hole.modules.is_empty();
            if hole.modules.len() > MAX_HANDED {
                *open = true;
                continue;
            }
            let more = hole.modules.iter().rev();
            left.extend(more.map(|(p, d, _)| (*p, *d || doubt)));
        }
        out
    }

    /// The definitions a module holds, those it includes too, in source
    /// order.
    fn values_of(&self, tree: &Tree<'_>, place: Place) -> Vec<(usize, u32)> {
        let mut out = Vec::new();
        let mut seen: HashSet<Place> = HashSet::new();
        let mut left = self.behind(place, false, None, &mut false);
        while let Some((place, _)) = left.pop() {
            let Place::In(file, structure) = place else {
                continue;
            };
            if !seen.insert(place) {
                continue;
            }
            for (i, b) in tree.facts[file].ocaml_bindings.iter().enumerate() {
                if b.structure != structure || b.local {
                    continue;
                }
                match b.what {
                    OcamlBound::Value(Some(def)) => out.push((file, def)),
                    OcamlBound::Include(_) => {
                        if let Answer::Found {
                            target: Target::Module(m),
                            ..
                        } = tree.bound(file, i, 0)
                        {
                            left.extend(self.behind(m.place, false, None, &mut false));
                        }
                    }
                    _ => {}
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The definitions `path.name` reaches where [`Tree::value`] finds none
    /// for a hole on the way, and whether it may be another. `None` when
    /// nothing is found.
    fn value(
        &self,
        tree: &Tree<'_>,
        (file, at): (usize, u32),
        path: &[&str],
        name: &str,
    ) -> Option<(Vec<(usize, u32)>, bool)> {
        let mut open = false;
        let named = (Kind::Value, name);
        let found = if path.is_empty() {
            let spreads = tree.spreads_at(file, at);
            self.spread(tree, file, (spreads, None), named, &mut open, 0)
        } else {
            let mut found = Vec::new();
            for m in self.modules(tree, file, path, at, &mut open) {
                let values = self.member(tree, m, named, &mut open, 0);
                found.extend(values);
            }
            found
        };
        let mut defs: Vec<(usize, u32)> = Vec::new();
        for (target, doubt) in found {
            open |= doubt;
            match target {
                Target::Value(file, Some(def)) => {
                    if !defs.contains(&(file, def)) {
                        defs.push((file, def));
                    }
                }
                _ => open = true,
            }
        }
        open |= defs.len() > 1;
        (!defs.is_empty()).then_some((defs, open))
    }

    /// The modules a path names, each hole on the way being those handed to
    /// it.
    fn modules(
        &self,
        tree: &Tree<'_>,
        file: usize,
        path: &[&str],
        at: u32,
        open: &mut bool,
    ) -> Vec<Reached> {
        let Some((head, rest)) = path.split_first() else {
            return Vec::new();
        };
        let mut found = self.unfold(tree.path(file, &[*head], at, 0), None, open);
        for name in rest {
            let mut next = Vec::new();
            for m in found {
                for (t, doubt) in self.member(tree, m, (Kind::Module, name), open, 0) {
                    if let Target::Module(inner) = t {
                        let inner = Reached {
                            place: inner.place,
                            doubt,
                            applied: inner.applied,
                        };
                        next.extend(self.unfold(inner, m.applied, open));
                    }
                }
            }
            found = next;
        }
        found
    }

    /// `m`, or the modules handed to it if it is a hole, by the application
    /// `by` where that is known.
    fn unfold(
        &self,
        m: Reached,
        by: Option<(usize, u32)>,
        open: &mut bool,
    ) -> Vec<Reached> {
        if !matches!(m.place, Place::Hole(..)) {
            return vec![m];
        }
        self.behind(m.place, m.doubt, by, open)
            .into_iter()
            .map(|(place, doubt)| Reached::at(place, doubt))
            .collect()
    }

    /// The member `name` of a module, looked for in the holes it includes
    /// too. Sets `open` when it may be another.
    fn member(
        &self,
        tree: &Tree<'_>,
        m: Reached,
        (kind, name): (Kind, &str),
        open: &mut bool,
        depth: u8,
    ) -> Vec<(Target, bool)> {
        match tree.member(m.place, kind, name, 0) {
            Answer::Found { target, doubt } => return vec![(target, doubt || m.doubt)],
            Answer::Missing { opaque: true, .. } if depth < 8 => {
                if let Place::In(file, structure) = m.place {
                    let includes = tree.index[&file].includes.get(&structure);
                    let includes = includes.into_iter().flatten().rev().copied();
                    let spreads = (includes.collect(), m.applied);
                    return self.spread(tree, file, spreads, (kind, name), open, depth);
                }
            }
            Answer::Missing { .. } => {}
        }
        *open = true;
        Vec::new()
    }

    /// The member `name` the first of the `open`s and `include`s with a hole
    /// on the way, latest first, brings. The code they are in is reached by
    /// the application `by`.
    fn spread(
        &self,
        tree: &Tree<'_>,
        file: usize,
        (spreads, by): (Vec<usize>, Option<(usize, u32)>),
        named: (Kind, &str),
        open: &mut bool,
        depth: u8,
    ) -> Vec<(Target, bool)> {
        *open = true;
        for b in spreads {
            let Answer::Found {
                target: Target::Module(m),
                doubt,
            } = tree.bound(file, b, 0)
            else {
                continue;
            };
            let binding = &tree.facts[file].ocaml_bindings[b];
            let modules = match &binding.what {
                // Opaque where a member of a hole is meant: `X.Sub.(f x)`.
                OcamlBound::Open(OcamlModuleExpr::Path(p))
                | OcamlBound::Include(OcamlModuleExpr::Path(p))
                    if m.place == Place::Opaque =>
                {
                    let before = binding.from.saturating_sub(1);
                    self.modules(tree, file, &segments(p), before, open)
                }
                _ => {
                    let m = Reached {
                        place: m.place,
                        doubt,
                        applied: m.applied,
                    };
                    self.unfold(m, by, open)
                }
            };
            let mut found = Vec::new();
            for m in modules {
                found.extend(self.member(tree, m, named, open, depth + 1));
            }
            if !found.is_empty() {
                return found;
            }
        }
        Vec::new()
    }

    /// Whether a module nothing is seen handed to is open at a byte of a
    /// file.
    fn unfilled(&self, tree: &Tree<'_>, file: usize, at: u32) -> bool {
        tree.spreads_at(file, at).into_iter().any(|b| {
            let Answer::Found {
                target: Target::Module(m),
                ..
            } = tree.bound(file, b, 0)
            else {
                return false;
            };
            matches!(m.place, Place::Hole(..))
                && self
                    .behind(m.place, false, None, &mut false)
                    .iter()
                    .all(|(p, _)| !matches!(p, Place::In(..)))
        })
    }
}

impl Tree<'_> {
    /// The `open`s and `include`s in scope at a byte of a file, latest first.
    fn spreads_at(&self, file: usize, at: u32) -> Vec<usize> {
        let bindings = &self.facts[file].ocaml_bindings;
        let sees = |b: &usize| bindings[*b].from <= at && at < bindings[*b].to;
        let all = self.index.get(&file).map_or(&[][..], |ix| &ix.spreads);
        all.iter().rev().copied().filter(sees).collect()
    }

    /// Whether only the tree's own files can apply the functor `b` binds:
    /// one of a function, of a `dune` executable, or one the file's `.mli`
    /// does not show.
    fn applied_in_tree_only(&self, file: usize, b: &OcamlBinding) -> bool {
        let program = self.facts[file]
            .ocaml_unit
            .as_ref()
            .is_some_and(|u| u.libraries.is_some() && u.library.is_none());
        let hidden = self.interfaces.get(&file).is_some_and(|i| {
            if b.structure.is_none() {
                !i.open && !i.own.contains(b.name.as_str())
            } else {
                !i.nested_open && !i.open && !i.all.contains(b.name.as_str())
            }
        });
        b.local || program || hidden
    }

    /// What a value name, or a path with one at its end, means at a byte of
    /// a file. `None` for a parameter.
    fn value(
        &self,
        file: usize,
        written: &str,
        at: u32,
        locals: &crate::scope::FileLocals,
    ) -> Option<Answer> {
        let Some((path, name)) = written.rsplit_once('.') else {
            let (answer, from) = self.lookup(file, Kind::Value, written, at, 0);
            // A parameter bound since.
            let hidden = locals
                .binding_at(written, at)
                .is_some_and(|(start, _)| start >= from);
            return (!hidden).then_some(answer);
        };
        let path: Vec<&str> = path.split('.').collect();
        let module = self.path(file, &path, at, 0);
        let found = self.member(module.place, Kind::Value, name, 0);
        Some(found.in_doubt(module.doubt))
    }
}

/// The definitions a read names, and whether each is a guess.
type Named = Vec<(FileId, u32, bool)>;

/// The modules of `A.B`.
fn segments(path: &str) -> Vec<&str> {
    path.split('.').filter(|s| !s.is_empty()).collect()
}

/// Settles the calls and function values of every OCaml file that lead to
/// a binding of the tree, and those that cannot, and the values it reads.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| !f.ocaml_bindings.is_empty()) {
        return;
    }
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    let mut reads: Vec<(usize, usize, Named)> = Vec::new();
    let mut handed_out: Vec<(usize, OcamlRead)> = Vec::new();
    {
        let facts = &*facts;
        let defined: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "ocaml")
            .flat_map(|f| &f.definitions)
            .map(|d| d.simple_name.as_str())
            .collect();
        let tree = Tree::build(facts);
        let holes = Holes::build(&tree);
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "ocaml" {
                continue;
            }
            let locals = crate::scope::FileLocals::build(f);
            for (ri, r) in f.references.iter().enumerate() {
                if !r.receiver_hint.is_empty() || !plain(&r.name) {
                    continue;
                }
                let (path, name) = r.name.rsplit_once('.').unwrap_or(("", &r.name));
                if !defined.contains(name) {
                    continue;
                }
                let Some(answer) = tree.value(fi, &r.name, r.site_byte, &locals) else {
                    continue;
                };
                let (defs, doubtful): (Vec<(FileId, u32)>, bool) = match answer {
                    Answer::Found {
                        target: Target::Value(file, def),
                        doubt,
                    } => (
                        def.map(|at| (facts[file].file, at)).into_iter().collect(),
                        doubt,
                    ),
                    Answer::Missing { opaque, .. } => {
                        let site = (fi, r.site_byte);
                        let found = (opaque && !is_stdlib(&r.name))
                            .then(|| holes.value(&tree, site, &segments(path), name))
                            .flatten();
                        match found {
                            Some((defs, open)) => {
                                let at = |(f, at): (usize, u32)| (facts[f].file, at);
                                (defs.into_iter().map(at).collect(), open)
                            }
                            // A functor's parameter no application of the
                            // tree fills may: left to the name, unless that
                            // is a function of this file out of scope.
                            None if path.is_empty()
                                && opaque
                                && f.definitions
                                    .iter()
                                    .all(|d| d.simple_name != name)
                                && holes.unfilled(&tree, fi, r.site_byte) =>
                            {
                                continue;
                            }
                            // Nothing the tree shows binds it: the standard
                            // library's, or an opened module's.
                            None if path.is_empty() => (Vec::new(), false),
                            None => continue,
                        }
                    }
                    Answer::Found { .. } => continue,
                };
                let qn = if path.is_empty() {
                    format!("{}.{name}", unit_name(f).unwrap_or_default())
                } else {
                    r.name.clone()
                };
                answers.push((fi, ri, NsCall { qn, defs, doubtful }));
            }
            if f.ocaml_reads.is_empty() {
                continue;
            }
            // Calls, and the function values kept, have edges of their own,
            // but where `--fanout-cap` drops those through a hole.
            let known: HashSet<(u32, &str)> = f
                .references
                .iter()
                .map(|r| (r.site_byte, r.name.as_str()))
                .collect();
            for (i, r) in f.ocaml_reads.iter().enumerate() {
                let name = r.name.rsplit('.').next().unwrap_or(&r.name);
                if !defined.contains(name) || !plain(&r.name) {
                    continue;
                }
                match tree.value(fi, &r.name, r.site_byte, &locals) {
                    Some(Answer::Found {
                        target: Target::Value(file, Some(def)),
                        doubt,
                    }) if !known.contains(&(r.site_byte, r.name.as_str())) => {
                        reads.push((fi, i, vec![(facts[file].file, def, doubt)]));
                    }
                    Some(Answer::Missing { opaque: true, .. }) if !is_stdlib(&r.name) => {
                        let path =
                            segments(r.name.rsplit_once('.').map_or("", |(p, _)| p));
                        let found = holes.value(&tree, (fi, r.site_byte), &path, name);
                        let defs = found.into_iter().flat_map(|(defs, _)| defs);
                        let defs = defs.map(|(f, at)| (facts[f].file, at, true));
                        reads.push((fi, i, defs.collect()));
                    }
                    _ => {}
                }
            }
        }
        // What an outside functor does with the module it is given: any of
        // its values may be used.
        if facts.iter().any(|f| !f.ocaml_reads.is_empty()) {
            for (fi, (at, line), place) in &holes.handed_out {
                let defs = holes.values_of(&tree, *place);
                let defs = defs.into_iter().map(|(f, at)| (facts[f].file, at, true));
                handed_out.push((
                    *fi,
                    OcamlRead {
                        name: String::new(),
                        site_line: *line,
                        site_byte: *at,
                        defs: defs.collect(),
                    },
                ));
            }
        }
    }
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
    for (fi, i, defs) in reads {
        facts[fi].ocaml_reads[i].defs = defs;
    }
    for (fi, read) in handed_out {
        facts[fi].ocaml_reads.push(read);
    }
}

/// The reads of values ([`FileFacts::ocaml_reads`]) for the dead-code
/// report: reference edges from the function around each, and those at a
/// file's own level.
pub fn read_edges(
    graph: &Graph,
    facts: &[FileFacts],
) -> (Vec<CallEdge>, Vec<TopLevelBinding>) {
    let (mut edges, mut top_level) = (Vec::new(), Vec::new());
    if facts.iter().all(|f| f.ocaml_reads.is_empty()) {
        return (edges, top_level);
    }
    let by_place: HashMap<(FileId, u32), CallableId> = graph
        .callables
        .values()
        .filter(|c| c.language == "ocaml" && !c.synthetic)
        .map(|c| ((c.file, c.start_byte), c.id))
        .collect();
    for f in facts.iter().filter(|f| !f.ocaml_reads.is_empty()) {
        let spans = crate::spans::SpanIndex::build(&f.definitions);
        let named = f
            .ocaml_reads
            .iter()
            .flat_map(|r| r.defs.iter().map(move |def| (r, def)));
        for (r, (file, at, doubt)) in named {
            let Some(&dst) = by_place.get(&(*file, *at)) else {
                continue;
            };
            let confidence = match *doubt {
                true => Confidence::Medium,
                false => Confidence::High,
            };
            let src = spans
                .enclosing(&f.definitions, r.site_byte)
                .and_then(|i| by_place.get(&(f.file, f.definitions[i].start_byte)));
            match src {
                Some(src) if *src == dst => {}
                Some(src) => edges.push(CallEdge {
                    src: *src,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence,
                    via: Via::Reference,
                    resolver: ResolverId::new("ocaml:value-read"),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                }),
                None => top_level.push(TopLevelBinding {
                    file: f.file,
                    site_byte: r.site_byte,
                    site_line: r.site_line,
                    name: r.name.clone(),
                    targets: vec![dst],
                    confidence,
                    bound: true,
                    exclusive: true,
                }),
            }
        }
    }
    (edges, top_level)
}
