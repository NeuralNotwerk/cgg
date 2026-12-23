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

use cgg_core::{
    FileFacts, NsCall, OcamlBinding, OcamlBound, OcamlModuleExpr, ids::FileId,
};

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
    /// A functor's parameter, a first-class module.
    Opaque,
}

#[derive(Clone, Copy, Debug)]
enum Target {
    /// A value, with the callable's start byte if it is one.
    Value(usize, Option<u32>),
    Module(Place),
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
                target: Target::Module(Place::External | Place::Opaque),
                ..
            } = self.bound(file, binding, depth)
        {
            return (MISSING, false);
        }
        match self.bound(file, binding, depth) {
            Answer::Found {
                target: Target::Module(place),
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
        let module = |place, doubt| Answer::Found {
            target: Target::Module(place),
            doubt,
        };
        match expr {
            OcamlModuleExpr::Structure(at) => module(Place::In(file, Some(*at)), false),
            OcamlModuleExpr::Opaque => module(Place::Opaque, false),
            OcamlModuleExpr::Path(p) => {
                let key = (file, binding);
                if let Some(known) = self.evaluated.borrow().get(&key) {
                    // Read while it is being read: it names itself.
                    return known.unwrap_or(module(Place::Opaque, false));
                }
                self.evaluated.borrow_mut().insert(key, None);
                let names: Vec<&str> = p.split('.').collect();
                // Before it took effect.
                let (place, doubt) =
                    self.path(file, &names, b.from.saturating_sub(1), depth + 1);
                let answer = module(place, doubt);
                self.evaluated.borrow_mut().insert(key, Some(answer));
                answer
            }
        }
    }

    /// The module a path names at a byte of a file.
    fn path(&self, file: usize, names: &[&str], at: u32, depth: u8) -> (Place, bool) {
        let Some((head, rest)) = names.split_first() else {
            return (Place::Opaque, false);
        };
        if depth > MAX_DEPTH {
            return (Place::Opaque, false);
        }
        let (mut place, mut doubt) =
            match self.lookup(file, Kind::Module, head, at, depth).0 {
                Answer::Found {
                    target: Target::Module(place),
                    doubt,
                } => (place, doubt),
                Answer::Found { .. } => return (Place::Opaque, false),
                Answer::Missing { external, opaque } => match self.unit(file, head) {
                    // `open Core`, then `List.f`: Core's, whatever file of
                    // the tree is named `list.ml`.
                    Some(_) if external && is_stdlib(head) => (Place::External, false),
                    Some((place, guess)) => (place, guess || external || opaque),
                    None if opaque => (Place::Opaque, false),
                    None => (Place::External, false),
                },
            };
        for name in rest {
            match self.member(place, Kind::Module, name, depth + 1) {
                Answer::Found {
                    target: Target::Module(p),
                    doubt: d,
                } => {
                    place = p;
                    doubt |= d;
                }
                Answer::Missing {
                    external: true,
                    opaque: false,
                } => return (Place::External, false),
                _ => return (Place::Opaque, false),
            }
        }
        (place, doubt)
    }

    /// The member `name` of a module.
    fn member(&self, place: Place, kind: Kind, name: &str, depth: u8) -> Answer {
        let (file, structure) = match place {
            Place::In(file, structure) => (file, structure),
            Place::Library(l) => {
                let unit = self.libraries[l].modules.get(name);
                return match unit {
                    Some(u) if kind == Kind::Module => Answer::Found {
                        target: Target::Module(Place::In(*u, None)),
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
            Place::Opaque => {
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

fn is_stdlib(module: &str) -> bool {
    cgg_core::stdlib::stdlib_names("ocaml").is_some_and(|names| names.contains(module))
}

/// A value name, or a module path with one at its end, as written with no
/// operator and no functor application.
fn plain(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '\'' | '.'))
}

/// Settles the calls and function values of every OCaml file that lead to
/// a binding of the tree, and those that cannot.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| !f.ocaml_bindings.is_empty()) {
        return;
    }
    let mut answers: Vec<(usize, usize, NsCall)> = Vec::new();
    {
        let facts = &*facts;
        let defined: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "ocaml")
            .flat_map(|f| &f.definitions)
            .map(|d| d.simple_name.as_str())
            .collect();
        let tree = Tree::build(facts);
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "ocaml" {
                continue;
            }
            let locals = crate::scope::FileLocals::build(f);
            for (ri, r) in f.references.iter().enumerate() {
                if !r.receiver_hint.is_empty() || !plain(&r.name) {
                    continue;
                }
                let names: Vec<&str> = r.name.split('.').collect();
                let Some((name, path)) = names.split_last() else {
                    continue;
                };
                if !defined.contains(name) {
                    continue;
                }
                let answer = if path.is_empty() {
                    let (answer, from) =
                        tree.lookup(fi, Kind::Value, name, r.site_byte, 0);
                    // A parameter bound since.
                    if locals
                        .binding_at(name, r.site_byte)
                        .is_some_and(|(start, _)| start >= from)
                    {
                        continue;
                    }
                    answer
                } else {
                    let (place, doubt) = tree.path(fi, path, r.site_byte, 0);
                    tree.member(place, Kind::Value, name, 0).in_doubt(doubt)
                };
                let (defs, doubtful): (Vec<(FileId, u32)>, bool) = match answer {
                    Answer::Found {
                        target: Target::Value(file, def),
                        doubt,
                    } => (
                        def.map(|at| (facts[file].file, at)).into_iter().collect(),
                        doubt,
                    ),
                    // Nothing the tree shows binds it: the standard
                    // library's, or an opened module's.
                    Answer::Missing { opaque: false, .. } if path.is_empty() => {
                        (Vec::new(), false)
                    }
                    _ => continue,
                };
                let qn = if path.is_empty() {
                    format!("{}.{name}", unit_name(f).unwrap_or_default())
                } else {
                    r.name.clone()
                };
                answers.push((fi, ri, NsCall { qn, defs, doubtful }));
            }
        }
    }
    for (fi, ri, call) in answers {
        facts[fi].ns_calls.insert(ri, call);
    }
}
