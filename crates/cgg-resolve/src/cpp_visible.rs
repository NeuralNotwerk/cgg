//! What one C-family translation unit can see of another's definitions.
//!
//! A definition written in a source file (`x.cpp`, `k.cu`) that no file of
//! the tree includes is seen outside that file only through its linker
//! symbol. A `static` function, anything in an unnamed namespace and a class
//! written there have none: no other file can name them, however alike the
//! names are. And of several files that each declare a class of one path
//! (`struct dev` per backend, a header copied per sample), a unit sees the
//! one its includes reach.

use std::collections::{HashMap, HashSet};

use cgg_core::{CallableId, DefVariant, FileFacts, FileId};
use cgg_lang::c_units::{is_source_file, says_static};

use crate::cpp_scope::{last_segment, named_scopes, scope_of};
use crate::modules::FileModules;

/// A definition no other file can name.
struct Private {
    /// The class it is a member of, when a base of that has the member too:
    /// an object of it can reach another file as an object of the base.
    derived: Option<String>,
    /// A function that is no member, and whether its file stores it by name
    /// (`{ .close = shut }`), or is no C++ file and may: a call through a
    /// field may run it.
    free: bool,
    stored: bool,
}

/// Where the class of a member is declared.
struct Home {
    /// Its class, an index into [`CppVisibility::declared`].
    class: usize,
    /// The files that declare it, as the member's own file sees them;
    /// none when its includes lead to no declaration.
    files: Vec<FileId>,
    /// Every one of them was reached by an include that names one file.
    certain: bool,
}

/// Built once per run; see the module's text.
#[derive(Default)]
pub(crate) struct CppVisibility {
    private: HashMap<CallableId, Private>,
    /// The files declaring each class path that several files declare, and
    /// whether no other class path of the tree ends in its name.
    declared: Vec<(Vec<FileId>, bool)>,
    homes: HashMap<CallableId, Home>,
    /// Every class path some file declares.
    classes: HashSet<String>,
    /// The source files nothing includes.
    units: HashSet<FileId>,
    /// What the files including a source file bring into scope there.
    around: HashMap<FileId, Around>,
    /// Each file including a source file: itself with the files its
    /// includes reach, and those of them only guessed.
    hosts: HashMap<FileId, (HashSet<FileId>, HashSet<FileId>)>,
}

/// The rest of the translation units a source file is included into
/// (`#include "impl.c"`).
struct Around {
    /// The files that include it, near or far: keys of `hosts`.
    hosts: Vec<FileId>,
    /// One translation unit, known to include it.
    one: bool,
}

/// Files an include closure reaches, and those of them it only guesses.
pub(crate) type Closure = (Vec<FileId>, HashSet<FileId>);

fn is_c_family(f: &FileFacts) -> bool {
    matches!(f.language.as_str(), "c" | "cpp" | "objc")
}

/// What the bases of the tree's C++ classes declare, by bare class name.
struct Bases<'a> {
    of: HashMap<&'a str, Vec<&'a str>>,
    members: HashSet<(&'a str, &'a str)>,
    aliases: HashMap<&'a str, Vec<&'a str>>,
}

impl<'a> Bases<'a> {
    fn of(facts: &'a [FileFacts]) -> Self {
        let mut out = Self {
            of: HashMap::new(),
            members: HashSet::new(),
            aliases: HashMap::new(),
        };
        for f in facts.iter().filter(|f| f.language == "cpp") {
            for c in &f.classes {
                let bases = out
                    .of
                    .entry(crate::cross_file::cpp_class_name(&c.class_qn))
                    .or_default();
                bases.extend(
                    c.base_types
                        .iter()
                        .map(|b| crate::cross_file::cpp_class_name(b)),
                );
            }
            for a in &f.type_aliases {
                let target = crate::cross_file::cpp_class_name(&a.replacement);
                out.aliases.entry(&a.name).or_default().push(target);
            }
            for d in &f.definitions {
                if let Some(s) = scope_of(&d.qualified_name) {
                    let class = crate::cross_file::cpp_class_name(s);
                    out.members.insert((class, d.simple_name.as_str()));
                }
            }
        }
        out
    }

    /// Whether a base of `class`, near or far, declares `method`, or lies
    /// outside the tree and may.
    fn may_declare(&self, class: &str, method: &str) -> bool {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut open: Vec<&str> = self.of.get(class).cloned().unwrap_or_default();
        while let Some(base) = open.pop() {
            if !seen.insert(base) {
                continue;
            }
            let aliased = self.aliases.get(base);
            let Some(next) = self.of.get(base).or(aliased) else {
                return true;
            };
            if self.members.contains(&(base, method)) {
                return true;
            }
            open.extend(next);
        }
        false
    }
}

impl CppVisibility {
    /// `id` gives the callable of a definition; `closures` the include
    /// closure of each file asked for.
    pub(crate) fn build(
        facts: &[FileFacts],
        id: impl Fn(&FileFacts, usize) -> Option<CallableId>,
        closures: impl Fn(&HashSet<FileId>) -> HashMap<FileId, Closure>,
    ) -> Self {
        let mut out = Self::default();
        let family = || facts.iter().filter(|f| is_c_family(f));
        // An include of a source file, by its last segment: that file is
        // part of whatever includes it.
        let included: HashSet<&str> = family()
            .flat_map(|f| &f.imports)
            .filter(|i| matches!(i.kind.as_str(), "include" | "system-include"))
            .filter_map(|i| i.path.trim().rsplit(['/', '\\']).next())
            .collect();
        let is_unit = |f: &FileFacts| {
            is_source_file(&f.path)
                && f.path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| !included.contains(n))
        };
        out.units = family().filter(|f| is_unit(f)).map(|f| f.file).collect();

        // The class paths each file declares, with whether one has a base.
        let mut by_path: HashMap<String, Vec<FileId>> = HashMap::new();
        let mut in_file: HashMap<FileId, HashMap<String, bool>> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "cpp") {
            for c in &f.classes {
                let path = named_scopes(&c.class_qn);
                let files = by_path.entry(path.clone()).or_default();
                if files.last() != Some(&f.file) {
                    files.push(f.file);
                }
                *in_file.entry(f.file).or_default().entry(path).or_default() |=
                    !c.base_types.is_empty();
            }
        }
        let mut paths_of_name: HashMap<&str, u32> = HashMap::new();
        for path in by_path.keys() {
            *paths_of_name.entry(last_segment(path)).or_default() += 1;
        }
        let mut index: HashMap<&str, usize> = HashMap::new();
        let mut contested: HashSet<&str> = HashSet::new();
        for (path, files) in by_path.iter().filter(|(_, files)| files.len() > 1) {
            let name = last_segment(path);
            index.insert(path, out.declared.len());
            contested.insert(name);
            out.declared.push((files.clone(), paths_of_name[name] == 1));
        }

        let bases = Bases::of(facts);

        // Members written outside their class, in a file that does not
        // declare it: `(callable, class, file)`.
        let mut apart: Vec<(CallableId, usize, FileId)> = Vec::new();
        for f in family() {
            let unit = out.units.contains(&f.file);
            let own = in_file.get(&f.file);
            let stored: HashSet<&str> =
                f.cpp_stored_functions.iter().map(String::as_str).collect();
            for (i, d) in f.definitions.iter().enumerate() {
                let cpp = d.cpp_member
                    || f.language == "cpp"
                    || d.qualified_name.contains("(anonymous)");
                if d.is_minted_closure() || d.attributes.iter().any(|a| a == "macro") {
                    continue;
                }
                let scope = scope_of(&d.qualified_name).filter(|_| cpp);
                let class = scope.and_then(|s| {
                    let last = crate::cross_file::cpp_class_name(s);
                    (unit && own.is_some() || contested.contains(last))
                        .then(|| named_scopes(s))
                });
                let declared_here = class.as_ref().and_then(|c| own?.get(c));
                if unit {
                    let unnamed = scope.is_some_and(|s| s.contains("(anonymous)"));
                    let free = !d.class_member && d.variant != DefVariant::Constructor;
                    let internal =
                        free && (d.declared_static || says_static(&d.signature_hint));
                    if declared_here.is_some() || unnamed || internal {
                        let derived = declared_here
                            .filter(|has_base| **has_base)
                            .and(class.as_deref())
                            .map(last_segment)
                            .filter(|c| bases.may_declare(c, &d.simple_name))
                            .map(str::to_string);
                        if let Some(c) = id(f, i) {
                            out.private.insert(
                                c,
                                Private {
                                    derived,
                                    free,
                                    stored: f.language != "cpp"
                                        || stored.contains(d.simple_name.as_str()),
                                },
                            );
                        }
                    }
                }
                let Some(&at) = class.as_deref().and_then(|c| index.get(c)) else {
                    continue;
                };
                let Some(c) = id(f, i) else { continue };
                if declared_here.is_some() {
                    let home = Home {
                        class: at,
                        files: vec![f.file],
                        certain: true,
                    };
                    out.homes.insert(c, home);
                } else {
                    apart.push((c, at, f.file));
                }
            }
        }
        if !apart.is_empty() {
            let seen = closures(&apart.iter().map(|(_, _, f)| *f).collect());
            for (c, class, file) in apart {
                let Some((reached, guessed)) = seen.get(&file) else {
                    continue;
                };
                let files: Vec<FileId> = out.declared[class]
                    .0
                    .iter()
                    .copied()
                    .filter(|f| {
                        reached
                            .binary_search_by_key(&f.as_u32(), |r| r.as_u32())
                            .is_ok()
                    })
                    .collect();
                let certain = files.iter().all(|f| !guessed.contains(f));
                let home = Home {
                    class,
                    files,
                    certain,
                };
                out.homes.insert(c, home);
            }
        }
        out.classes = by_path.into_keys().collect();
        out.read_includers(
            &facts.iter().filter(|f| is_c_family(f)).collect::<Vec<_>>(),
            &included,
            closures,
        );
        out
    }

    /// Fills `around` for each source file another file includes.
    fn read_includers(
        &mut self,
        family: &[&FileFacts],
        included: &HashSet<&str>,
        closures: impl Fn(&HashSet<FileId>) -> HashMap<FileId, Closure>,
    ) {
        fn last(path: &str) -> &str {
            path.trim().rsplit(['/', '\\']).next().unwrap_or(path)
        }
        let mut parts: HashMap<&str, Vec<FileId>> = HashMap::new();
        for f in family {
            let name = f.path.file_name().and_then(|n| n.to_str());
            if let Some(name) = name.filter(|n| included.contains(n))
                && is_source_file(&f.path)
            {
                parts.entry(name).or_default().push(f.file);
            }
        }
        if parts.is_empty() {
            return;
        }
        let writes = |f: &FileFacts| -> Vec<FileId> {
            f.imports
                .iter()
                .filter(|i| matches!(i.kind.as_str(), "include" | "system-include"))
                .filter_map(|i| parts.get(last(&i.path)))
                .flatten()
                .copied()
                .collect()
        };
        let hosts: Vec<(FileId, Vec<FileId>)> = family
            .iter()
            .map(|f| (f.file, writes(f)))
            .filter(|(_, parts)| !parts.is_empty())
            .collect();
        let seen = closures(&hosts.iter().map(|(f, _)| *f).collect());
        // Each part's includers, and whether the include is a guess.
        let mut includers: HashMap<FileId, Vec<(FileId, bool)>> = HashMap::new();
        for (host, parts) in &hosts {
            let Some((reached, guessed)) = seen.get(host) else {
                continue;
            };
            for part in parts.iter().filter(|p| *p != host) {
                if reached
                    .binary_search_by_key(&part.as_u32(), |r| r.as_u32())
                    .is_ok()
                {
                    let by = includers.entry(*part).or_default();
                    by.push((*host, guessed.contains(part)));
                }
            }
        }
        for part in includers.keys() {
            let mut around: Vec<FileId> = Vec::new();
            let mut certain = true;
            let mut units: HashSet<FileId> = HashSet::new();
            let mut known: HashSet<FileId> = HashSet::from([*part]);
            let mut open = vec![*part];
            while let Some(p) = open.pop() {
                let Some(by) = includers.get(&p) else {
                    units.insert(p);
                    continue;
                };
                for (host, guess) in by {
                    certain &= !guess;
                    if known.insert(*host) {
                        open.push(*host);
                        around.push(*host);
                    }
                }
            }
            let one = certain && units.len() == 1 && units.is_subset(&self.units);
            self.around.insert(*part, Around { hosts: around, one });
        }
        for (host, (reached, guessed)) in seen {
            let mut files: HashSet<FileId> = reached.into_iter().collect();
            files.insert(host);
            self.hosts.insert(host, (files, guessed));
        }
    }

    /// This table as the file `caller` reads it.
    pub(crate) fn from<'a>(
        &'a self,
        caller: &'a FileFacts,
        mods: &'a FileModules,
        twins: &'a HashMap<CallableId, Vec<CallableId>>,
    ) -> CppView<'a> {
        CppView {
            twins,
            table: self,
            caller: caller.file,
            mods,
            active: is_c_family(caller),
            // A template of a header is compiled where it is used, with the
            // classes of the file using it.
            instantiated: !caller.cpp_type_params.is_empty()
                && !self.units.contains(&caller.file),
            fields: caller.language == "c",
            around: self.around.get(&caller.file),
        }
    }
}

/// [`CppVisibility`] from one calling file.
#[derive(Clone, Copy)]
pub(crate) struct CppView<'a> {
    table: &'a CppVisibility,
    caller: FileId,
    mods: &'a FileModules,
    /// Each definition with the others of its name and file, when each sits
    /// under a condition of its own.
    twins: &'a HashMap<CallableId, Vec<CallableId>>,
    active: bool,
    instantiated: bool,
    /// A C file: `ops->close(f)` calls whatever the field holds, and that is
    /// a `static` function of the field's name more often than not.
    fields: bool,
    around: Option<&'a Around>,
}

impl CppView<'_> {
    /// The calling file's own definitions among `cids`, all of one name, when
    /// each is under a condition of its own: no include is needed to see
    /// them, and another file's of the name are not meant.
    pub(crate) fn own_alternatives(
        &self,
        graph: &cgg_core::Graph,
        cids: &[CallableId],
    ) -> Option<Vec<CallableId>> {
        let is_own = |c: &CallableId| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| n.file == self.caller)
        };
        let own: Vec<CallableId> = cids.iter().copied().filter(is_own).collect();
        let set = self.twins.get(own.first()?)?;
        (set.len() == own.len() && own.iter().all(|c| set.contains(c))).then_some(own)
    }

    fn sees(&self, f: FileId) -> bool {
        f == self.caller || self.mods.includes.contains_key(&f) || self.around_holds(f)
    }

    /// Whether `f` is part of a unit that includes the calling file.
    fn around_holds(&self, f: FileId) -> bool {
        self.around.is_some_and(|a| {
            a.hosts.iter().any(|h| {
                self.table
                    .hosts
                    .get(h)
                    .is_some_and(|(all, _)| all.contains(&f))
            })
        })
    }

    /// Whether [`Self::sees`] holds for certain.
    fn surely_sees(&self, f: FileId) -> bool {
        if f == self.caller || self.mods.includes.contains_key(&f) {
            return !self.mods.uncertain_includes.contains(&f);
        }
        self.around.is_some_and(|a| {
            a.one
                && a.hosts.iter().any(|h| {
                    self.table.hosts.get(h).is_some_and(|(all, guessed)| {
                        all.contains(&f) && !guessed.contains(&f)
                    })
                })
        })
    }

    /// Of `cids`, the bodies a bare call finds in the files that include
    /// the calling source file, and whether that is certain. `None` where
    /// they hold none. `in_scope` judges a class's member by its path.
    pub(crate) fn around_the_include(
        &self,
        graph: &cgg_core::Graph,
        cids: impl Iterator<Item = CallableId>,
        in_scope: impl Fn(&str) -> bool,
    ) -> Option<(Vec<CallableId>, bool)> {
        self.around?;
        let mut found: Vec<(CallableId, FileId)> = cids
            .filter_map(|c| {
                let n = graph.callables.get(&c)?;
                let body = !n.signature_hint.trim_end().ends_with(';');
                let member = || {
                    scope_of(&n.qualified_name)
                        .is_some_and(|s| self.table.classes.contains(&named_scopes(s)))
                };
                (body
                    && self.around_holds(n.file)
                    && (!member() || in_scope(&n.qualified_name)))
                .then_some((c, n.file))
            })
            .collect();
        found.sort_unstable_by_key(|(_, f)| f.as_u32());
        found.dedup();
        let certain = found.iter().all(|(_, f)| self.surely_sees(*f));
        (!found.is_empty())
            .then(|| (found.into_iter().map(|(c, _)| c).collect(), certain))
    }

    /// Whether a call through `receiver` (a type's name, a variable or
    /// nothing) can reach `c` from here.
    pub(crate) fn admits(&self, c: CallableId, file: FileId, receiver: &str) -> bool {
        let Some(p) = self.table.private.get(&c).filter(|_| self.active) else {
            return true;
        };
        self.sees(file)
            || p.derived
                .as_deref()
                .is_some_and(|class| crate::cross_file::cpp_class_name(receiver) != class)
            || self.instantiated
            || p.free && !receiver.is_empty() && (self.fields || p.stored)
    }

    /// Of `cids`, those [`Self::admits`] lets through.
    pub(crate) fn reachable(
        &self,
        graph: &cgg_core::Graph,
        mut cids: Vec<CallableId>,
        receiver: &str,
    ) -> Vec<CallableId> {
        if self.active && !self.table.private.is_empty() {
            cids.retain(|c| {
                let file = graph.callables.get(c).map(|n| n.file);
                file.is_none_or(|f| self.admits(*c, f, receiver))
            });
        }
        cids
    }

    /// Of `cids`, without the members of a class whose declaration is not
    /// the one this file sees; all of them when that would leave none. The
    /// flag says the class was settled: this file certainly includes its one
    /// declaration, and no other class has the name.
    pub(crate) fn of_seen_classes(
        &self,
        cids: Vec<CallableId>,
    ) -> (Vec<CallableId>, bool) {
        if !self.active || self.table.homes.is_empty() {
            return (cids, false);
        }
        let seen = |c: &CallableId| {
            let home = self.table.homes.get(c)?;
            if home.files.is_empty() {
                return None;
            }
            let (files, only) = &self.table.declared[home.class];
            let mut visible = files.iter().filter(|f| self.sees(**f)).peekable();
            visible.peek()?;
            let certain = *only && home.certain && visible.all(|f| self.surely_sees(*f));
            Some((home.files.iter().any(|f| self.sees(*f)), certain))
        };
        let read: Vec<Option<(bool, bool)>> = cids.iter().map(seen).collect();
        let hidden = |s: &Option<(bool, bool)>| matches!(s, Some((false, _)));
        if read.iter().all(hidden) {
            return (cids, false);
        }
        let settled = read
            .iter()
            .filter(|s| !hidden(s))
            .all(|s| matches!(s, Some((true, true))));
        let kept = cids
            .into_iter()
            .zip(&read)
            .filter(|(_, s)| !hidden(s))
            .map(|(c, _)| c)
            .collect();
        (kept, settled)
    }

    /// Whether `cids`, bodies of one qualified name, are the bodies of one
    /// class's member: a class one file declares, or the declaration this
    /// file sees. One of them is built (`loop.cc`, `darwin/loop.cc`).
    pub(crate) fn one_member(
        &self,
        graph: &cgg_core::Graph,
        cids: &[CallableId],
    ) -> bool {
        self.active
            && cids.iter().all(|c| match self.table.homes.get(c) {
                Some(home) => home.files.iter().any(|f| self.sees(*f)),
                None => graph
                    .callables
                    .get(c)
                    .and_then(|n| scope_of(&n.qualified_name))
                    .is_some_and(|s| self.table.classes.contains(&named_scopes(s))),
            })
    }

    /// Of `cids`, without the copies of a function this file sees the body
    /// of (`st::parse()` in a header kept in two directories). A body that
    /// a declaration seen here was merged into stays: it is an overload. So
    /// does one with internal linkage: it is a function of its own.
    pub(crate) fn without_unseen_copies(
        &self,
        graph: &cgg_core::Graph,
        cids: Vec<CallableId>,
    ) -> Vec<CallableId> {
        if !self.active || cids.len() < 2 {
            return cids;
        }
        let node = |c: &CallableId| graph.callables.get(c);
        let bodied: HashSet<&str> = cids
            .iter()
            .filter_map(node)
            .filter(|n| self.sees(n.file) && !n.signature_hint.trim_end().ends_with(';'))
            .map(|n| n.qualified_name.as_str())
            .collect();
        let kept = |c: &CallableId| {
            node(c).is_none_or(|n| {
                self.sees(n.file)
                    || self.table.private.contains_key(c)
                    || !bodied.contains(n.qualified_name.as_str())
                    || self
                        .mods
                        .declared
                        .get(&n.qualified_name)
                        .is_some_and(|ds| ds.iter().any(|d| d.bodies.contains(c)))
            })
        };
        cids.iter().copied().filter(kept).collect()
    }
}
