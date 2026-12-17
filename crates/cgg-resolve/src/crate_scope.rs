//! Rust crate scope: which crates of the tree a file's code can call into.
//!
//! A Rust crate calls only into itself and the crates its `Cargo.toml`
//! makes dependencies, directly or through their own dependencies (a
//! method of a type a dependency hands back may live in that dependency's
//! dependency). A candidate in any other crate of the tree is not a call
//! target, however its name matches: in a workspace whose `store` crate
//! has no dependencies, `c.peek()` in `store` never runs a sibling crate's
//! `Meter::peek`.
//!
//! The closure is read from the manifests ([`cgg_core::ManifestDeps`],
//! recorded by the Rust plugin) and, so that a table the line reader
//! missed can only widen it, from the crates the code itself names: a
//! `use` path headed by a crate of the tree makes that crate reachable
//! from the file, and from every crate whose library writes it. Dev
//! dependencies count for test, bench and example targets and for files
//! holding test code; build dependencies for the build script. A crate
//! with a dependency outside the tree may reach, through it, any tree
//! crate its workspace `[patch]`es or `[replace]`s in: that is the one way
//! a package from a registry builds against the tree's source. Nothing is
//! narrowed for a file whose crate is unknown (no manifest names its
//! package), and a candidate whose crate is unknown is always kept.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::graph::Graph;
use cgg_core::ids::CallableId;
use cgg_core::{DefVariant, FileFacts, FileId, ManifestTarget};

/// Crates of the tree each Rust file may call into (see the module docs).
#[derive(Debug, Default)]
pub(crate) struct RustCrateScope {
    /// The crate of every Rust file whose crate is known.
    crate_of: HashMap<FileId, usize>,
    /// The crates each such file's code may reach, its own included, as a
    /// bitset over crate indices. A file missing here reaches everything.
    reach: HashMap<FileId, Vec<u64>>,
}

/// The crate a Rust file belongs to, as its `crate-root` record names it;
/// `None` outside any crate (the plugin's literal `crate`).
fn crate_root(f: &FileFacts) -> Option<&str> {
    if f.language != "rust" {
        return None;
    }
    f.imports
        .iter()
        .find(|i| i.kind == "crate-root")
        .map(|i| i.path.as_str())
        .filter(|p| !p.is_empty() && *p != "crate")
}

/// The crates a file's `use` paths are headed by (`use store::Cache` →
/// `store`), whatever they name: the caller keeps the tree's crates.
fn use_heads(f: &FileFacts) -> impl Iterator<Item = &str> {
    f.imports
        .iter()
        .filter(|i| i.kind == "use" || i.kind == "pub-use")
        .filter_map(|i| {
            let p = i.path.trim_start_matches("::");
            let head = p.split("::").next().unwrap_or(p);
            (!matches!(head, "" | "crate" | "self" | "super" | "Self" | "*"))
                .then_some(head)
        })
}

fn set_bit(set: &mut [u64], b: usize) {
    set[b / 64] |= 1 << (b % 64);
}

fn has_bit(set: &[u64], b: usize) -> bool {
    set.get(b / 64).is_some_and(|w| w & (1 << (b % 64)) != 0)
}

fn union_into(into: &mut [u64], from: &[u64]) {
    for (a, b) in into.iter_mut().zip(from) {
        *a |= *b;
    }
}

impl RustCrateScope {
    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        // Crate indices in name order, so nothing depends on file order.
        let names: BTreeSet<&str> = facts.iter().filter_map(crate_root).collect();
        if names.len() < 2 {
            // One crate (or none): every candidate is in it or unknown.
            return Self::default();
        }
        let index: HashMap<&str, usize> =
            names.iter().enumerate().map(|(i, n)| (*n, i)).collect();
        let words = names.len().div_ceil(64);
        // Direct dependencies of each crate, as its library sees them: the
        // manifest's `[dependencies]`, plus every tree crate a library or
        // binary file of it names in a `use`. Several packages of one name
        // are read as one crate, their dependencies joined.
        let mut deps: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); names.len()];
        for f in facts {
            let Some(own) = crate_root(f).and_then(|n| index.get(n)) else {
                continue;
            };
            let Some(m) = &f.manifest_deps else {
                continue;
            };
            let d = &mut deps[*own];
            d.extend(m.normal.iter().filter_map(|n| index.get(n.as_str())));
            if m.target == ManifestTarget::Lib {
                d.extend(use_heads(f).filter_map(|n| index.get(n)));
            }
            let outside = m
                .normal
                .iter()
                .chain(&m.dev)
                .chain(&m.build)
                .any(|n| !index.contains_key(n.as_str()));
            if outside {
                d.extend(m.patched.iter().filter_map(|n| index.get(n.as_str())));
            }
        }
        // Transitive closure, own crate included.
        let closure: Vec<Vec<u64>> = (0..names.len())
            .map(|c| {
                let mut set = vec![0u64; words];
                let mut stack = vec![c];
                set_bit(&mut set, c);
                while let Some(x) = stack.pop() {
                    for &y in &deps[x] {
                        if !has_bit(&set, y) {
                            set_bit(&mut set, y);
                            stack.push(y);
                        }
                    }
                }
                set
            })
            .collect();
        let mut crate_of: HashMap<FileId, usize> = HashMap::new();
        let mut reach: HashMap<FileId, Vec<u64>> = HashMap::new();
        for f in facts {
            let Some(&own) = crate_root(f).and_then(|n| index.get(n)) else {
                continue;
            };
            crate_of.insert(f.file, own);
            let Some(m) = &f.manifest_deps else {
                continue;
            };
            let tests = m.target == ManifestTarget::Dev
                || f.definitions.iter().any(|d| d.test_role.is_some());
            let mut set = closure[own].clone();
            let direct = m
                .normal
                .iter()
                .map(String::as_str)
                .chain(use_heads(f))
                .chain(m.dev.iter().map(String::as_str).filter(|_| tests))
                .chain(
                    m.build
                        .iter()
                        .map(String::as_str)
                        .filter(|_| m.target == ManifestTarget::Build),
                );
            for name in direct {
                if let Some(&d) = index.get(name) {
                    union_into(&mut set, &closure[d]);
                }
            }
            reach.insert(f.file, set);
        }
        Self { crate_of, reach }
    }

    /// Whether code in `caller` can call into the file `candidate`: true
    /// unless both crates are known and `candidate`'s is outside
    /// `caller`'s closure.
    pub(crate) fn reaches(&self, caller: FileId, candidate: FileId) -> bool {
        let (Some(&c), Some(r)) =
            (self.crate_of.get(&candidate), self.reach.get(&caller))
        else {
            return true;
        };
        has_bit(r, c)
    }
}

/// The Rust definitions trait bodies declare, signatures and default
/// methods, as `(file, start byte)`. The graph node carries no marker for
/// a default method, and an `async fn` is recorded `AsyncFunction`
/// wherever it sits, so one counts when another member of its file names
/// the same owner as a trait, or when it sits in a trait body
/// ([`FileFacts::rust_trait_spans`]: a trait of async default methods
/// only).
pub(crate) fn rust_trait_members(facts: &[FileFacts]) -> HashSet<(FileId, u32)> {
    let owner = |qn: &str| qn.rsplit_once("::").map(|(o, _)| o.to_string());
    let mut out = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "rust") {
        let traits: HashSet<String> = f
            .definitions
            .iter()
            .filter(|d| {
                d.variant == DefVariant::TraitDefaultMethod
                    || d.attributes.iter().any(|a| a == "abstract")
            })
            .filter_map(|d| owner(&d.qualified_name))
            .collect();
        if traits.is_empty() && f.rust_trait_spans.is_empty() {
            continue;
        }
        // A function written directly in a trait body (not in a function
        // nested there): any function a trait span holds whose owner path
        // is that of a definition-free trait member.
        let in_trait_body = |d: &cgg_core::DefRecord| {
            f.rust_trait_spans
                .iter()
                .any(|(s, e)| *s <= d.start_byte && d.end_byte <= *e)
                && !f.definitions.iter().any(|o| {
                    o.start_byte < d.start_byte
                        && d.end_byte <= o.end_byte
                        && o.start_byte != d.start_byte
                })
        };
        for d in &f.definitions {
            let member = d.variant == DefVariant::TraitDefaultMethod
                || d.attributes.iter().any(|a| a == "abstract")
                || (d.variant == DefVariant::AsyncFunction
                    && (owner(&d.qualified_name).is_some_and(|o| traits.contains(&o))
                        || in_trait_body(d)));
            if member {
                out.insert((f.file, d.start_byte));
            }
        }
    }
    out
}

/// Rust trait method declarations by trait name (its last segment) and
/// method: signatures (`abstract`) and default methods. Empty when the
/// crate scope narrows nothing.
pub(crate) struct TraitDeclarations {
    by_trait: HashMap<(String, String), Vec<CallableId>>,
}

impl TraitDeclarations {
    pub(crate) fn get(&self, trait_stem: &str, method: &str) -> &[CallableId] {
        self.by_trait
            .get(&(trait_stem.to_string(), method.to_string()))
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }
}

pub(crate) fn trait_declarations(
    graph: &Graph,
    facts: &[FileFacts],
    scope: &RustCrateScope,
) -> TraitDeclarations {
    let mut by_trait: HashMap<(String, String), Vec<CallableId>> = HashMap::new();
    if scope.reach.is_empty() {
        return TraitDeclarations { by_trait };
    }
    let members = rust_trait_members(facts);
    for c in graph.callables.values() {
        if c.language != "rust" || c.trait_impl_target.is_some() {
            continue;
        }
        let declared = members.contains(&(c.file, c.start_byte));
        if !declared {
            continue;
        }
        let Some(owner) = crate::names::owner_from_qn(&c.qualified_name) else {
            continue;
        };
        by_trait
            .entry((
                crate::dispatch::type_stem(owner).to_string(),
                c.simple_name.clone(),
            ))
            .or_default()
            .push(c.id);
    }
    TraitDeclarations { by_trait }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{DefRecord, ImportRecord, ManifestDeps, TestRole};

    fn file(
        id: u64,
        krate: &str,
        deps: Option<ManifestDeps>,
        uses: &[&str],
    ) -> FileFacts {
        let mut f = FileFacts::new(FileId(id), format!("f{id}.rs").into(), "rust");
        let import = |kind: &str, path: &str| ImportRecord {
            kind: kind.into(),
            path: path.into(),
            alias: String::new(),
            site_line: 1,
            site_byte: 0,
            scope: None,
        };
        f.imports.push(import("crate-root", krate));
        for u in uses {
            f.imports.push(import("use", u));
        }
        f.manifest_deps = deps;
        f
    }

    fn deps(
        normal: &[&str],
        dev: &[&str],
        target: ManifestTarget,
    ) -> Option<ManifestDeps> {
        Some(ManifestDeps {
            normal: normal.iter().map(|s| s.to_string()).collect(),
            dev: dev.iter().map(|s| s.to_string()).collect(),
            build: Vec::new(),
            patched: Vec::new(),
            target,
        })
    }

    #[test]
    fn async_default_methods_in_a_trait_body_are_members() {
        // `trait Hooks { async fn a(&self) {} async fn b(&self) {} }`:
        // both members are `AsyncFunction`s, and no other member names
        // the trait. The trait body's span says they are its members; a
        // function nested in one of them is not.
        let mut f = FileFacts::new(FileId(1), "f.rs".into(), "rust");
        f.rust_trait_spans.push((0, 100));
        let def = |qn: &str, start: u32, end: u32| DefRecord {
            simple_name: qn.rsplit("::").next().unwrap().into(),
            qualified_name: qn.into(),
            variant: DefVariant::AsyncFunction,
            start_byte: start,
            end_byte: end,
            ..Default::default()
        };
        f.definitions.push(def("crate::Hooks::a", 10, 60));
        f.definitions.push(def("crate::Hooks::a::inner", 20, 40));
        f.definitions.push(def("crate::Hooks::b", 61, 90));
        f.definitions.push(def("crate::free", 120, 140));
        let m = rust_trait_members(&[f]);
        assert!(m.contains(&(FileId(1), 10)) && m.contains(&(FileId(1), 61)));
        assert!(!m.contains(&(FileId(1), 20)), "nested function");
        assert!(!m.contains(&(FileId(1), 120)), "outside the trait");
    }

    #[test]
    fn a_crate_reaches_its_dependency_closure_only() {
        let lib = ManifestTarget::Lib;
        let facts = vec![
            file(1, "app", deps(&["store", "serde"], &[], lib), &[]),
            file(2, "store", deps(&["core_types"], &[], lib), &[]),
            file(3, "core_types", deps(&[], &[], lib), &[]),
            file(4, "extras", deps(&[], &[], lib), &[]),
            // A file in no crate, and one whose manifest was not read.
            file(5, "crate", None, &[]),
        ];
        let s = RustCrateScope::build(&facts);
        let (app, store, core, extras, loose) =
            (FileId(1), FileId(2), FileId(3), FileId(4), FileId(5));
        assert!(s.reaches(app, store) && s.reaches(app, core), "transitive");
        assert!(
            !s.reaches(app, extras),
            "a sibling crate is not a dependency"
        );
        assert!(!s.reaches(store, extras) && !s.reaches(store, app));
        assert!(s.reaches(store, store) && s.reaches(store, core));
        // Unknown crates narrow nothing, as caller or as candidate.
        assert!(s.reaches(loose, extras) && s.reaches(store, loose));
    }

    #[test]
    fn dev_dependencies_count_only_for_test_code() {
        let facts = vec![
            file(1, "app", deps(&[], &["fixtures"], ManifestTarget::Lib), &[]),
            file(2, "app", deps(&[], &["fixtures"], ManifestTarget::Dev), &[]),
            file(3, "fixtures", deps(&[], &[], ManifestTarget::Lib), &[]),
            file(4, "app", deps(&[], &["fixtures"], ManifestTarget::Lib), &[]),
        ];
        let mut facts = facts;
        facts[3].definitions.push(DefRecord {
            test_role: Some(TestRole::Support),
            ..Default::default()
        });
        let s = RustCrateScope::build(&facts);
        assert!(!s.reaches(FileId(1), FileId(3)), "library code");
        assert!(s.reaches(FileId(2), FileId(3)), "a tests/ target");
        assert!(s.reaches(FileId(4), FileId(3)), "a file holding test code");
    }

    /// A registry dependency builds against a tree crate the workspace
    /// patches in, so the patched crate is reachable through it; a crate
    /// whose dependencies are all in the tree reaches it only through them.
    #[test]
    fn a_patched_crate_is_reachable_through_an_outside_dependency() {
        let lib = ManifestTarget::Lib;
        let with_patch = |normal: &[&str]| {
            let mut d = deps(normal, &[], lib).unwrap();
            d.patched = vec!["bigint".to_string()];
            Some(d)
        };
        let facts = vec![
            file(1, "tool", with_patch(&["curve"]), &[]),
            file(2, "bigint", deps(&[], &[], lib), &[]),
            file(3, "inner", with_patch(&["helper"]), &[]),
            file(4, "helper", deps(&[], &[], lib), &[]),
            file(5, "plain", deps(&["curve"], &[], lib), &[]),
        ];
        let s = RustCrateScope::build(&facts);
        assert!(
            s.reaches(FileId(1), FileId(2)),
            "through the outside `curve`"
        );
        assert!(!s.reaches(FileId(3), FileId(2)), "only tree dependencies");
        assert!(
            !s.reaches(FileId(5), FileId(2)),
            "no patch in its workspace"
        );
    }

    #[test]
    fn a_use_of_a_tree_crate_widens_the_closure() {
        // The manifest line reader missed the dependency; the code names it.
        let lib = ManifestTarget::Lib;
        let facts = vec![
            file(1, "app", deps(&[], &[], lib), &["mid::Thing"]),
            file(2, "mid", deps(&[], &[], lib), &["leaf::Item"]),
            file(3, "leaf", deps(&[], &[], lib), &[]),
            file(4, "other", deps(&[], &[], lib), &[]),
        ];
        let s = RustCrateScope::build(&facts);
        assert!(s.reaches(FileId(1), FileId(2)) && s.reaches(FileId(1), FileId(3)));
        assert!(!s.reaches(FileId(1), FileId(4)));
    }
}
