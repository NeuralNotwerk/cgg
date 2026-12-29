//! Python receivers whose class other declarations settle: an attribute
//! chain (`self.agents.writer.run`) and an entry of a dict the tree builds
//! (`AGENTS["writer"].run`, `AGENTS[name].run`).
//!
//! Runs after `type_hints::settle_python_member_refs`, on the calls and the
//! registrar arguments it left untyped. Nothing here is certain — a field
//! or an entry can be written elsewhere — so every type is marked
//! `weak_receiver_type`, which binds no better than `medium`. A plain
//! untyped parameter is never typed from its name.
//!
//! The same dicts say which functions a call of an entry reaches
//! (`HOOKS[name](x)`, `Api.load()` after `Api.load = load`), and the
//! constructor calls of the tree which ones a parameter stored in a field
//! holds (`self.check()` after `self.check = check` and `Runner(do_check)`).
//! Those calls have no name of their own to resolve, so [`emit`] adds their
//! edges, at `medium`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{
    DefVariant, FileFacts, HeldTarget, KeyedObject, ParamField, RefRecord, VALUE_REF_HINT,
};

/// How many modules a name is followed through (`from .reg import AGENTS`
/// in a package's `__init__`), and how many bases up a class is read.
const MAX_HOPS: u8 = 4;

/// The run's Python modules, as far as the dicts, stored parameters and
/// functions read here need them.
#[derive(Debug, Default)]
pub struct KeyedIndex {
    modules: Vec<PyModule>,
    /// By the last component of the module's path.
    by_name: HashMap<String, Vec<usize>>,
    by_file: HashMap<FileId, usize>,
    /// Fields two classes of one bare name give different types: which
    /// class a chain passes through is not known, so neither is the type.
    conflicting: HashSet<(String, String)>,
    /// The functions the tree hands to a class for the parameter it stores
    /// in a field, by module, class and field.
    stored: HashMap<(usize, String, String), Vec<(usize, u32)>>,
    /// The fields of `stored`.
    stored_fields: HashSet<String>,
    /// The attributes functions are held under ([`KeyedObject::member`]).
    members: HashSet<String>,
}

#[derive(Debug, Default)]
struct PyModule {
    file: FileId,
    path: PathBuf,
    /// The module's path components (`pkg/reg.py`, `pkg/reg/__init__.py`
    /// → `…, pkg, reg`).
    module: Vec<String>,
    /// Its module-level dicts and members.
    objects: Vec<KeyedObject>,
    items: Vec<ImportedName>,
    functions: HashMap<String, Vec<Function>>,
    /// Class path and bases as written, by bare name.
    classes: HashMap<String, Vec<(String, Vec<String>)>>,
    /// By the class that stores them.
    param_fields: HashMap<String, Vec<ParamField>>,
}

/// `from spec import orig as local`, or `import spec as local` (`orig`
/// empty).
#[derive(Debug)]
struct ImportedName {
    local: String,
    orig: String,
    spec: String,
}

#[derive(Debug)]
struct Function {
    qualified_name: String,
    start: u32,
    method: bool,
}

fn components(p: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in p.components() {
        match c {
            Component::Normal(s) => out.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => {
                out.pop();
            }
            _ => {}
        }
    }
    out
}

fn module_path(p: &Path) -> Vec<String> {
    let mut path = components(p);
    if let Some(last) = path.pop() {
        let stem = last.rsplit_once('.').map_or(last.as_str(), |(s, _)| s);
        if stem != "__init__" {
            path.push(stem.to_string());
        }
    }
    path
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

fn head(path: &str) -> &str {
    path.split('.').next().unwrap_or(path)
}

/// `orig` under the module `spec`.
fn joined(spec: &str, orig: &str) -> String {
    let dot = if spec.ends_with('.') { "" } else { "." };
    format!("{spec}{dot}{orig}")
}

/// The one element of `it`, when there is exactly one.
fn sole<T>(mut it: impl Iterator<Item = T>) -> Option<T> {
    let first = it.next()?;
    it.next().is_none().then_some(first)
}

fn imported_names(f: &FileFacts) -> Vec<ImportedName> {
    let mut out = Vec::new();
    for i in &f.imports {
        let spec = i.path.trim();
        match i.kind.as_str() {
            "from-import" => out.extend(i.alias.split(',').map(|item| {
                let item = item.trim();
                let (orig, local) = item
                    .split_once(" as ")
                    .map_or((item, item), |(o, l)| (o.trim(), l.trim()));
                ImportedName {
                    local: local.to_string(),
                    orig: orig.to_string(),
                    spec: spec.to_string(),
                }
            })),
            "import" => out.push(ImportedName {
                local: if i.alias.trim().is_empty() {
                    spec.to_string()
                } else {
                    i.alias.trim().to_string()
                },
                orig: String::new(),
                spec: spec.to_string(),
            }),
            _ => {}
        }
    }
    out
}

/// The type of the object each call of a method that stores a parameter is
/// made on, by the file, where the call starts and the method: `self`, or a
/// class as the file names it.
type Received<'a> = HashMap<(FileId, u32, &'a str), &'a str>;

fn received(all: &[FileFacts]) -> Received<'_> {
    let python = || all.iter().filter_map(|f| Some((f, f.py.as_ref()?)));
    let storing: HashSet<&str> = python()
        .flat_map(|(_, p)| &p.param_fields)
        .map(|p| p.method.as_str())
        .filter(|m| *m != "__init__")
        .collect();
    let mut out = HashMap::new();
    if storing.is_empty() {
        return out;
    }
    for (f, p) in python() {
        let calls: HashSet<(u32, &str)> = p
            .handed
            .iter()
            .filter(|h| storing.contains(h.method.as_str()))
            .map(|h| (h.call_byte, h.method.as_str()))
            .collect();
        if calls.is_empty() {
            continue;
        }
        for r in &f.references {
            let class = last(&r.receiver_hint).starts_with(|c: char| c.is_uppercase());
            if (class || r.receiver_hint == "self")
                && calls.contains(&(r.site_byte, r.name.as_str()))
            {
                out.insert((f.file, r.site_byte, r.name.as_str()), &*r.receiver_hint);
            }
        }
    }
    out
}

impl KeyedIndex {
    pub fn build(all: &[FileFacts]) -> Self {
        let mut ix = KeyedIndex::default();
        let python = || all.iter().filter(|f| f.language == "python");
        let mut fields: HashMap<(&str, &str), &str> = HashMap::new();
        for f in python() {
            for ft in &f.field_types {
                let key = (ft.owner.as_str(), ft.field.as_str());
                if *fields.entry(key).or_insert(&ft.type_name) != ft.type_name {
                    ix.conflicting.insert((ft.owner.clone(), ft.field.clone()));
                }
            }
        }
        // Only the names some dict, field or argument uses are indexed.
        let mut names: HashSet<&str> = HashSet::new();
        let mut functions: HashSet<&str> = HashSet::new();
        for f in python() {
            for o in &f.keyed_objects {
                if o.module_level {
                    names.insert(&o.container);
                    ix.members
                        .extend(o.key.iter().filter(|_| o.member).cloned());
                }
                if !o.value.is_empty() && o.method_of.is_empty() {
                    names.insert(head(&o.value));
                    functions.insert(last(&o.value));
                }
            }
        }
        let stores = python()
            .filter_map(|f| f.py.as_ref())
            .any(|p| !p.param_fields.is_empty());
        let received = received(all);
        if stores {
            names.extend(received.values().map(|r| head(r)));
            for p in python().filter_map(|f| f.py.as_ref()) {
                for h in &p.handed {
                    names.extend([head(&h.value), head(&h.class)]);
                    functions.insert(last(&h.value));
                }
                for s in p.param_fields.iter().filter(|s| !s.default.is_empty()) {
                    names.insert(&s.default);
                    functions.insert(&s.default);
                }
            }
            for f in python() {
                for b in f.classes.iter().flat_map(|c| &c.base_types) {
                    names.insert(head(b));
                }
            }
        }
        if names.is_empty() {
            return ix;
        }
        for f in python() {
            let mut m = PyModule {
                file: f.file,
                module: module_path(&f.path),
                path: f.path.clone(),
                objects: f
                    .keyed_objects
                    .iter()
                    .filter(|o| o.module_level)
                    .cloned()
                    .collect(),
                ..PyModule::default()
            };
            // Followed by the name each file gives it: an import of a
            // wanted name under another is found from the name it has there.
            m.items = imported_names(f)
                .into_iter()
                .filter(|i| {
                    i.orig == "*"
                        || names.contains(i.orig.as_str())
                        || names.contains(head(&i.local))
                })
                .collect();
            let classes: HashSet<&str> =
                f.classes.iter().map(|c| c.class_qn.as_str()).collect();
            for d in &f.definitions {
                if !functions.contains(d.simple_name.as_str())
                    || matches!(
                        d.variant,
                        DefVariant::Property
                            | DefVariant::Constructor
                            | DefVariant::Destructor
                    )
                {
                    continue;
                }
                let owner = d.qualified_name.rsplit_once('.').map_or("", |(o, _)| o);
                m.functions
                    .entry(d.simple_name.clone())
                    .or_default()
                    .push(Function {
                        qualified_name: d.qualified_name.clone(),
                        start: d.start_byte,
                        method: classes.contains(owner),
                    });
            }
            if stores {
                for c in &f.classes {
                    m.classes
                        .entry(last(&c.class_qn).to_string())
                        .or_default()
                        .push((c.class_qn.clone(), c.base_types.clone()));
                }
                if let Some(p) = &f.py {
                    for s in &p.param_fields {
                        let of = m.param_fields.entry(s.class_qn.clone());
                        of.or_default().push(s.clone());
                    }
                }
            }
            let at = ix.modules.len();
            if let Some(name) = m.module.last() {
                ix.by_name.entry(name.clone()).or_default().push(at);
            }
            ix.by_file.insert(f.file, at);
            ix.modules.push(m);
        }
        if stores {
            ix.store(all, &received);
        }
        ix
    }

    /// Fills [`Self::stored`] from the constructor calls of the tree, and
    /// the calls of `received`.
    fn store(&mut self, all: &[FileFacts], received: &Received) {
        let mut stored: HashMap<(usize, String, String), Vec<(usize, u32)>> =
            HashMap::new();
        for (at, m) in self.modules.iter().enumerate() {
            for p in m
                .param_fields
                .values()
                .flatten()
                .filter(|p| !p.default.is_empty())
            {
                if let Some(f) = self.function(at, &p.default, 0) {
                    stored
                        .entry((at, p.class_qn.clone(), p.field.clone()))
                        .or_default()
                        .push(f);
                }
            }
        }
        for f in all.iter().filter(|f| f.language == "python") {
            let (Some(p), Some(&at)) = (&f.py, self.by_file.get(&f.file)) else {
                continue;
            };
            let mut locals: Option<crate::scope::FileLocals> = None;
            for h in &p.handed {
                let (class, method) = match h.method.as_str() {
                    "" => (self.class(at, &h.class, 0), "__init__"),
                    m => match received.get(&(f.file, h.call_byte, m)) {
                        Some(&"self") => (Some((at, h.owner.clone())), m),
                        Some(class) => (self.class(at, class, 0), m),
                        None => continue,
                    },
                };
                let Some((home, class)) =
                    class.and_then(|(m, c)| self.storing_class(m, &c, method, 0))
                else {
                    continue;
                };
                let slots: Vec<&ParamField> = self.modules[home]
                    .param_fields
                    .get(&class)
                    .into_iter()
                    .flatten()
                    .filter(|s| s.method == method)
                    .filter(|s| {
                        if h.keyword.is_empty() {
                            s.index == Some(h.index)
                        } else {
                            s.param == h.keyword
                        }
                    })
                    .collect();
                if slots.is_empty() {
                    continue;
                }
                let target = if let Some(own) = h.value.strip_prefix("self.") {
                    self.method(at, &h.owner, own, 0)
                } else if locals
                    .get_or_insert_with(|| crate::scope::FileLocals::build(f))
                    .binds(head(&h.value), h.value_byte)
                {
                    None
                } else {
                    self.function(at, &h.value, 0)
                };
                let Some(target) = target else { continue };
                for s in slots {
                    stored
                        .entry((home, class.clone(), s.field.clone()))
                        .or_default()
                        .push(target);
                }
            }
        }
        for v in stored.values_mut() {
            v.sort_unstable();
            v.dedup();
        }
        self.stored_fields = stored.keys().map(|(_, _, f)| f.clone()).collect();
        self.stored = stored;
    }

    /// The modules `spec` may name from the file at `importer`.
    fn candidates<'a>(
        &'a self,
        importer: &Path,
        spec: &str,
    ) -> impl Iterator<Item = usize> + 'a {
        let level = spec.chars().take_while(|c| *c == '.').count();
        let rest = spec[level..].split('.').filter(|s| !s.is_empty());
        let relative = level > 0;
        let mut path = if relative {
            let mut dir = components(importer);
            dir.truncate(dir.len().saturating_sub(level));
            dir
        } else {
            Vec::new()
        };
        path.extend(rest.map(str::to_string));
        path.last()
            .and_then(|l| self.by_name.get(l))
            .into_iter()
            .flatten()
            .copied()
            .filter(move |&m| {
                let module = &self.modules[m].module;
                if relative {
                    *module == path
                } else {
                    module.ends_with(&path)
                }
            })
    }

    /// Follows `name` from module `at` to what `read` finds under it in
    /// one other module: through `from m import name`, `m.name` and star
    /// imports.
    fn follow<T>(
        &self,
        at: usize,
        name: &str,
        hops: u8,
        read: &dyn Fn(usize, &str, u8) -> Option<T>,
    ) -> Option<T> {
        if hops >= MAX_HOPS {
            return None;
        }
        let m = &self.modules[at];
        for i in &m.items {
            let (spec, name) = if i.local == name && !i.orig.is_empty() {
                (i.spec.clone(), i.orig.as_str())
            } else if let Some(member) = name
                .strip_prefix(i.local.as_str())
                .and_then(|r| r.strip_prefix('.'))
                && !i.local.is_empty()
            {
                if i.orig.is_empty() {
                    (i.spec.clone(), member)
                } else {
                    (joined(&i.spec, &i.orig), member)
                }
            } else {
                continue;
            };
            return sole(
                self.candidates(&m.path, &spec)
                    .filter(|&c| c != at)
                    .filter_map(|c| read(c, name, hops + 1)),
            );
        }
        if name.contains('.') {
            return None;
        }
        sole(m.items.iter().filter(|i| i.orig == "*").filter_map(|i| {
            sole(
                self.candidates(&m.path, &i.spec)
                    .filter(|&c| c != at)
                    .filter_map(|c| read(c, name, hops + 1)),
            )
        }))
    }

    /// The entries of the module-level dict `name` of module `at`, its own
    /// or one it imports.
    fn dict(
        &self,
        at: usize,
        name: &str,
        hops: u8,
    ) -> Option<Vec<(usize, &KeyedObject)>> {
        let own: Vec<(usize, &KeyedObject)> = self.modules[at]
            .objects
            .iter()
            .filter(|o| o.container == name)
            .map(|o| (at, o))
            .collect();
        if !own.is_empty() {
            return Some(own);
        }
        self.follow(at, name, hops, &|m, n, h| self.dict(m, n, h))
    }

    /// The dict `name` of the module `spec` names from the file at
    /// `importer`, when exactly one file of the tree is that module and
    /// builds or re-exports one.
    fn imported(
        &self,
        importer: &Path,
        spec: &str,
        name: &str,
    ) -> Vec<(usize, &KeyedObject)> {
        sole(
            self.candidates(importer, spec)
                .filter_map(|m| self.dict(m, name, 0)),
        )
        .unwrap_or_default()
    }

    /// The free function `name` (or `mod.name`) means in module `at`.
    fn function(&self, at: usize, name: &str, hops: u8) -> Option<(usize, u32)> {
        if let Some(own) = self.modules[at].functions.get(name) {
            let free = || own.iter().filter(|f| !f.method);
            let depth = |f: &&Function| f.qualified_name.matches('.').count();
            let outermost = free().map(|f| depth(&f)).min()?;
            return sole(free().filter(|f| depth(f) == outermost)).map(|f| (at, f.start));
        }
        self.follow(at, name, hops, &|m, n, h| self.function(m, n, h))
    }

    /// The class `name` (or `mod.Name`) means in module `at`.
    fn class(&self, at: usize, name: &str, hops: u8) -> Option<(usize, String)> {
        if let Some(own) = self.modules[at].classes.get(name) {
            return sole(own.iter()).map(|(qn, _)| (at, qn.clone()));
        }
        self.follow(at, name, hops, &|m, n, h| self.class(m, n, h))
    }

    /// The first of `class` and its bases for which `read` finds something.
    fn in_bases<T>(
        &self,
        at: usize,
        class: &str,
        hops: u8,
        read: &dyn Fn(usize, &str) -> Option<T>,
    ) -> Option<T> {
        if let Some(found) = read(at, class) {
            return Some(found);
        }
        if hops >= MAX_HOPS {
            return None;
        }
        let (_, bases) = self.modules[at]
            .classes
            .get(last(class))?
            .iter()
            .find(|(qn, _)| qn == class)?;
        bases.iter().find_map(|b| {
            let (m, c) = self.class(at, b, 0)?;
            self.in_bases(m, &c, hops + 1, read)
        })
    }

    /// The class of `class` and its bases whose `method` stores a
    /// parameter.
    fn storing_class(
        &self,
        at: usize,
        class: &str,
        method: &str,
        hops: u8,
    ) -> Option<(usize, String)> {
        self.in_bases(at, class, hops, &|m, c| {
            self.modules[m]
                .param_fields
                .get(c)
                .is_some_and(|of| of.iter().any(|p| p.method == method))
                .then(|| (m, c.to_string()))
        })
    }

    fn method(
        &self,
        at: usize,
        class: &str,
        name: &str,
        hops: u8,
    ) -> Option<(usize, u32)> {
        self.in_bases(at, class, hops, &|m, c| {
            let own = self.modules[m].functions.get(name)?;
            sole(own.iter().filter(|f| {
                f.method
                    && f.qualified_name
                        .rsplit_once('.')
                        .is_some_and(|(o, _)| o == c)
            }))
            .map(|f| (m, f.start))
        })
    }

    /// The functions handed to `class` for its field `field`.
    fn held_by(&self, at: usize, class: &str, field: &str) -> &[(usize, u32)] {
        self.in_bases(at, class, 0, &|m, c| {
            self.stored
                .get(&(m, c.to_string(), field.to_string()))
                .map(Vec::as_slice)
        })
        .unwrap_or_default()
    }
}

/// Splits `AGENTS["w"]` into the dict and what is between the brackets.
fn subscript(receiver: &str) -> Option<(&str, &str)> {
    let inner = receiver.strip_suffix(']')?;
    let open = inner.find('[')?;
    let key = inner[open + 1..].trim();
    // Not a slice, a nested subscript (`a[0]["k"]`) or a tuple.
    let plain = !key.is_empty() && !key.contains([':', ',', '[', ']']);
    let dict = &inner[..open];
    (plain && (dotted(dict) || dict.starts_with('{'))).then(|| (&inner[..open], key))
}

fn dotted(s: &str) -> bool {
    s.split('.').all(|p| {
        p.starts_with(|c: char| c.is_alphabetic() || c == '_')
            && p.chars().all(|c| c.is_alphanumeric() || c == '_')
    })
}

/// The string a key expression writes out, when it is a plain literal.
fn literal(key: &str) -> Option<&str> {
    let q = key.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let k = key.strip_prefix(q)?.strip_suffix(q)?;
    (!k.contains(['"', '\'', '\\'])).then_some(k)
}

/// Methods looked at for the one around a call: those of a class inside
/// that one come first.
const MAX_BEFORE: usize = 200;

/// What a call through a held value runs.
enum Held {
    /// A method, called as `receiver.name()`.
    Method {
        receiver: String,
        name: String,
    },
    Function(usize, u32),
}

struct Reader<'a> {
    me: Option<usize>,
    path: &'a Path,
    facts: &'a FileFacts,
    locals: crate::scope::FileLocals,
    params: Vec<(u32, u32, String, String)>,
    fields: &'a HashMap<String, HashMap<String, String>>,
    keyed: &'a KeyedIndex,
    /// Names bound to a dict's entry.
    names: HashMap<&'a str, Vec<&'a cgg_core::EntryName>>,
    /// The file's methods: where one starts, where it ends and its class.
    methods: Vec<(u32, u32, &'a str)>,
    cap: usize,
}

impl<'a> Reader<'a> {
    /// The classes the receiver written `recv` at `site` may hold: one, or
    /// for a dict entry under a key cgg cannot read each of its values'.
    fn classes(&self, recv: &str, site: u32) -> Vec<String> {
        if let Some((dict, key)) = subscript(recv) {
            return self.entry(dict, key, site);
        }
        if let Some(entry) = self.entry_of(recv, site) {
            return self.classes(entry, site);
        }
        if recv.contains('.') && dotted(recv) {
            return self.chain(recv, site).into_iter().collect();
        }
        Vec::new()
    }

    /// The dict entry the name `name` is bound to at `site`.
    fn entry_of(&self, name: &str, site: u32) -> Option<&'a str> {
        let names = self.names.get(name)?;
        let bound = self.locals.binding_at(name, site);
        names
            .iter()
            .find(|n| match bound {
                Some((start, _)) => n.start_byte == start,
                None => n.start_byte <= site && site < n.end_byte,
            })
            .map(|n| n.entry.as_str())
    }

    /// The functions and methods an entry written `recv` may hold.
    fn entry_functions(&self, recv: &str, site: u32) -> Vec<Held> {
        let Some((dict, key)) = subscript(recv) else {
            return Vec::new();
        };
        let wanted = literal(key);
        self.functions(self.dict(dict, site).into_iter().filter(|(_, o)| {
            !o.member
                && (wanted.is_none() || o.key.is_none() || o.key.as_deref() == wanted)
        }))
    }

    /// The functions `recv.name` was assigned (`Api.load = load`).
    fn member_functions(&self, recv: &str, name: &str, site: u32) -> Vec<Held> {
        self.functions(
            self.dict(recv, site)
                .into_iter()
                .filter(|(_, o)| o.member && o.key.as_deref() == Some(name)),
        )
    }

    /// What the values of `objects` name, nothing past the cap. A value
    /// cgg cannot read hides none of the others: the call may still run
    /// them.
    fn functions(
        &self,
        objects: impl Iterator<Item = (Option<usize>, &'a KeyedObject)>,
    ) -> Vec<Held> {
        let mut seen: BTreeSet<(Option<usize>, &str, &str)> = BTreeSet::new();
        for (at, o) in objects.filter(|(_, o)| !o.value.is_empty()) {
            // A parameter or local of the name holds something else.
            if at == self.me
                && o.method_of.is_empty()
                && self.locals.binds(head(&o.value), o.value_byte)
                && !o.value.starts_with("self.")
            {
                continue;
            }
            seen.insert((at, &o.method_of, &o.value));
        }
        if seen.len() > self.cap {
            return Vec::new();
        }
        seen.into_iter()
            .filter_map(|(at, class, value)| {
                if !class.is_empty() {
                    return Some(Held::Method {
                        receiver: class.to_string(),
                        name: value.to_string(),
                    });
                }
                if let Some(name) = value.strip_prefix("self.") {
                    return (at == self.me && !name.contains('.')).then(|| {
                        Held::Method {
                            receiver: "self".to_string(),
                            name: name.to_string(),
                        }
                    });
                }
                let (m, start) = self.keyed.function(at?, value, 0)?;
                Some(Held::Function(m, start))
            })
            .collect()
    }

    /// The functions handed to the class `r` is called on for the field it
    /// names: `self.check()`, `runner.check()` with a typed `runner`.
    fn stored_functions(&self, r: &RefRecord) -> Vec<Held> {
        let Some(at) = self.me else {
            return Vec::new();
        };
        let recv = r.receiver_hint.as_str();
        let class = if recv == "self" {
            // The last that begins before the call and holds it is the
            // innermost.
            let before = self
                .methods
                .partition_point(|(start, ..)| *start <= r.site_byte);
            self.methods[..before]
                .iter()
                .rev()
                .take(MAX_BEFORE)
                .find(|(_, end, _)| r.site_byte < *end)
                .map(|(_, _, owner)| (at, owner.to_string()))
        } else if last(recv).starts_with(|c: char| c.is_uppercase()) {
            self.keyed.class(at, recv, 0)
        } else {
            None
        };
        let Some((m, class)) = class else {
            return Vec::new();
        };
        let held = self.keyed.held_by(m, &class, &r.name);
        if held.len() > self.cap {
            return Vec::new();
        }
        held.iter().map(|(m, s)| Held::Function(*m, *s)).collect()
    }

    fn entry(&self, dict: &str, key: &str, site: u32) -> Vec<String> {
        let objects = self.dict(dict, site);
        let wanted = literal(key);
        // A string prefix, a concatenation: a key cgg cannot read is any
        // key, but a number indexes a list.
        if wanted.is_none() && key.starts_with(|c: char| c.is_ascii_digit() || c == '-') {
            return Vec::new();
        }
        let mut classes: BTreeSet<&str> = BTreeSet::new();
        for (_, o) in objects.into_iter().filter(|(_, o)| !o.member) {
            if wanted.is_none() || o.key.is_none() || o.key.as_deref() == wanted {
                if o.class.is_empty() {
                    return Vec::new();
                }
                classes.insert(&o.class);
            }
        }
        let most = if wanted.is_some() { 1 } else { self.cap };
        if classes.len() > most {
            return Vec::new();
        }
        classes.into_iter().map(str::to_string).collect()
    }

    /// The entries of the dict `name` means at `site`: the innermost
    /// scope's, else one an import brings.
    fn dict(&self, name: &str, site: u32) -> Vec<(Option<usize>, &KeyedObject)> {
        let away = |v: Vec<(usize, &'a KeyedObject)>| {
            v.into_iter().map(|(m, o)| (Some(m), o)).collect()
        };
        let here = |o: &&KeyedObject| {
            o.container == name && o.start_byte <= site && site < o.end_byte
        };
        let head = name.split('.').next().unwrap_or(name);
        let own = self
            .facts
            .keyed_objects
            .iter()
            .filter(here)
            .min_by_key(|o| o.end_byte - o.start_byte);
        if let Some(own) = own {
            if own.module_level && self.locals.binds(head, site) {
                return Vec::new();
            }
            return self
                .facts
                .keyed_objects
                .iter()
                .filter(here)
                .filter(|o| (o.start_byte, o.end_byte) == (own.start_byte, own.end_byte))
                .map(|o| (self.me, o))
                .collect();
        }
        if head == "self" || self.locals.binds(head, site) {
            return Vec::new();
        }
        for i in &self.facts.imports {
            if i.scope.is_some_and(|(s, e)| site < s || e <= site) {
                continue;
            }
            match i.kind.as_str() {
                "from-import" => {
                    for item in i.alias.split(',') {
                        let item = item.trim().trim_matches(['(', ')']).trim();
                        let (orig, local) = item
                            .split_once(" as ")
                            .map_or((item, item), |(o, l)| (o.trim(), l.trim()));
                        if local == name {
                            return away(self.keyed.imported(
                                self.path,
                                i.path.trim(),
                                orig,
                            ));
                        }
                        // `from pkg import reg` then `reg.AGENTS`.
                        if let Some(field) =
                            name.strip_prefix(local).and_then(|r| r.strip_prefix('.'))
                            && !local.is_empty()
                        {
                            let module = joined(i.path.trim(), orig);
                            return away(self.keyed.imported(self.path, &module, field));
                        }
                    }
                }
                "import" => {
                    let local = if i.alias.trim().is_empty() {
                        i.path.trim()
                    } else {
                        i.alias.trim()
                    };
                    if let Some(field) =
                        name.strip_prefix(local).and_then(|r| r.strip_prefix('.'))
                        && !field.contains('.')
                    {
                        return away(self.keyed.imported(
                            self.path,
                            i.path.trim(),
                            field,
                        ));
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }

    /// The class at the end of an attribute chain, when each hop is a field
    /// some class declares or constructs. The base is `self` (the method's
    /// own fields) or a parameter annotated with a class.
    fn chain(&self, recv: &str, site: u32) -> Option<String> {
        let (base, rest) = recv.split_once('.')?;
        let (mut ty, hops) = if base == "self" {
            let (first, hops) = rest.split_once('.')?;
            let var = format!("self.{first}");
            let start = |b: u32| {
                self.facts
                    .definitions
                    .iter()
                    .find(|d| {
                        d.start_byte == b && d.start_byte <= site && site < d.end_byte
                    })
                    .map(|d| d.end_byte - d.start_byte)
            };
            let t = self
                .facts
                .local_types
                .iter()
                .filter(|t| t.var_name == var && !t.type_name.is_empty())
                .filter_map(|t| Some((start(t.scope_byte)?, &t.type_name)))
                .min_by_key(|(w, _)| *w)?;
            (t.1.clone(), hops)
        } else {
            let b = self
                .locals
                .binding_decl_at(base, site)
                .filter(|b| b.param)?;
            let (_, _, _, ty) = self
                .params
                .iter()
                .filter(|(s, e, n, _)| n == base && *s <= b.start && b.start < *e)
                .min_by_key(|(s, e, _, _)| e - s)?;
            (ty.clone(), rest)
        };
        for hop in hops.split('.') {
            let class = ty.rsplit('.').next().unwrap_or(&ty);
            let next = self.fields.get(class)?.get(hop)?;
            if self
                .keyed
                .conflicting
                .contains(&(class.to_string(), hop.to_string()))
            {
                return None;
            }
            ty = next.clone();
        }
        ty.rsplit('.')
            .next()
            .is_some_and(|t| {
                t.starts_with(|c: char| c.is_uppercase())
                    && !cgg_core::stdlib::PY_OPEN_TYPES.contains(&t)
            })
            .then_some(ty)
    }
}

/// Types `facts`' chained and keyed receivers. A key cgg cannot read gives
/// the call one record per class, never more than `cap`.
pub fn type_receivers(
    facts: &mut FileFacts,
    fields: &HashMap<String, HashMap<String, String>>,
    keyed: &KeyedIndex,
    cap: usize,
) {
    if facts.language != "python" {
        return;
    }
    let names: HashMap<&str, Vec<&cgg_core::EntryName>> = {
        let mut by: HashMap<&str, Vec<&cgg_core::EntryName>> = HashMap::new();
        for n in facts.py.iter().flat_map(|p| &p.entry_names) {
            by.entry(&n.name).or_default().push(n);
        }
        by
    };
    // A guess at what `a` holds in `for a in AGENTS.values()` yields to
    // what `AGENTS` says.
    let guessed: HashMap<(u32, &str), &str> = facts
        .written_receivers
        .iter()
        .filter(|(_, _, recv)| names.contains_key(recv.as_str()))
        .map(|(b, n, recv)| ((*b, n.as_str()), recv.as_str()))
        .collect();
    let written = |r: &RefRecord| -> Option<String> {
        if r.weak_receiver_type
            && let Some(recv) = guessed.get(&(r.site_byte, r.name.as_str()))
        {
            return Some((*recv).to_string());
        }
        let recv = if r.receiver_hint == VALUE_REF_HINT {
            r.receiver_module.as_deref()?
        } else if r.typed_receiver || r.retyped_receiver {
            return None;
        } else {
            r.receiver_hint.as_str()
        };
        (recv.contains('.') || recv.ends_with(']') || names.contains_key(recv))
            .then(|| recv.to_string())
    };
    let wanted: Vec<(usize, String)> = facts
        .references
        .iter()
        .enumerate()
        .filter_map(|(i, r)| Some((i, written(r)?)))
        .collect();
    let calls_held = held_calls(facts, keyed, &names);
    let entry_calls = facts.py.as_ref().map_or(0, |p| p.entry_calls.len());
    if wanted.is_empty() && calls_held.is_empty() && entry_calls == 0 {
        return;
    }
    let classes: HashSet<&str> =
        facts.classes.iter().map(|c| c.class_qn.as_str()).collect();
    let mut methods = Vec::new();
    if !keyed.stored_fields.is_empty() {
        methods.extend(facts.definitions.iter().filter_map(|d| {
            let owner = d.qualified_name.rsplit_once('.')?.0;
            let of = classes.contains(owner);
            of.then_some((d.start_byte, d.end_byte, owner))
        }));
        methods.sort_unstable();
    }
    let reader = Reader {
        me: keyed.by_file.get(&facts.file).copied(),
        names,
        methods,
        path: &facts.path,
        facts,
        locals: crate::scope::FileLocals::build(facts),
        params: facts
            .definitions
            .iter()
            .filter(|d| d.signature_hint.contains(':'))
            .flat_map(|d| {
                crate::type_hints::collect_param_types(d, "python")
                    .into_iter()
                    .map(|(_, n, t)| (d.start_byte, d.end_byte, n, t))
            })
            .collect(),
        fields,
        keyed,
        cap,
    };
    let typed: Vec<(usize, String, Vec<String>)> = wanted
        .into_iter()
        .filter_map(|(i, recv)| {
            let r = &facts.references[i];
            // The plugin typed this registrar argument already.
            if facts
                .scoped_types
                .iter()
                .any(|t| t.name == recv && t.start_byte == r.site_byte)
            {
                return None;
            }
            let classes = reader.classes(&recv, r.site_byte);
            (!classes.is_empty()).then_some((i, recv, classes))
        })
        .collect();
    let (held, targets) = read_held(&reader, &calls_held);
    drop(reader);
    if let Some(p) = facts.py.as_mut() {
        p.targets = targets;
    }
    for (i, recv, classes) in typed {
        for (n, class) in classes.into_iter().enumerate() {
            let mut r = facts.references[i].clone();
            if r.receiver_hint == VALUE_REF_HINT {
                // The registrar matcher reads the type by the receiver's
                // name at the site: one name per class.
                let name = if n == 0 {
                    recv.clone()
                } else {
                    format!("{recv}#{n}")
                };
                facts.scoped_types.push(cgg_core::ScopedType {
                    name: name.clone(),
                    type_name: class,
                    start_byte: r.site_byte,
                    end_byte: r.site_byte + 1,
                });
                r.receiver_module = Some(name);
            } else {
                facts
                    .written_receivers
                    .push((r.site_byte, r.name.clone(), recv.clone()));
                r.receiver_hint = class;
                r.typed_receiver = true;
                r.weak_receiver_type = true;
            }
            if n == 0 {
                facts.references[i] = r;
            } else {
                facts.references.push(r);
            }
        }
    }
    for (replaces, r) in held {
        match replaces {
            Some(i) => facts.references[i] = r,
            None => facts.references.push(r),
        }
    }
}

/// A call read by [`read_held`]: its place in the file's references.
enum HeldCall {
    /// `f()` with `f = HOOKS[name]`.
    Name(usize),
    /// `Api.load()`, `ns.load()`: with the receiver it is written with.
    Member(usize, String),
    /// `self.check()`.
    Field(usize),
}

/// The calls of `facts` that may run what a dict, an attribute or a stored
/// parameter holds.
fn held_calls(
    facts: &FileFacts,
    keyed: &KeyedIndex,
    names: &HashMap<&str, Vec<&cgg_core::EntryName>>,
) -> Vec<HeldCall> {
    let members: HashSet<&str> = keyed
        .members
        .iter()
        .map(String::as_str)
        .chain(
            facts
                .keyed_objects
                .iter()
                .filter(|o| o.member)
                .filter_map(|o| o.key.as_deref()),
        )
        .collect();
    if members.is_empty() && names.is_empty() && keyed.stored_fields.is_empty() {
        return Vec::new();
    }
    let mut as_written: Option<HashMap<(u32, &str), &str>> = None;
    let mut out = Vec::new();
    for (i, r) in facts.references.iter().enumerate() {
        if r.value_ref
            || r.property_read
            || r.receiver_hint == VALUE_REF_HINT
            || r.receiver_hint == cgg_core::STRING_REF_HINT
        {
            continue;
        }
        if r.receiver_hint.is_empty() {
            if !r.dot_call && names.contains_key(r.name.as_str()) {
                out.push(HeldCall::Name(i));
            }
            continue;
        }
        if keyed.stored_fields.contains(&r.name) {
            out.push(HeldCall::Field(i));
        }
        if members.contains(r.name.as_str()) {
            let written = as_written
                .get_or_insert_with(|| {
                    facts
                        .written_receivers
                        .iter()
                        .map(|(b, n, recv)| ((*b, n.as_str()), recv.as_str()))
                        .collect()
                })
                .get(&(r.site_byte, r.name.as_str()))
                .copied()
                .unwrap_or(&r.receiver_hint);
            if dotted(written) {
                out.push(HeldCall::Member(i, written.to_string()));
            }
        }
    }
    out
}

/// What the held calls and the calls of a dict's entry run: the method
/// calls to resolve (each in place of a reference, or added) and the
/// functions.
fn read_held(
    reader: &Reader<'_>,
    calls: &[HeldCall],
) -> (Vec<(Option<usize>, RefRecord)>, Vec<HeldTarget>) {
    let mut refs: Vec<(Option<usize>, RefRecord)> = Vec::new();
    let mut targets: Vec<HeldTarget> = Vec::new();
    let mut take = |site: &RefRecord, replaces: Option<usize>, held: Vec<Held>| {
        let mut replaces = replaces;
        for h in held {
            match h {
                Held::Method { receiver, name } => refs.push((
                    replaces.take(),
                    RefRecord {
                        name,
                        typed_receiver: receiver != "self",
                        receiver_hint: receiver,
                        dot_call: false,
                        weak_receiver_type: true,
                        ..site.clone()
                    },
                )),
                Held::Function(m, start_byte) => targets.push(HeldTarget {
                    site_byte: site.site_byte,
                    site_line: site.site_line,
                    name: site.name.clone(),
                    file: reader.keyed.modules[m].file,
                    start_byte,
                }),
            }
        }
    };
    let refs_of = &reader.facts.references;
    for c in calls {
        match c {
            HeldCall::Name(i) => {
                let r = &refs_of[*i];
                if let Some(entry) = reader.entry_of(&r.name, r.site_byte) {
                    take(r, Some(*i), reader.entry_functions(entry, r.site_byte));
                }
            }
            HeldCall::Member(i, recv) => {
                let r = &refs_of[*i];
                let mut held = reader.member_functions(recv, &r.name, r.site_byte);
                if held.is_empty() && *recv != r.receiver_hint {
                    held =
                        reader.member_functions(&r.receiver_hint, &r.name, r.site_byte);
                }
                take(r, None, held);
            }
            HeldCall::Field(i) => {
                let r = &refs_of[*i];
                take(r, None, reader.stored_functions(r));
            }
        }
    }
    for (site_byte, site_line, entry) in
        reader.facts.py.iter().flat_map(|p| &p.entry_calls)
    {
        let site = RefRecord {
            name: entry.clone(),
            site_byte: *site_byte,
            site_line: *site_line,
            ..RefRecord::default()
        };
        take(&site, None, reader.entry_functions(entry, *site_byte));
    }
    (refs, targets)
}

/// Adds the edges of [`cgg_core::PyFacts::targets`], where the resolvers
/// bound the call to nothing, and returns the calls outside every callable
/// with what they run.
pub fn emit(
    graph: &mut Graph,
    all: &[FileFacts],
    def_ids: &crate::intra_file::DefIdMap,
) -> Vec<crate::factories::TopLevelBinding> {
    type Site<'a> = (
        &'a FileFacts,
        Option<CallableId>,
        &'a HeldTarget,
        CallableId,
    );
    let mut by_start: HashMap<FileId, HashMap<u32, usize>> = HashMap::new();
    let wanted: HashSet<FileId> = all
        .iter()
        .filter_map(|f| f.py.as_ref())
        .flat_map(|p| p.targets.iter().map(|t| t.file))
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    for f in all.iter().filter(|f| wanted.contains(&f.file)) {
        by_start.insert(
            f.file,
            f.definitions
                .iter()
                .enumerate()
                .map(|(i, d)| (d.start_byte, i))
                .collect(),
        );
    }
    let is_test = |f: FileId| graph.files.get(&f).is_some_and(|r| r.test_role.is_some());
    let mut sites: Vec<Site<'_>> = Vec::new();
    for f in all {
        let Some(p) = f.py.as_ref().filter(|p| !p.targets.is_empty()) else {
            continue;
        };
        let spans = crate::spans::SpanIndex::build(&f.definitions);
        for t in &p.targets {
            let Some(dst) = by_start
                .get(&t.file)
                .and_then(|m| m.get(&t.start_byte))
                .and_then(|i| def_ids.get(&(t.file, *i as u32)))
            else {
                continue;
            };
            let src = spans
                .enclosing(&f.definitions, t.site_byte)
                .map(|i| i as u32)
                .or_else(|| {
                    f.module_scope
                        .as_ref()
                        .map(|_| cgg_core::MODULE_SCOPE_DEF_INDEX)
                })
                .and_then(|i| def_ids.get(&(f.file, i)).copied());
            // A fake a test hands in says nothing about the program's own
            // calls.
            if is_test(t.file) && !is_test(f.file) {
                continue;
            }
            sites.push((f, src, t, *dst));
        }
    }
    // A site the resolvers bound under the name it calls has its callee.
    let at: HashSet<(CallableId, u32)> = sites
        .iter()
        .filter_map(|(_, src, t, _)| Some(((*src)?, t.site_byte)))
        .collect();
    let bound: HashSet<(CallableId, u32, &str)> = graph
        .edges
        .iter()
        .filter(|e| at.contains(&(e.src, e.site_byte)))
        .filter_map(|e| {
            let name = graph.callables.get(&e.dst)?.simple_name.as_str();
            Some((e.src, e.site_byte, name))
        })
        .collect();
    let mut out: Vec<crate::factories::TopLevelBinding> = Vec::new();
    let mut edges: Vec<CallEdge> = Vec::new();
    let mut seen: HashSet<(CallableId, u32, CallableId)> = HashSet::new();
    let resolver = ResolverId::new("python-objects");
    for (f, src, t, dst) in sites {
        let Some(src) = src else {
            match out.last_mut() {
                Some(b) if b.file == f.file && b.site_byte == t.site_byte => {
                    if !b.targets.contains(&dst) {
                        b.targets.push(dst);
                    }
                }
                _ => out.push(crate::factories::TopLevelBinding {
                    file: f.file,
                    site_byte: t.site_byte,
                    site_line: t.site_line,
                    name: t.name.clone(),
                    targets: vec![dst],
                    confidence: Confidence::Medium,
                    bound: true,
                    exclusive: false,
                }),
            }
            continue;
        };
        if src == dst
            || bound.contains(&(src, t.site_byte, t.name.as_str()))
            || !seen.insert((src, t.site_byte, dst))
        {
            continue;
        }
        edges.push(CallEdge {
            src,
            dst,
            site_line: t.site_line,
            site_byte: t.site_byte,
            confidence: Confidence::Medium,
            via: Via::Direct,
            resolver: resolver.clone(),
            weight: 1,
            uncertain: Some(Uncertainty::GuessedType),
            removed: false,
        });
    }
    drop(bound);
    graph.edges.extend(edges);
    out
}
