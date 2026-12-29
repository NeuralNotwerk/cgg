//! C++ unqualified name lookup over the candidates of a bare call.
//!
//! `run()` in a member function searches the function's class, then its
//! bases, then the class around it, and only then the enclosing
//! namespaces; the first scope declaring the name hides the rest, and a
//! class that declares it also turns argument-dependent lookup off. A
//! function that is no member never names a member bare. `::f()` starts
//! at the global scope.
//!
//! Both passes read a name here: `intra_file` over the file's own
//! candidates, and `cross_file` over those with what the includes bring.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::graph::{CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{CallableKind, CppUsing, FileFacts};

use cgg_lang::member_values::DEPENDENT;

use crate::cross_file::cpp_class_name;

/// The C++ classes of the run, read once and shared by the same-file and
/// the cross-file pass.
#[derive(Debug, Default)]
pub struct CppTables {
    /// Callables declared inside a class (`DefRecord::class_member`).
    members: HashSet<CallableId>,
    /// The classes of the run by [`named_scopes`] path.
    classes: HashSet<String>,
    /// Their paths by bare name, each once.
    by_name: HashMap<String, Vec<String>>,
    /// Bare class name → its bases' bare names.
    bases: HashMap<String, Vec<String>>,
    /// Type alias → the bare names it stands for, every file's kept.
    aliases: HashMap<String, Vec<String>>,
    /// What an alias that stands for several types stands for.
    forked: HashSet<String>,
    read: CppBases,
    /// The bare names classes of the run derive from.
    base_names: HashSet<String>,
    /// The other names the run gives a scope or a type: an owner no class
    /// is recorded for (its head is a macro), an object-like macro.
    scopes: HashSet<String>,
}

/// The bases C++ classes write, read in the scope that wrote them.
#[derive(Clone, Debug, Default)]
pub struct CppBases {
    /// Every scope name the tree declares: namespaces, their aliases,
    /// classes, type aliases.
    scopes: HashSet<String>,
    /// Class path → the bare names of its bases that a scope around it, or
    /// a `using` of the tree, places in the tree.
    settled: HashMap<String, Vec<String>>,
    /// Class path → its bases.
    placed: HashMap<String, Vec<Base>>,
}

/// A class alias of the run (`typedef Box<int> IntBox;`).
struct AliasOf<'a> {
    target: &'a str,
    /// The scope it is written in.
    scope: String,
    file: FileId,
    /// Its target is, or takes as an argument, a template parameter.
    param: bool,
    dependent: bool,
}

/// How many classes above one are searched for a member's declaration.
const MAX_ABOVE: usize = 64;

/// How many aliases of aliases are followed.
const ALIAS_DEPTH: u8 = 6;

/// The class aliases of the run by path, with their paths by bare name, and
/// so its classes.
struct ClassAliases<'a> {
    of: HashMap<String, Vec<AliasOf<'a>>>,
    by_name: HashMap<&'a str, Vec<String>>,
    classes: &'a HashSet<String>,
    class_names: &'a HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> ClassAliases<'a> {
    fn build(
        facts: &'a [FileFacts],
        classes: &'a HashSet<String>,
        class_names: &'a HashMap<&'a str, Vec<&'a str>>,
    ) -> Self {
        let mut t = Self {
            of: HashMap::new(),
            by_name: HashMap::new(),
            classes,
            class_names,
        };
        for f in facts.iter().filter(|f| f.language == "cpp") {
            // One written in a function's body is that body's.
            for a in f.type_aliases.iter().filter(|a| !a.scope.ends_with("()")) {
                let target = crate::cpp_types::bare_type(&a.replacement);
                let is_param = |w: &str| f.cpp_type_params.iter().any(|p| p == w);
                let mut words =
                    target.split(|c: char| !(c.is_alphanumeric() || c == '_'));
                let scope = named_scopes(&a.scope);
                let path = join(&scope, &a.name);
                let named = t.by_name.entry(a.name.as_str()).or_default();
                if !named.contains(&path) {
                    named.push(path.clone());
                }
                t.of.entry(path).or_default().push(AliasOf {
                    target,
                    scope,
                    file: f.file,
                    param: is_param(target),
                    dependent: words.any(is_param),
                });
            }
        }
        t
    }

    /// The class the alias at `path` stands for in `file`, and whether it
    /// depends on a template parameter. An alias the file writes itself is
    /// the one it means; those of other files have to agree.
    fn class(&self, path: &str, file: FileId, depth: u8) -> Option<(String, bool)> {
        let all = self.of.get(path).filter(|_| depth > 0)?;
        let own = all.iter().any(|a| a.file == file);
        let mut read = all.iter().filter(|a| !own || a.file == file).map(|a| {
            if a.param {
                return None;
            }
            let (class, dependent) = self.place(a.target, &a.scope, a.file, depth - 1)?;
            Some((class, dependent || a.dependent))
        });
        let first = read.next()??;
        read.all(|r| r.as_ref() == Some(&first)).then_some(first)
    }

    /// The one type every alias of the bare name `name` stands for, by its
    /// bare name.
    fn target_of(&self, name: &str) -> Option<&'a str> {
        let mut all = self.by_name.get(name)?.iter().flat_map(|p| &self.of[p]);
        let bare = |a: &AliasOf<'a>| {
            let target = a.target.split('<').next().unwrap_or(a.target).trim();
            (!a.param).then(|| last_segment(target))
        };
        let first = bare(all.next()?)?;
        all.all(|a| bare(a) == Some(first)).then_some(first)
    }

    /// Whether a scope around `from` has an alias `path`.
    fn in_scope(&self, path: &str, from: &str) -> bool {
        prefixes(from).any(|p| self.of.contains_key(&join(p, path)))
    }

    /// The class `written` names from the scope `from`: the innermost one
    /// that has a class or an alias of the name, whichever it is.
    fn place(
        &self,
        written: &str,
        from: &str,
        file: FileId,
        depth: u8,
    ) -> Option<(String, bool)> {
        let rooted = written.starts_with("::");
        let name = named_scopes(written.trim_start_matches("::"));
        for path in prefixes(if rooted { "" } else { from }).map(|p| join(p, &name)) {
            if self.of.contains_key(&path) && !self.classes.contains(&path) {
                return self.class(&path, file, depth);
            }
            if self.classes.contains(&path) {
                return Some((path, false));
            }
        }
        // Through a `using namespace`.
        let paths = self.by_name.get(last_segment(&name))?;
        let below = format!("::{name}");
        let mut ending = paths.iter().filter(|p| p.ends_with(&below));
        let one = ending.next().filter(|_| ending.next().is_none())?;
        let class = self.class_names.get(last_segment(&name));
        if class.is_some_and(|all| all.iter().any(|c| c.ends_with(&below))) {
            return None;
        }
        self.class(one, file, depth)
    }
}

/// A base as a class writes it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Base {
    name: String,
    /// The class of the tree it is; `None` where that is not certain.
    path: Option<String>,
    /// A template parameter is in it (`Box<T>`): a bare name is not looked
    /// up there.
    dependent: bool,
    /// No class or alias of the tree has its name.
    outside: bool,
}

impl CppBases {
    pub fn build(facts: &[FileFacts]) -> Self {
        let mut t = Self::default();
        let mut classes: HashSet<String> = HashSet::new();
        // What `using`s and namespace aliases lead to: `a::t`, `a::t::W`.
        let mut opened: HashSet<&str> = HashSet::new();
        for f in facts.iter().filter(|f| f.language == "cpp") {
            for c in &f.classes {
                classes.insert(named_scopes(&c.class_qn));
            }
            for d in &f.definitions {
                if let Some(owner) = scope_of(&d.qualified_name) {
                    let owner = named_scopes(owner);
                    if d.class_member {
                        classes.insert(owner);
                    } else {
                        t.scopes.extend(owner.split("::").map(str::to_string));
                    }
                }
            }
            for u in &f.cpp_using {
                t.scopes.extend(u.within.split("::").map(str::to_string));
                opened.insert(u.path.as_str());
            }
            for i in f.imports.iter().filter(|i| i.kind == "namespace-alias") {
                t.scopes.insert(i.alias.clone());
                opened.insert(i.path.as_str());
            }
            t.scopes
                .extend(f.type_aliases.iter().map(|a| a.name.clone()));
        }
        let mut by_name: HashMap<&str, Vec<&str>> = HashMap::new();
        for c in &classes {
            t.scopes.extend(c.split("::").map(str::to_string));
            by_name
                .entry(c.rsplit("::").next().unwrap_or(c))
                .or_default()
                .push(c);
        }
        // Whether `class`, written `rest` behind something opened, is it.
        let through_using = |class: &str, rest: &str| {
            let whole = opened.contains(class)
                || class
                    .match_indices("::")
                    .any(|(i, _)| opened.contains(&class[i + 2..]));
            let Some(outer) = class.strip_suffix(rest).and_then(|o| o.strip_suffix("::"))
            else {
                return whole;
            };
            whole
                || std::iter::once(outer)
                    .chain(outer.match_indices("::").map(|(i, _)| &outer[i + 2..]))
                    .any(|o| opened.contains(o))
        };
        let aliases = ClassAliases::build(facts, &classes, &by_name);
        let mut settle = |class: &str, written: &[String], file: FileId| {
            let class = named_scopes(class);
            for w in written {
                let w = w.trim();
                let absolute = w.starts_with("::");
                let base = named_scopes(w.trim_start_matches("::"));
                let bare = base.rsplit("::").next().unwrap_or(&base);
                let named = by_name.get(bare);
                let in_scope = classes.contains(&base)
                    || !absolute
                        && std::iter::successors(Some(class.as_str()), |p| {
                            p.rsplit_once("::").map(|(o, _)| o)
                        })
                        .any(|p| classes.contains(&format!("{p}::{base}")));
                // `typedef B TB; struct A : TB {…}`: `A` derives from `B`.
                if !in_scope && aliases.by_name.contains_key(bare) {
                    let from = scope_of(&class).unwrap_or("");
                    if let Some((path, _)) = aliases.place(w, from, file, ALIAS_DEPTH) {
                        let slot = t.settled.entry(class.clone()).or_default();
                        let bare = last_segment(&path);
                        if !slot.iter().any(|b| b == bare) {
                            slot.push(bare.to_string());
                        }
                        continue;
                    }
                }
                let rest = base.split_once("::").map_or(bare, |(_, r)| r);
                if in_scope
                    || named
                        .into_iter()
                        .flatten()
                        .any(|c| through_using(c, &base) || through_using(c, rest))
                {
                    let slot = t.settled.entry(class.clone()).or_default();
                    if !slot.iter().any(|b| b == bare) {
                        slot.push(bare.to_string());
                    }
                }
            }
        };
        for f in facts.iter().filter(|f| f.language == "cpp") {
            for c in &f.classes {
                settle(&c.class_qn, &c.base_types, f.file);
            }
            for d in f.definitions.iter().filter(|d| !d.base_types.is_empty()) {
                if let Some(owner) = scope_of(&d.qualified_name) {
                    settle(owner, &d.base_types, f.file);
                }
            }
        }
        // The classes of Objective-C++ files are in no table here.
        let objc: HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "objc")
            .flat_map(|f| {
                let owners = f.definitions.iter().filter_map(|d| {
                    d.cpp_member
                        .then(|| scope_of(&d.qualified_name).map(last_segment))
                        .flatten()
                });
                f.classes
                    .iter()
                    .map(|c| last_segment(&c.class_qn))
                    .chain(owners)
            })
            .collect();
        for (file, s) in facts
            .iter()
            .filter(|f| f.language == "cpp")
            .flat_map(|f| f.member_scopes.iter().map(|s| (f.file, s)))
        {
            let class = named_scopes(&s.owner);
            let from = scope_of(&class).unwrap_or("");
            let bases = s.bases.iter().map(|b| {
                let inner = b.strip_prefix(DEPENDENT);
                let written = inner.unwrap_or(b).trim();
                let rooted = written.starts_with("::");
                let base = named_scopes(written.trim_start_matches("::"));
                let name = last_segment(&base).to_string();
                let near = prefixes(if rooted { "" } else { from })
                    .map(|p| join(p, &base))
                    .find(|p| classes.contains(p));
                // Through a `using namespace`.
                let below = || {
                    let mut ending = by_name
                        .get(name.as_str())?
                        .iter()
                        .filter(|c| c.ends_with(&format!("::{base}")));
                    let one = ending.next()?;
                    ending.next().is_none().then(|| one.to_string())
                };
                let through = aliases
                    .by_name
                    .contains_key(name.as_str())
                    .then(|| aliases.place(written, from, file, ALIAS_DEPTH))
                    .flatten();
                match through {
                    Some((path, dependent)) => Base {
                        name: last_segment(&path).to_string(),
                        path: Some(path),
                        dependent: dependent || inner.is_some(),
                        outside: false,
                    },
                    None => {
                        // An alias read two ways hides an outer class.
                        let path = near
                            .or_else(below)
                            .filter(|_| !aliases.in_scope(&base, from));
                        // A name in capitals may be a macro for a class.
                        let unknown = |name: &str| {
                            t.scopes.contains(name)
                                || objc.contains(name)
                                || !name.chars().any(|c| c.is_ascii_lowercase())
                        };
                        let aliased = aliases.target_of(&name);
                        // `struct S : T`, `: typename Traits::Base`.
                        let param = written.starts_with("typename::")
                            || inner.is_some() && !written.contains('<');
                        let outside = path.is_none()
                            && !param
                            && (!unknown(aliased.unwrap_or(&name))
                                || t.leaves_tree(written));
                        Base {
                            path,
                            dependent: inner.is_some(),
                            outside,
                            name,
                        }
                    }
                }
            });
            let bases: Vec<Base> = bases.collect();
            let slot = t.placed.entry(class).or_default();
            for b in bases {
                if !slot.contains(&b) {
                    slot.push(b);
                }
            }
        }
        // Keyed by bare name, as the chains it is asked about are.
        let mut bare: HashMap<String, Vec<String>> = HashMap::new();
        for (class, bases) in t.settled.drain() {
            let slot = bare.entry(cpp_class_name(&class).to_string()).or_default();
            for b in bases {
                if !slot.contains(&b) {
                    slot.push(b);
                }
            }
        }
        t.settled = bare;
        t
    }

    /// Whether the base `written` is qualified by a namespace the tree
    /// does not declare (`std::list<T>`, `ext::Widget`). A name in
    /// capitals may be a macro for one it does.
    pub(crate) fn leaves_tree(&self, written: &str) -> bool {
        let path = named_scopes(written.trim().trim_start_matches("::"));
        path.split_once("::").is_some_and(|(head, _)| {
            !self.scopes.contains(head) && head.chars().any(|c| c.is_ascii_lowercase())
        })
    }

    /// The nearest base of `class` (a path) that is outside the tree, when
    /// every class of the tree above `class` is known and none of them
    /// `declares` the member asked about.
    pub(crate) fn outside_above(
        &self,
        class: &str,
        declares: impl Fn(&str) -> bool,
    ) -> Option<&str> {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open = std::collections::VecDeque::from([class]);
        let mut outside = None;
        while let Some(c) = open.pop_front() {
            if !seen.insert(c) {
                continue;
            }
            if seen.len() > MAX_ABOVE {
                return None;
            }
            for b in self.placed.get(c).into_iter().flatten() {
                match &b.path {
                    Some(path) if declares(path) => return None,
                    Some(path) => open.push_back(path),
                    None if b.outside => {
                        outside.get_or_insert(b.name.as_str());
                    }
                    None => return None,
                }
            }
        }
        outside
    }

    /// Whether `class` has every base of its chain in the tree, and the class
    /// `owner` is none of them (paths).
    fn misses(&self, class: &str, owner: &str) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open = vec![class];
        while let Some(c) = open.pop() {
            if c == owner {
                return false;
            }
            if !seen.insert(c) {
                continue;
            }
            let Some(bases) = self.placed.get(c) else {
                return false;
            };
            for b in bases {
                let Some(path) = &b.path else {
                    return false;
                };
                open.push(path);
            }
        }
        true
    }

    /// Whether `class` reaches `ancestor` through settled bases (bare
    /// names, depth 8).
    pub(crate) fn settles(&self, class: &str, ancestor: &str) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut frontier = vec![class];
        for _ in 0..8 {
            let mut next = Vec::new();
            for c in frontier {
                if !seen.insert(c) {
                    continue;
                }
                for b in self.settled.get(c).into_iter().flatten() {
                    if b == ancestor {
                        return true;
                    }
                    next.push(b.as_str());
                }
            }
            frontier = next;
        }
        false
    }
}

impl CppTables {
    /// `id_of` names the callable of a file's `i`th definition.
    pub fn build(
        facts: &[FileFacts],
        read: &CppBases,
        id_of: impl Fn(&FileFacts, usize) -> Option<CallableId>,
    ) -> Self {
        let mut t = Self {
            read: read.clone(),
            ..Self::default()
        };
        for f in facts.iter().filter(|f| f.language == "cpp") {
            for a in &f.type_aliases {
                let to = a.replacement.split('<').next().unwrap_or(&a.replacement);
                let to = to.rsplit("::").next().unwrap_or(to).trim();
                if to.is_empty() || to == a.name {
                    // `typedef typename P::checking checking;`
                    t.scopes.insert(a.name.clone());
                    continue;
                }
                let slot = t.aliases.entry(a.name.clone()).or_default();
                if !slot.iter().any(|x| x == to) {
                    slot.push(to.to_string());
                }
            }
            t.scopes
                .extend(f.macro_aliases.iter().map(|m| m.name.clone()));
            t.scopes
                .extend(f.field_types.iter().map(|x| x.owner.clone()));
            for c in &f.classes {
                t.classes.insert(named_scopes(&c.class_qn));
                t.add_bases(cpp_class_name(&c.class_qn), &c.base_types, read);
            }
            for (i, d) in f.definitions.iter().enumerate() {
                let Some(owner) = scope_of(&d.qualified_name) else {
                    continue;
                };
                t.scopes.insert(cpp_class_name(owner).to_string());
                if d.class_member {
                    t.members.extend(id_of(f, i));
                    t.classes.insert(named_scopes(owner));
                }
                if !d.base_types.is_empty() {
                    t.add_bases(cpp_class_name(owner), &d.base_types, read);
                }
            }
        }
        let several = t.aliases.values().filter(|to| to.len() > 1);
        t.forked = several.flatten().cloned().collect();
        for c in &t.classes {
            let bare = c.rsplit("::").next().unwrap_or(c);
            t.by_name
                .entry(bare.to_string())
                .or_default()
                .push(c.clone());
        }
        t
    }

    fn add_bases(&mut self, class: &str, bases: &[String], read: &CppBases) {
        let slot = self.bases.entry(class.to_string()).or_default();
        for b in bases {
            crate::cross_file::push_cpp_base(slot, b, read);
        }
        // An outside base (`^Widget`) is one too: a call on it may enter
        // the class that derives from it.
        self.base_names.extend(slot.iter().map(|b| {
            b.trim_start_matches(crate::class_scope::OUTSIDE_BASE)
                .to_string()
        }));
    }

    /// Whether the run says anything of a type of this bare name, or it is
    /// spelled like a macro a declaration was misread around
    /// (`LIB_NAMESPACE_BEGIN namespace n {`).
    pub(crate) fn names_type(&self, name: &str) -> bool {
        (name.contains('_') && !name.contains(char::is_lowercase))
            || self.by_name.contains_key(name)
            || self.aliases.contains_key(name)
            || self.scopes.contains(name)
    }

    /// Whether some class of the run derives from this bare name.
    pub(crate) fn is_base(&self, name: &str) -> bool {
        self.base_names.contains(name)
    }

    pub(crate) fn aliases(&self) -> &HashMap<String, Vec<String>> {
        &self.aliases
    }
}

/// Name lookup over a graph.
#[derive(Clone, Copy, Debug)]
pub struct CppScope<'a> {
    pub graph: &'a Graph,
    pub tables: &'a CppTables,
}

/// The arguments of the macro a function is made by, when it is one
/// (`TEST(Suite, Case) { … }`): nothing stands before its name.
fn macro_arguments(n: &CallableNode) -> Option<&str> {
    let (name, rest) = n.signature_hint.trim().split_once('(')?;
    let made = n.kind == CallableKind::Function
        && !name.is_empty()
        // `list_for_each(x, all) { … }` is a loop, whatever it is read as.
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        && n.simple_name
            .strip_prefix(name)
            .is_some_and(|r| r.is_empty() || r.starts_with("_at_"));
    made.then(|| rest.rsplit_once(')').map_or(rest, |(args, _)| args))
}

/// Whether `s` is a name or a path of names.
fn is_path(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ':'))
}

/// The call lookup starts from.
pub(crate) struct NameCall<'a> {
    pub caller: CallableId,
    pub site: u32,
    /// How many arguments it passes, when known.
    pub arity: Option<u32>,
    /// The `using`s of the calling file, and those outside a block of the
    /// files it includes.
    pub using: &'a [&'a CppUsing],
}

/// What lookup finds among a set of candidates.
#[derive(Debug)]
pub(crate) struct Found {
    pub cids: Vec<CallableId>,
    /// Argument-dependent lookup may find another, or found this one: no
    /// certainty.
    pub doubt: bool,
    /// The candidates are members of a class around the caller.
    pub in_class: bool,
}

impl CppScope<'_> {
    fn node(&self, c: CallableId) -> Option<&CallableNode> {
        self.graph.callables.get(&c)
    }

    /// The class the bare name `name` is the run's only alias of
    /// (`using ClearAll = Clear<All>;`), or `name`.
    fn aliased_class<'n>(&'n self, name: &'n str) -> &'n str {
        match self.tables.aliases.get(name).map(Vec::as_slice) {
            Some([to]) if !self.tables.by_name.contains_key(name) => to,
            _ => name,
        }
    }

    /// Whether `c` is a function a macro defines (`TEST(Suite, Case) {…}`).
    pub(crate) fn is_made_by_macro(&self, c: CallableId) -> bool {
        self.node(c).and_then(macro_arguments).is_some()
    }

    /// The path of the class `c` is a member of, declared in it or
    /// defined outside it (`void K::f() {…}`). A friend defined in a class
    /// is a function of the namespace around it.
    fn member_of(&self, c: CallableId) -> Option<&str> {
        let n = self.node(c)?;
        if n.attributes.iter().any(|a| a == cgg_core::FRIEND_ATTR) {
            return None;
        }
        scope_of(&n.qualified_name)?;
        let owner = self.scope_path(n);
        (self.tables.members.contains(&c)
            || self.tables.classes.contains(named_scopes(owner).as_str())
            || (defined_out_of_line(n) && self.is_class_name(cpp_class_name(owner))))
        .then_some(owner)
    }

    /// The candidates `this->f()` in `caller` finds in its class, the
    /// bases, or the class around it.
    pub(crate) fn of_this(
        &self,
        caller: CallableId,
        cids: &[CallableId],
    ) -> Option<Vec<CallableId>> {
        let path = self.scope_path(self.node(caller)?);
        self.class_hits(path, cids).or_else(|| {
            // Its class is not in the tree: what is defined beside it is.
            let home = named_scopes(path);
            let beside = |c: &CallableId| self.home(*c) == home;
            let own: Vec<_> = cids.iter().copied().filter(beside).collect();
            (!home.is_empty() && !own.is_empty()).then_some(own)
        })
    }

    /// Whether a name `c` answers to is none [`Self::lookup`] reads: a
    /// macro's, a constructor's, or one the grammar misread.
    pub(crate) fn is_no_plain_name(&self, c: CallableId) -> bool {
        self.node(c).is_none_or(|n| {
            n.attributes.iter().any(|a| a == "macro")
                || n.kind == CallableKind::Constructor
                || misread_name(&n.qualified_name)
                || scope_of(&n.qualified_name)
                    .is_some_and(|o| cpp_class_name(o) == n.simple_name)
        })
    }

    /// The bare name of the class `c` is a member of.
    pub(crate) fn class_of_member(&self, c: CallableId) -> Option<&str> {
        self.member_of(c).map(cpp_class_name)
    }

    /// The classes, by bare name, whose members [`Self::lookup`] and
    /// [`Self::of_this`] can find from `caller`: those around it and their
    /// bases. `None` in a function a macro defines, whose class it writes.
    pub(crate) fn classes_seen(&self, caller: CallableId) -> Option<Vec<String>> {
        let from = self.node(caller)?;
        if macro_arguments(from).is_some() {
            return None;
        }
        let mut out = Vec::new();
        for path in std::iter::successors(Some(self.scope_path(from)), |p| scope_of(p)) {
            let class = cpp_class_name(path);
            out.push(class.to_string());
            self.walk_bases(class, |t| {
                out.push(t.to_string());
                Vec::new()
            });
        }
        Some(out)
    }

    pub(crate) fn members(&self, cids: &[CallableId]) -> Vec<CallableId> {
        let member = |c: &CallableId| self.member_of(*c).is_some();
        cids.iter().copied().filter(member).collect()
    }

    /// Whether none of `cids` is a member, by what the tree declares or as
    /// it is written (`void K::f() {…}`).
    pub(crate) fn are_free(&self, cids: &[CallableId]) -> bool {
        cids.iter().all(|c| {
            self.member_of(*c).is_none()
                && self.node(*c).is_some_and(|n| !defined_out_of_line(n))
        })
    }

    /// Whether `owner`, the class path a member is written under, is the
    /// class `path`. A definition under a `using namespace` leaves scopes
    /// off, unless what it writes is a class of its own.
    pub(crate) fn is_class(&self, owner: &str, path: &str) -> bool {
        let (o, p) = (named_scopes(owner), named_scopes(path));
        o == p
            || (same_class(&o, &p)
                && !(self.tables.classes.contains(&o)
                    && self.tables.classes.contains(&p)))
    }

    /// Whether some class of the run has the bare name `name`: a definition
    /// under a `using namespace` leaves the namespace off its class.
    fn is_class_name(&self, name: &str) -> bool {
        self.tables.by_name.contains_key(name)
    }

    /// Whether each of `hits`, members the class scopes of `path` declare or
    /// inherit, is reached through bases whose scope names the class.
    fn inherits_settled(&self, path: &str, hits: &[CallableId]) -> bool {
        let around: Vec<&str> = std::iter::successors(Some(path), |p| scope_of(p))
            .map(cpp_class_name)
            .collect();
        hits.iter().all(|h| {
            self.member_of(*h).map(cpp_class_name).is_none_or(|m| {
                around
                    .iter()
                    .any(|c| *c == m || self.tables.read.settles(c, m))
            })
        })
    }

    /// Whether what [`Self::of_this`] found for `caller` is certain.
    pub(crate) fn this_settled(&self, caller: CallableId, hits: &[CallableId]) -> bool {
        self.node(caller)
            .is_none_or(|n| self.inherits_settled(self.scope_path(n), hits))
    }

    /// Whether `owner` only shares its bare name with a base of `class`
    /// (`struct A : y::B`, and `owner` is `x::B`).
    fn is_namesake(&self, owner: &str, class: &str) -> bool {
        let several = self
            .tables
            .by_name
            .get(cpp_class_name(owner))
            .is_some_and(|named| named.len() > 1);
        // `struct A : T::Base`, where `T` has an alias `Base` of another.
        // `struct A : n::TB`, an alias other scopes have for other classes.
        let alias = || {
            let bare = cpp_class_name(owner);
            self.tables.aliases.contains_key(bare) || self.tables.forked.contains(bare)
        };
        (several || alias()) && {
            let owner = named_scopes(owner);
            self.tables.classes.contains(&owner) && self.tables.read.misses(class, &owner)
        }
    }

    /// Whether a bare name written in the class scopes of `path` finds
    /// `hits` only through a base that depends on a template parameter,
    /// where C++ does not look.
    fn only_dependent(&self, path: &str, hits: &[CallableId]) -> bool {
        let owners: Vec<&str> = hits.iter().filter_map(|c| self.member_of(*c)).collect();
        let is_owner = |t: &str| owners.iter().any(|o| cpp_class_name(o) == t);
        for scope in std::iter::successors(Some(path), |p| scope_of(p)) {
            if owners.iter().any(|o| self.is_class(o, scope)) {
                return false;
            }
            let bases = self.tables.read.placed.get(&named_scopes(scope));
            let mut dependent = false;
            for b in bases.into_iter().flatten() {
                let mut reached = is_owner(&b.name);
                if !reached {
                    self.walk_bases(&b.name, |t| {
                        reached |= is_owner(t);
                        Vec::new()
                    });
                }
                if reached && !b.dependent {
                    return false;
                }
                dependent |= reached;
            }
            if dependent {
                return true;
            }
        }
        false
    }

    /// The candidates the class scopes of `path` declare or inherit: those
    /// of the innermost one that has any.
    fn class_hits(&self, path: &str, cids: &[CallableId]) -> Option<Vec<CallableId>> {
        let owners: Vec<(CallableId, &str)> = cids
            .iter()
            .filter_map(|c| Some((*c, self.member_of(*c)?)))
            .collect();
        if owners.is_empty() {
            return None;
        }
        let mut scope = Some(path);
        while let Some(path) = scope {
            let own: Vec<CallableId> = owners
                .iter()
                .filter(|(_, o)| self.is_class(o, path))
                .map(|(c, _)| *c)
                .collect();
            if !own.is_empty() {
                return Some(own);
            }
            let class = named_scopes(path);
            let inherited = self.walk_bases(cpp_class_name(path), |t| {
                owners
                    .iter()
                    .filter(|(_, o)| cpp_class_name(o) == t)
                    .filter(|(_, o)| !self.is_namesake(o, &class))
                    .map(|(c, _)| *c)
                    .collect()
            });
            if !inherited.is_empty() {
                return Some(inherited);
            }
            scope = scope_of(path);
        }
        None
    }

    /// Of the declarations of one class name, those lookup from
    /// `caller_qn` reaches first: nested in a class around the caller or
    /// a base of one, or in the innermost enclosing namespace. All of
    /// them when no scope holds one (a `using namespace` brought it).
    pub(crate) fn nearest<'d>(
        &self,
        caller_qn: &str,
        decls: Vec<&'d (String, FileId)>,
    ) -> Vec<&'d (String, FileId)> {
        let mut scope = named_scopes(scope_of(caller_qn).unwrap_or(""));
        loop {
            let here: Vec<_> = decls
                .iter()
                .copied()
                .filter(|(p, _)| scope_of(p).unwrap_or("") == scope)
                .collect();
            if !here.is_empty() {
                return here;
            }
            let class = cpp_class_name(&scope).to_string();
            let mut inherited: Vec<&(String, FileId)> = Vec::new();
            if self.is_class_name(&class) {
                self.walk_bases(&class, |t| {
                    let found = decls.iter().copied().filter(|(p, _)| {
                        scope_of(p).is_some_and(|o| cpp_class_name(o) == t)
                    });
                    inherited.extend(found);
                    Vec::new()
                });
            }
            if !inherited.is_empty() {
                return inherited;
            }
            match scope_of(&scope) {
                Some(outer) => scope = outer.to_string(),
                None if scope.is_empty() => return decls,
                None => scope.clear(),
            }
        }
    }

    /// The overrides among `cids`, in classes derived from the hits', of
    /// a virtual overload the hits do not hold: a pure virtual one is a
    /// declaration with no node, and its overrides stand for it.
    pub(crate) fn unseen_overrides(
        &self,
        cids: &[CallableId],
        hits: &[CallableId],
    ) -> Vec<CallableId> {
        let params = |c: &CallableId| {
            self.node(*c)
                .and_then(|n| crate::type_hints::declared_param_types(&n.signature_hint))
        };
        let held: Vec<_> = hits.iter().filter_map(params).collect();
        let owners: Vec<&str> = hits
            .iter()
            .filter_map(|c| self.member_of(*c))
            .map(cpp_class_name)
            .collect();
        cids.iter()
            .copied()
            .filter(|c| !hits.contains(c))
            .filter(|c| {
                self.node(*c)
                    .is_some_and(|n| n.attributes.iter().any(|a| a == "override"))
                    && params(c).is_some_and(|p| !held.contains(&p))
                    && self.member_of(*c).is_some_and(|o| {
                        let mut derived = false;
                        self.walk_bases(cpp_class_name(o), |t| {
                            derived |= owners.contains(&t);
                            Vec::new()
                        });
                        derived
                    })
            })
            .collect()
    }

    /// What `hits` finds in the bases of `class`, up each branch to the
    /// first base it finds something in (depth 8).
    fn walk_bases(
        &self,
        class: &str,
        mut hits: impl FnMut(&str) -> Vec<CallableId>,
    ) -> Vec<CallableId> {
        let mut out: Vec<CallableId> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::from([class]);
        let mut frontier: Vec<&str> = self.bases_of(class);
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in std::mem::take(&mut frontier) {
                if !seen.insert(t) {
                    continue;
                }
                let found = hits(t);
                if found.is_empty() {
                    next.extend(self.bases_of(t));
                    next.extend(
                        self.tables
                            .aliases
                            .get(t)
                            .into_iter()
                            .flatten()
                            .map(String::as_str),
                    );
                    continue;
                }
                for c in found {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        out
    }

    /// Whether a scope of `path` has the bare name `class`.
    fn is_around(&self, class: &str, path: &str) -> bool {
        std::iter::successors(Some(path), |p| scope_of(p))
            .any(|p| cpp_class_name(p) == class)
    }

    /// Whether the tree declares every class of `path` with all of its
    /// bases, to the top.
    fn knows_every_class_around(&self, path: &str) -> bool {
        let mut scope = Some(path);
        let mut first = true;
        while let Some(path) = scope {
            let class = cpp_class_name(path);
            let known = self.is_class_name(class);
            if (first && !known) || (known && !self.knows_every_base(class, 0)) {
                return false;
            }
            first = false;
            scope = scope_of(path);
        }
        !first
    }

    fn knows_every_base(&self, class: &str, depth: u8) -> bool {
        depth < 8
            && self
                .bases_of(class)
                .iter()
                .map(|b| self.aliased_class(b))
                .all(|b| self.is_class_name(b) && self.knows_every_base(b, depth + 1))
    }

    /// Whether `c` is a member of a class deriving from the bare name
    /// `base`, a class the run need not declare.
    pub(crate) fn member_derives(&self, c: CallableId, base: &str) -> bool {
        let Some(owner) = self.member_of(c) else {
            return false;
        };
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open = vec![cpp_class_name(owner)];
        while let Some(class) = open.pop() {
            if class == base {
                return true;
            }
            if seen.insert(class) {
                open.extend(self.bases_of(class));
            }
        }
        false
    }

    fn bases_of(&self, class: &str) -> Vec<&str> {
        self.tables
            .bases
            .get(class)
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect()
    }

    /// The path of the scope a callable is written in. A member defined under
    /// a `using namespace` takes the path of the one class it can be of.
    fn scope_path<'s>(&'s self, from: &'s CallableNode) -> &'s str {
        let Some(path) = scope_of(&from.qualified_name) else {
            return "";
        };
        let named = named_scopes(path);
        if !defined_out_of_line(from) || self.tables.classes.contains(&named) {
            return path;
        }
        let mut full = self
            .tables
            .by_name
            .get(cpp_class_name(path))
            .into_iter()
            .flatten()
            .filter(|c| c.strip_suffix(&*named).is_some_and(|h| h.ends_with("::")));
        match (full.next(), full.next()) {
            (Some(one), None) => one,
            _ => path,
        }
    }

    /// The namespace, or for a member the class, `c` is declared in.
    fn home(&self, c: CallableId) -> String {
        let Some(n) = self.node(c) else {
            return String::new();
        };
        let mut scope = self.scope_path(n);
        if n.attributes.iter().any(|a| a == cgg_core::FRIEND_ATTR) {
            scope = scope_of(scope).unwrap_or("");
        }
        named_scopes(scope)
    }

    /// The candidates of a call of a bare name that C++ name lookup
    /// reaches from its caller, or `None` to keep the set as it is: a
    /// macro of the name expands before any lookup, a construction names
    /// its class, and a function a macro defines (`TEST_F(F, Case) { … }`)
    /// belongs to a class the source does not write.
    ///
    /// The scopes are searched from the inside: the block's `using`s, the
    /// classes around the caller each with its bases, then the
    /// namespaces, where a directive's names read as those of the
    /// innermost namespace around both it and what it opens.
    pub(crate) fn lookup(
        &self,
        call: &NameCall<'_>,
        cids: &[CallableId],
    ) -> Option<Found> {
        let from = self.node(call.caller)?;
        if cids.is_empty() || cids.iter().any(|c| self.is_no_plain_name(*c)) {
            return None;
        }
        let name = self.node(cids[0])?.simple_name.as_str();
        let path = self.scope_path(from);
        let within = named_scopes(path);
        let found = |cids: Vec<CallableId>, doubt: bool, in_class: bool| {
            Some(Found {
                cids,
                doubt,
                in_class,
            })
        };

        // `using A::f;` in the block, the innermost first.
        let mut blocks: Vec<&CppUsing> = call
            .using
            .iter()
            .copied()
            .filter(|u| {
                !u.directive
                    && u.block
                        .is_some_and(|(a, b)| a <= call.site && call.site < b)
            })
            .collect();
        blocks.sort_by_key(|u| u.block.map(|(a, b)| b - a));
        // One that names a function the tree lacks (`using std::swap;`)
        // hides the members all the same.
        let mut hides_members = false;
        for u in blocks {
            let named = self.declared_by(u, &within, cids);
            if !named.is_empty() {
                // `std::swap` has more overloads than the tree adds to it.
                let more = u.path.trim_start_matches("::").starts_with("std::");
                return found(named, more, false);
            }
            hides_members |= last_segment(&u.path) == name;
        }

        if hides_members {
            let free = |c: &CallableId| self.member_of(*c).is_none();
            return found(cids.iter().copied().filter(free).collect(), true, false);
        }
        // A function around the caller that takes the arguments.
        let free_around = || {
            cids.iter().any(|c| {
                self.member_of(*c).is_none()
                    && self.takes(*c, call.arity)
                    && encloses(&self.home(*c), &within)
            })
        };
        // `using Box<T>::f;` in the class brings it all the same.
        let brought = || {
            call.using.iter().any(|u| {
                !u.directive
                    && u.block.is_none()
                    && last_segment(&u.path) == name
                    && encloses(&named_scopes(&u.within), &within)
                    && self.tables.classes.contains(&named_scopes(&u.within))
            })
        };
        if let Some(mut hits) = self
            .class_hits(path, cids)
            .filter(|h| !(self.only_dependent(path, h) && free_around() && !brought()))
        {
            // `using Base::f;` beside the class's own `f`: one set.
            let homes: Vec<String> = hits.iter().map(|h| self.home(*h)).collect();
            for u in call
                .using
                .iter()
                .filter(|u| !u.directive && u.block.is_none())
            {
                let class = named_scopes(&u.within);
                if homes.contains(&class) {
                    let named = self.declared_by(u, &class, cids);
                    hits.extend(named);
                }
            }
            let mut seen = BTreeSet::new();
            hits.retain(|c| seen.insert(*c));
            self.keep_fitting(&mut hits, call.arity);
            let doubt = !self.inherits_settled(path, &hits);
            return found(hits, doubt, true);
        }
        let free: Vec<(CallableId, String)> = cids
            .iter()
            .filter(|c| self.member_of(**c).is_none())
            .map(|c| (*c, self.home(*c)))
            .collect();
        // `TEST_F(Fixture, Case) { … }`: a member of a class the macro
        // writes, derived from the one it is given.
        if let Some(args) = macro_arguments(from) {
            for class in args.split(',').map(str::trim).filter(|a| is_path(a)) {
                let class = join(&within, self.aliased_class(class));
                if let Some(hits) = self.class_hits(&class, cids) {
                    let doubt = !self.inherits_settled(&class, &hits);
                    return found(hits, doubt, true);
                }
            }
            if free.is_empty() {
                return found(cids.to_vec(), true, false);
            }
        } else if !from.simple_name.contains(|c: char| c.is_ascii_lowercase()) {
            return None;
        }

        let caller_is_member = self.member_of(call.caller).is_some();
        if free.is_empty() {
            // Members of other classes alone: with every class around the
            // caller and every base of theirs in the tree, none of them is
            // in scope. A call from a function that is no member, or below
            // a base the tree lacks, stays the guess it is, and so does one
            // to a class of the caller's bare name: under a `using
            // namespace`, `R::go` is a member of `N::R` or of `::R`.
            let namesake = cids
                .iter()
                .filter_map(|c| self.member_of(*c))
                .any(|o| self.is_around(cpp_class_name(o), path));
            return (!namesake
                && caller_is_member
                && self.knows_every_class_around(path))
            .then(|| Found {
                cids: Vec::new(),
                doubt: false,
                in_class: false,
            });
        }

        // Which directives the call is under, and at which level each
        // candidate they open is found.
        let directives: Vec<(&CppUsing, String)> = call
            .using
            .iter()
            .filter(|u| u.directive)
            .filter_map(|u| match u.block {
                Some((a, b)) => {
                    (a <= call.site && call.site < b).then(|| (*u, within.clone()))
                }
                None => {
                    let w = named_scopes(&u.within);
                    encloses(&w, &within).then_some((*u, w))
                }
            })
            .collect();
        // `using namespace a; using namespace b;` with `b` in `a`.
        let through = |u: &CppUsing, home: &str| {
            home.strip_suffix(named_scopes(&u.path).as_str())
                .and_then(|h| h.strip_suffix("::"))
                .is_some_and(|outer| {
                    directives.iter().any(|(o, w)| {
                        !std::ptr::eq(*o, u)
                            && prefixes(w).any(|p| join(p, &o.path) == outer)
                    })
                })
        };
        let opened_at = |home: &str| -> Vec<usize> {
            directives
                .iter()
                .filter(|(u, w)| {
                    prefixes(w)
                        .any(|p| Self::opens(call.using, &join(p, &u.path), home, 0))
                        || through(u, home)
                })
                .map(|(_, w)| common_scope(w, home).len())
                .collect()
        };
        let levels: Vec<Vec<usize>> = free.iter().map(|(_, h)| opened_at(h)).collect();
        // Defined under a path the tree declares no class for.
        let unknown_class = !caller_is_member && defined_out_of_line(from);
        for (depth, scope) in prefixes(&within).enumerate() {
            let named: Vec<CallableId> = call
                .using
                .iter()
                .filter(|u| {
                    !u.directive && u.block.is_none() && named_scopes(&u.within) == scope
                })
                .flat_map(|u| self.declared_by(u, scope, cids))
                .collect();
            let own = |c: &CallableId, h: &str| h == scope || named.contains(c);
            let mut near: Vec<CallableId> = free
                .iter()
                .zip(&levels)
                .filter(|((c, h), at)| own(c, h) || at.contains(&scope.len()))
                .map(|((c, _), _)| *c)
                .collect();
            if near.is_empty() {
                // The name is declared here, for a function the tree lacks.
                if call.using.iter().any(|u| {
                    !u.directive
                        && u.block.is_none()
                        && named_scopes(&u.within) == scope
                        && last_segment(&u.path) == name
                }) {
                    break;
                }
                if depth == 0 && unknown_class {
                    return None;
                }
                continue;
            }
            // None takes the arguments: another's was found by their types.
            if !near.iter().any(|c| self.takes(*c, call.arity)) {
                let fits: Vec<CallableId> = free
                    .iter()
                    .map(|(c, _)| *c)
                    .filter(|c| self.takes(*c, call.arity))
                    .collect();
                if !fits.is_empty() {
                    return found(fits, true, false);
                }
            }
            // Two directives that bring the name are never certain.
            let homes: BTreeSet<&str> = free
                .iter()
                .filter(|(c, h)| near.contains(c) && !own(c, h))
                .map(|(_, h)| h.as_str())
                .collect();
            let two_opened = homes.len() > 1;
            self.keep_fitting(&mut near, call.arity);
            // What the scope declares comes before what a directive opens
            // there; an overload the directive brings may still be it.
            let (declared, opened): (Vec<CallableId>, Vec<CallableId>) = near
                .into_iter()
                .partition(|c| free.iter().any(|(f, h)| f == c && own(c, h)));
            let both = !declared.is_empty() && !opened.is_empty();
            let near = if declared.is_empty() {
                opened
            } else {
                declared
            };
            let doubt = both
                || two_opened
                || free.iter().any(|(c, h)| {
                    !near.contains(c) && self.found_by_argument(*c, h, call.arity)
                });
            return found(near, doubt, false);
        }
        // In namespaces nothing here opens: an argument's type may, or a
        // `using` cgg does not see. Without arguments, two of them are none.
        let apart = free.iter().any(|(_, h)| *h != free[0].1);
        let cids = if apart && call.arity == Some(0) {
            Vec::new()
        } else {
            free.into_iter().map(|(c, _)| c).collect()
        };
        found(cids, true, false)
    }

    /// The candidates `A::f()` names where `A` is looked up from the scopes
    /// around the caller (`detail::f()` in `lib::io` is `lib::detail`'s):
    /// those of the innermost scope holding an `A` that has one, or `None`.
    pub(crate) fn relative(
        &self,
        caller: CallableId,
        qualifier: &str,
        using: &[&CppUsing],
        cids: &[CallableId],
        arity: Option<u32>,
    ) -> Option<Vec<CallableId>> {
        let within = named_scopes(self.scope_path(self.node(caller)?));
        let qualifier = named_scopes(qualifier);
        let homes: Vec<(CallableId, String)> = cids
            .iter()
            .filter_map(|c| {
                let n = self.node(*c)?;
                let named = n.kind != CallableKind::Constructor
                    && !n.attributes.iter().any(|a| a == "macro")
                    && !misread_name(&n.qualified_name);
                named.then(|| (*c, self.home(*c)))
            })
            .collect();
        prefixes(&within).find_map(|p| {
            let named = join(p, &qualifier);
            let mut hits: Vec<CallableId> = homes
                .iter()
                .filter(|(_, h)| *h == named || Self::opens(using, &named, h, 0))
                .map(|(c, _)| *c)
                .collect();
            if hits.iter().any(|c| self.takes(*c, arity)) {
                hits.retain(|c| self.takes(*c, arity));
            }
            (!hits.is_empty()).then_some(hits)
        })
    }

    /// The candidates of a call written from the global scope: `::f()`
    /// (`qualifier` empty) is the global `f`, or one a file-level `using`
    /// brings there; `::A::f()` is `A`'s, never `x::A`'s.
    pub(crate) fn rooted(
        &self,
        qualifier: &str,
        using: &[&CppUsing],
        cids: &[CallableId],
    ) -> Vec<CallableId> {
        let want = named_scopes(qualifier);
        let place = |c: CallableId| -> Option<String> {
            let n = self.node(c)?;
            let macro_fn = n.attributes.iter().any(|a| a == "macro");
            if macro_fn || misread_name(&n.qualified_name) {
                return None;
            }
            let home = self.home(c);
            Some(if n.kind == CallableKind::Constructor {
                scope_of(&home).unwrap_or("").to_string()
            } else {
                home
            })
        };
        let places: Vec<(CallableId, Option<String>)> =
            cids.iter().map(|c| (*c, place(*c))).collect();
        let pick = |keep: &dyn Fn(CallableId, &str) -> bool| -> Vec<CallableId> {
            places
                .iter()
                .filter(|(c, p)| p.as_ref().is_none_or(|p| keep(*c, p)))
                .map(|(c, _)| *c)
                .collect()
        };
        let exact = pick(&|_, p| p == want);
        if !exact.is_empty() {
            return exact;
        }
        if !want.is_empty() {
            let deeper = format!("::{want}");
            return pick(&|_, p| !p.ends_with(&deeper));
        }
        let top =
            |u: &&&CppUsing| u.block.is_none() && named_scopes(&u.within).is_empty();
        let named: Vec<CallableId> = using
            .iter()
            .filter(top)
            .filter(|u| !u.directive)
            .flat_map(|u| self.declared_by(u, "", cids))
            .collect();
        if !named.is_empty() {
            return named;
        }
        pick(&|c, p| {
            self.member_of(c).is_none()
                && using
                    .iter()
                    .filter(top)
                    .any(|u| u.directive && Self::opens(using, &u.path, p, 0))
        })
    }

    /// Whether `c` is declared in the scope `path`, and in no other's.
    pub(crate) fn is_at(&self, c: CallableId, path: &str) -> bool {
        self.home(c) == named_scopes(path)
    }

    /// The candidates `using A::f;`, written in `within`, names.
    fn declared_by(
        &self,
        u: &CppUsing,
        within: &str,
        cids: &[CallableId],
    ) -> Vec<CallableId> {
        let path = named_scopes(&u.path);
        let Some(of) = scope_of(&path) else {
            return Vec::new();
        };
        let name = &path[of.len() + 2..];
        if !cids
            .iter()
            .any(|c| self.node(*c).is_some_and(|n| n.simple_name == name))
        {
            return Vec::new();
        }
        let at = |here: &dyn Fn(&str) -> bool| -> Vec<CallableId> {
            let of = cids.iter().copied();
            of.filter(|c| here(&self.home(*c))).collect()
        };
        let exact = at(&|home| prefixes(within).any(|p| join(p, of) == home));
        if !exact.is_empty() {
            return exact;
        }
        // A namespace a macro opens is missing from the front.
        at(&|home| {
            !home.is_empty() && of.strip_suffix(home).is_some_and(|f| f.ends_with("::"))
        })
    }

    /// Whether opening the namespace `target` opens `home`: itself, or one
    /// a directive in it opens (an inline namespace).
    fn opens(using: &[&CppUsing], target: &str, home: &str, depth: u8) -> bool {
        let target = named_scopes(target);
        target == home
            || depth < 4
                && using.iter().any(|u| {
                    u.directive
                        && u.block.is_none()
                        && named_scopes(&u.within) == target
                        && prefixes(&target).any(|p| {
                            Self::opens(using, &join(p, &u.path), home, depth + 1)
                        })
                })
    }

    /// Functions of several scopes found together overload each other: of
    /// such a set, those the argument count fits, if any.
    fn keep_fitting(&self, cids: &mut Vec<CallableId>, arity: Option<u32>) {
        let apart = cids.iter().any(|c| self.home(*c) != self.home(cids[0]));
        if apart && cids.iter().any(|c| self.takes(*c, arity)) {
            cids.retain(|c| self.takes(*c, arity));
        }
    }

    /// Whether `c` is a declaration whose definition the tree lacks or
    /// files under another name.
    pub(crate) fn is_bodiless(&self, c: CallableId) -> bool {
        self.node(c)
            .is_some_and(|n| n.signature_hint.trim_end().ends_with(';'))
    }

    /// Whether `c` can be called with `arity` arguments, as far as known.
    pub(crate) fn takes(&self, c: CallableId, arity: Option<u32>) -> bool {
        self.node(c).is_none_or(|n| {
            arity.is_none_or(|a| {
                crate::type_hints::accepts_arity(&n.signature_hint, a) != Some(false)
            })
        })
    }

    /// Whether argument-dependent lookup can find `c`, a function of the
    /// namespace `home`: a parameter's type is a class of that namespace.
    fn found_by_argument(&self, c: CallableId, home: &str, arity: Option<u32>) -> bool {
        arity != Some(0)
            && self.takes(c, arity)
            && self
                .node(c)
                .and_then(|n| crate::type_hints::declared_param_types(&n.signature_hint))
                .into_iter()
                .flatten()
                .any(|t| {
                    t.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|w| {
                            self.is_class_name(w)
                                && self.tables.classes.contains(&join(home, w))
                        })
                })
    }
}

/// `scope::name`, `name` alone at the root.
pub(crate) fn join(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_string()
    } else {
        format!("{scope}::{name}")
    }
}

/// A plain scope path and those around it, out to the global one.
pub(crate) fn prefixes(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(Some(path), |p| {
        (!p.is_empty()).then(|| scope_of(p).unwrap_or(""))
    })
}

pub(crate) fn last_segment(path: &str) -> &str {
    path.rsplit("::").next().unwrap_or(path).trim()
}

fn encloses(outer: &str, inner: &str) -> bool {
    prefixes(inner).any(|p| p == outer)
}

fn common_scope<'a>(a: &'a str, b: &str) -> &'a str {
    prefixes(a).find(|p| encloses(p, b)).unwrap_or("")
}

/// A declaration the grammar mis-split keeps its return type in its name
/// (`std::string to_string`): its scope is not the path in front.
fn misread_name(qn: &str) -> bool {
    let last = scope_of(qn).map_or(qn, |o| &qn[o.len() + 2..]);
    last.contains(char::is_whitespace) && !last.starts_with("operator")
}

/// Whether a definition names the scope it belongs to (`void K::f() {…}`).
fn defined_out_of_line(n: &CallableNode) -> bool {
    cgg_lang::c_units::names_scope(&n.signature_hint, &n.simple_name)
}

/// `path` without its last segment, template arguments skipped:
/// `a::Box<b::T>::m` → `a::Box<b::T>`.
pub(crate) fn scope_of(path: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut cut = None;
    let b = path.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => cut = Some(i),
            _ => {}
        }
    }
    cut.map(|i| &path[..i])
}

/// A scope path without template arguments: `a::Box<b::T>` → `a::Box`.
pub(crate) fn without_template_args(path: &str) -> String {
    segments(path).join("::")
}

/// [`without_template_args`], unnamed namespaces dropped too.
pub(crate) fn named_scopes(path: &str) -> String {
    let mut segs = segments(path);
    segs.retain(|s| *s != "(anonymous)");
    segs.join("::")
}

/// The scopes of a path, outermost first, without template arguments.
fn segments(path: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut rest = Some(path);
    while let Some(p) = rest {
        let outer = scope_of(p);
        let last = outer.map_or(p, |o| &p[o.len() + 2..]);
        let last = last.split('<').next().unwrap_or(last).trim();
        if !last.is_empty() {
            out.push(last);
        }
        rest = outer;
    }
    out.reverse();
    out
}

/// Whether two class paths may name one class: equal, or one written with
/// fewer enclosing scopes (`using namespace a; void K::f() {…}` for
/// `a::K`).
pub(crate) fn same_class(a: &str, b: &str) -> bool {
    let (a, b) = (named_scopes(a), named_scopes(b));
    let ends = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|head| head.is_empty() || head.ends_with("::"))
    };
    !a.is_empty() && !b.is_empty() && (ends(&a, &b) || ends(&b, &a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_skip_template_arguments_and_unnamed_namespaces() {
        assert_eq!(scope_of("a::Box<b::T>::m"), Some("a::Box<b::T>"));
        assert_eq!(scope_of("Box<b::T>"), None);
        assert_eq!(named_scopes("a::(anonymous)::Box<b::T>"), "a::Box");
        assert!(same_class("K", "a::(anonymous)::K"));
        assert!(!same_class("a::K", "b::K"));
        assert!(!same_class("MyK", "K"));
    }
}
