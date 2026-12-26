//! Clojure vars by qualified name (`a.b/f`), as a file can reach them.
//!
//! One name may have several definitions: a `.clj` and a `.cljs` file of one
//! namespace, the branches of a reader conditional, or a namespace two
//! projects of the tree each declare. A Clojure file sees what is compiled
//! for the JVM, a ClojureScript file what is compiled to JavaScript and any
//! macro, a `.cljc` file both.

use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, Graph};
use std::collections::{HashMap, HashSet};

/// The namespace of a qualified name (`a.b` of `a.b/f`), empty without one.
pub(crate) fn namespace(qn: &str) -> &str {
    match qn.split_once('/') {
        Some((ns, var)) if !ns.is_empty() && !var.is_empty() => ns,
        _ => "",
    }
}

/// The qualified name of `name` in `ns`.
pub(crate) fn var(ns: &str, name: &str) -> String {
    if ns.is_empty() {
        name.to_string()
    } else {
        format!("{ns}/{name}")
    }
}

const JVM: u8 = 1;
const JS: u8 = 2;
/// `DefRecord::preproc_branches` of a definition under `:clj` and `:cljs`.
const CLJ: u32 = cgg_core::CLOJURE_CLJ_BRANCH;
const CLJS: u32 = cgg_core::CLOJURE_CLJS_BRANCH;

#[derive(Debug, Default)]
pub(crate) struct ClojureVars {
    /// Qualified name → its definitions, in the graph's order, each with
    /// the platforms it is compiled for and whether it is a macro.
    by_qn: HashMap<String, Vec<(CallableId, u8, bool)>>,
    platforms: HashMap<FileId, u8>,
    /// `(file, namespace, name)` a `:use` or `:refer :all` leaves out.
    excluded: HashSet<(FileId, String, String)>,
}

impl ClojureVars {
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut ix = ClojureVars::default();
        // What a reader conditional's branch defines is that platform's.
        let mut branches: HashMap<(FileId, u32), u8> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "clojure") {
            let ext = f.path.extension().and_then(|e| e.to_str());
            let on = match ext {
                Some("clj") => JVM,
                Some("cljs") => JS,
                _ => JVM | JS,
            };
            ix.platforms.insert(f.file, on);
            for d in &f.definitions {
                for &(_, branch) in &d.preproc_branches {
                    match branch {
                        CLJ => branches.insert((f.file, d.start_byte), JVM),
                        CLJS => branches.insert((f.file, d.start_byte), JS),
                        _ => None,
                    };
                }
            }
            for i in &f.imports {
                if i.kind == cgg_core::CLOJURE_EXCLUDE_KIND {
                    ix.excluded
                        .insert((f.file, i.path.clone(), i.alias.clone()));
                }
            }
        }
        if ix.platforms.is_empty() {
            return ix;
        }
        for c in graph.callables.values() {
            if c.language != "clojure"
                || c.synthetic
                || c.attributes
                    .iter()
                    .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
            {
                continue;
            }
            let on = branches
                .get(&(c.file, c.start_byte))
                .or_else(|| ix.platforms.get(&c.file))
                .copied()
                .unwrap_or(JVM | JS);
            let is_macro = c.attributes.iter().any(|a| a == "macro");
            let entry = (c.id, on, is_macro);
            // `->T` and `map->T` construct the type `T`.
            let record = c.signature_hint.starts_with("(defrecord ");
            if record || c.signature_hint.starts_with("(deftype ") {
                let ns = namespace(&c.qualified_name);
                for ctor in ["->", "map->"].iter().take(1 + usize::from(record)) {
                    ix.by_qn
                        .entry(var(ns, &format!("{ctor}{}", c.simple_name)))
                        .or_default()
                        .push(entry);
                }
            }
            ix.by_qn
                .entry(c.qualified_name.clone())
                .or_default()
                .push(entry);
        }
        // `(import-vars [a.b f])` in namespace `x` makes `x/f` the var
        // `a.b/f` (chains followed), where `x/f` names nothing itself.
        let reexports: HashMap<&str, &str> = facts
            .iter()
            .filter(|f| f.language == "clojure")
            .flat_map(|f| f.imports.iter())
            .filter(|i| i.kind == cgg_core::CLOJURE_REEXPORT_KIND)
            .map(|i| (i.alias.as_str(), i.path.as_str()))
            .collect();
        let mut added = Vec::new();
        for (&alias, &src) in &reexports {
            if ix.by_qn.contains_key(alias) {
                continue;
            }
            let mut target = src;
            for _ in 0..8 {
                match reexports.get(target) {
                    Some(next) if !ix.by_qn.contains_key(target) => target = next,
                    _ => break,
                }
            }
            if let Some(v) = ix.by_qn.get(target) {
                added.push((alias.to_string(), v.clone()));
            }
        }
        ix.by_qn.extend(added);
        ix
    }

    /// The definitions of `qn` that `from` can reach: those of its
    /// platform, or all when none is (a macro of a `.clj` file writes code
    /// for the `.cljs` one).
    fn reach(&self, qn: &str, from: FileId) -> Vec<(CallableId, u8, bool)> {
        let Some(all) = self.by_qn.get(qn) else {
            return Vec::new();
        };
        if all.len() < 2 {
            return all.clone();
        }
        let on = self.platforms.get(&from).copied().unwrap_or(JVM | JS);
        let mut seen = all.clone();
        seen.retain(|(_, p, m)| p & on != 0 || *m);
        if seen.is_empty() { all.clone() } else { seen }
    }

    pub(crate) fn named(&self, qn: &str, from: FileId) -> Option<Vec<CallableId>> {
        let v = self.reach(qn, from);
        (!v.is_empty()).then(|| v.into_iter().map(|(c, ..)| c).collect())
    }

    /// How many definitions of `qn` the file can reach.
    pub(crate) fn count(&self, qn: &str, from: FileId) -> usize {
        self.reach(qn, from).len()
    }

    /// `cids` split by the platforms `from` is compiled for.
    pub(crate) fn per_platform(
        &self,
        cids: &[CallableId],
        graph: &Graph,
        from: FileId,
    ) -> Vec<Vec<CallableId>> {
        let on = self.platforms.get(&from).copied().unwrap_or(JVM | JS);
        let groups: Vec<Vec<CallableId>> = [JVM, JS]
            .into_iter()
            .filter(|p| p & on != 0)
            .map(|p| {
                cids.iter()
                    .copied()
                    .filter(|c| {
                        graph.callables.get(c).is_some_and(|n| {
                            self.platforms.get(&n.file).is_none_or(|q| q & p != 0)
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .filter(|g| !g.is_empty())
            .collect();
        if groups.is_empty() {
            vec![cids.to_vec()]
        } else {
            groups
        }
    }

    pub(crate) fn excluded(&self, file: FileId, ns: &str, name: &str) -> bool {
        !self.excluded.is_empty()
            && self
                .excluded
                .contains(&(file, ns.to_string(), name.to_string()))
    }
}
