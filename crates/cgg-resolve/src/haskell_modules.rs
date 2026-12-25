//! What a name of a Haskell module means: the function its imports bring in,
//! through the export lists and re-exports of the modules they name.
//!
//! A bare name another module declares is in scope only through an import
//! that is not `qualified` and whose list admits it, and an import brings
//! what the module exports: its own declarations with no export list, else
//! what the list names, `module M` standing for all the import `M` brought.
//! So a name no import brings is no function of the tree, however many
//! modules declare one.
//!
//! A class method is the class's: which instance's body a call runs is chosen
//! by a type cgg does not infer, so it binds each body the tree holds.

use std::collections::HashMap;

use cgg_core::graph::Graph;
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, HaskellExport, HaskellImport, RefRecord};

use crate::modules::Scoped;

/// What a name in a module's scope stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Entity<'a> {
    Function(CallableId),
    /// A method of the class.
    Method(&'a str),
}

type Names<'a> = HashMap<&'a str, Vec<Entity<'a>>>;

#[derive(Debug)]
struct Import<'a> {
    /// The files declaring the module; empty for one outside the tree.
    files: Vec<usize>,
    /// The other files declaring it, farther from this one.
    farther: Vec<usize>,
    path: &'a str,
    alias: &'a str,
    qualified: bool,
    list: Option<&'a HaskellImport>,
}

impl Import<'_> {
    fn admits(&self, name: &str, e: Entity<'_>) -> bool {
        let Some(l) = self.list else { return true };
        let listed = l.names.iter().any(|n| n == name)
            || matches!(e, Entity::Method(class) if l.types.iter().any(|t| {
                t.name == class && (t.all || t.members.iter().any(|m| m == name))
            }));
        listed != l.hiding
    }
}

#[derive(Debug, Default)]
struct Module<'a> {
    name: &'a str,
    imports: Vec<Import<'a>>,
    own: Names<'a>,
    exports: Names<'a>,
}

impl<'a> Module<'a> {
    /// What `name` stands for, written through `qualifier` (`""` for none).
    fn scope(
        &self,
        modules: &[Module<'a>],
        qualifier: &str,
        name: &str,
    ) -> Vec<Entity<'a>> {
        let mut out: Vec<Entity<'a>> = Vec::new();
        if qualifier.is_empty() || qualifier == self.name {
            out.extend(self.own.get(name).into_iter().flatten());
        }
        for i in &self.imports {
            let named = if qualifier.is_empty() {
                !i.qualified
            } else {
                qualifier == if i.alias.is_empty() { i.path } else { i.alias }
            };
            if !named {
                continue;
            }
            for &m in &i.files {
                for &e in modules[m].exports.get(name).into_iter().flatten() {
                    if i.admits(name, e) && !out.contains(&e) {
                        out.push(e);
                    }
                }
            }
        }
        out
    }
}

/// Every Haskell module of the run.
#[derive(Debug, Default)]
pub(crate) struct HaskellModules<'a> {
    modules: Vec<Module<'a>>,
    by_file: HashMap<FileId, usize>,
    /// The directories of each file, outermost first.
    dirs: HashMap<FileId, Vec<std::path::Component<'a>>>,
    /// (class, method) → its instances' and default bodies.
    bodies: HashMap<(&'a str, &'a str), Vec<CallableId>>,
}

fn add<'a>(to: &mut Names<'a>, name: &'a str, e: Entity<'a>) -> bool {
    let of = to.entry(name).or_default();
    let new = !of.contains(&e);
    if new {
        of.push(e);
    }
    new
}

impl<'a> HaskellModules<'a> {
    pub(crate) fn build(graph: &'a Graph, facts: &'a [FileFacts]) -> Self {
        let mut out = Self::default();
        let files: Vec<(&FileFacts, &cgg_core::HaskellFacts)> = facts
            .iter()
            .filter_map(|f| Some((f, f.haskell.as_deref()?)))
            .collect();
        if files.is_empty() {
            return out;
        }
        let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
        for (i, (f, h)) in files.iter().enumerate() {
            out.by_file.insert(f.file, i);
            let dirs = f.path.parent().map(|p| p.components().collect());
            out.dirs.insert(f.file, dirs.unwrap_or_default());
            if !h.module.is_empty() {
                by_name.entry(&h.module).or_default().push(i);
            }
        }
        for (f, h) in &files {
            let mut m = Module {
                name: &h.module,
                ..Default::default()
            };
            for c in &h.classes {
                for method in &c.methods {
                    add(&mut m.own, method, Entity::Method(&c.name));
                }
            }
            m.imports = f
                .imports
                .iter()
                .map(|i| {
                    let copies = by_name.get(i.path.as_str()).map_or(&[][..], |c| c);
                    let near = out.nearest(f.file, copies, |&i| files[i].0.file);
                    let farther = copies.iter().copied().filter(|c| !near.contains(c));
                    (i, farther.collect(), near)
                })
                .map(|(i, farther, files)| Import {
                    files,
                    farther,
                    path: &i.path,
                    alias: &i.alias,
                    qualified: i.kind == "import qualified",
                    list: h.imports.iter().find(|l| l.site_byte == i.site_byte),
                })
                .collect();
            out.modules.push(m);
        }
        // The functions of each module: those no other definition of the
        // file holds.
        let mut defs: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.language == "haskell" && !c.synthetic)
            .collect();
        defs.sort_by_key(|c| (c.file, c.start_byte, std::cmp::Reverse(c.end_byte)));
        let mut last = (FileId::new(0), 0u32);
        for c in defs {
            if last.0 == c.file && c.start_byte < last.1 {
                continue;
            }
            last = (c.file, c.end_byte);
            if let Some(class) = class_of(&c.attributes) {
                out.bodies
                    .entry((class, &c.simple_name))
                    .or_default()
                    .push(c.id);
            } else if let Some(&m) = out.by_file.get(&c.file) {
                add(
                    &mut out.modules[m].own,
                    &c.simple_name,
                    Entity::Function(c.id),
                );
            }
        }
        out.settle_exports(&files);
        out
    }

    /// Of several copies (packages of one tree each with a `Utils`), those
    /// sharing the most directories with `file`.
    fn nearest<T: Copy>(
        &self,
        file: FileId,
        copies: &[T],
        file_of: impl Fn(&T) -> FileId,
    ) -> Vec<T> {
        if copies.len() < 2 {
            return copies.to_vec();
        }
        let dirs = |f: FileId| self.dirs.get(&f).map_or(&[][..], Vec::as_slice);
        let own = dirs(file);
        let shared = |c: &T| {
            let of = dirs(file_of(c));
            own.iter().zip(of).take_while(|(a, b)| a == b).count()
        };
        let most = copies.iter().map(shared).max().unwrap_or(0);
        copies
            .iter()
            .copied()
            .filter(|c| shared(c) == most)
            .collect()
    }

    /// Each module's exports. A module re-exports what others do, in cycles
    /// too, so every list is read again until none brings a new name.
    fn settle_exports(&mut self, files: &[(&'a FileFacts, &'a cgg_core::HaskellFacts)]) {
        let mut listed: Vec<usize> = Vec::new();
        for (i, (_, h)) in files.iter().enumerate() {
            match &h.exports {
                None => self.modules[i].exports = self.modules[i].own.clone(),
                Some(_) => listed.push(i),
            }
        }
        loop {
            let mut grew = false;
            for &i in &listed {
                let found = self.listed(i, files[i].1.exports.as_deref().unwrap_or(&[]));
                for (name, e) in found {
                    grew |= add(&mut self.modules[i].exports, name, e);
                }
            }
            if !grew {
                return;
            }
        }
    }

    /// What the export list of module `i` names, as far as is known.
    fn listed(&self, i: usize, list: &'a [HaskellExport]) -> Vec<(&'a str, Entity<'a>)> {
        let m = &self.modules[i];
        let mut out: Vec<(&'a str, Entity<'a>)> = Vec::new();
        for item in list {
            match item {
                HaskellExport::Name { module, name } => out.extend(
                    m.scope(&self.modules, module, name)
                        .into_iter()
                        .map(|e| (name.as_str(), e)),
                ),
                HaskellExport::Type(t) => {
                    out.extend(t.members.iter().flat_map(|name| {
                        m.scope(&self.modules, "", name)
                            .into_iter()
                            .map(move |e| (name.as_str(), e))
                    }));
                    if t.all {
                        let class = |names: &Names<'a>| -> Vec<(&'a str, Entity<'a>)> {
                            names
                                .iter()
                                .flat_map(|(n, es)| es.iter().map(move |e| (*n, *e)))
                                .filter(
                                    |(_, e)| matches!(e, Entity::Method(c) if *c == t.name),
                                )
                                .collect()
                        };
                        out.extend(class(&m.own));
                        for import in &m.imports {
                            for &f in &import.files {
                                out.extend(
                                    class(&self.modules[f].exports)
                                        .into_iter()
                                        .filter(|(n, e)| import.admits(n, *e)),
                                );
                            }
                        }
                    }
                }
                HaskellExport::Module(name) => {
                    if name == m.name {
                        out.extend(
                            m.own
                                .iter()
                                .flat_map(|(n, es)| es.iter().map(move |e| (*n, *e))),
                        );
                    }
                    for import in &m.imports {
                        let called = if import.alias.is_empty() {
                            import.path
                        } else {
                            import.alias
                        };
                        if import.qualified || called != name {
                            continue;
                        }
                        for &f in &import.files {
                            out.extend(
                                self.modules[f]
                                    .exports
                                    .iter()
                                    .flat_map(|(n, es)| es.iter().map(move |e| (*n, *e)))
                                    .filter(|(n, e)| import.admits(n, *e)),
                            );
                        }
                    }
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The function a call or value `r` of `file` names. Several modules
    /// answering, or a class's several bodies, are a guess.
    pub(crate) fn resolve(&self, file: FileId, r: &RefRecord) -> Option<Scoped> {
        let m = &self.modules[*self.by_file.get(&file)?];
        let found = m.scope(&self.modules, &r.receiver_hint, &r.name);
        if found.is_empty() {
            // Declared by an imported module that does not let it out.
            let hidden = m.imports.iter().find(|i| {
                i.files
                    .iter()
                    .any(|&f| self.modules[f].own.contains_key(r.name.as_str()))
            });
            return Some(match hidden {
                Some(i) => Scoped::Refused(i.path.to_string()),
                None => Scoped::Ambiguous,
            });
        }
        // Which copy of a module the build takes is not read, nor told by
        // the name when a farther one exports another function under it.
        let copied = m.imports.iter().flat_map(|i| &i.farther).any(|&f| {
            let exports = self.modules[f].exports.get(r.name.as_str());
            exports.is_some_and(|es| es.iter().any(|e| !found.contains(e)))
        });
        let mut certain = found.len() == 1 && !copied;
        let mut cids: Vec<CallableId> = Vec::new();
        for e in found {
            match e {
                Entity::Function(c) => cids.push(c),
                Entity::Method(class) => {
                    certain = false;
                    let bodies = self.bodies.get(&(class, r.name.as_str()));
                    cids.extend(bodies.into_iter().flatten());
                }
            }
        }
        cids.sort_unstable();
        cids.dedup();
        Some(if cids.is_empty() {
            Scoped::Ambiguous
        } else {
            Scoped::Bound { cids, certain }
        })
    }
}

/// The class whose instance or default method the callable is.
pub(crate) fn class_of(attributes: &[String]) -> Option<&str> {
    attributes
        .iter()
        .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_PROTOCOL_ATTR))
}
