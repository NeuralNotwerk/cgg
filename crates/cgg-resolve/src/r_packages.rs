//! R packages: which function of a package a call names.
//!
//! A package loads every file of its `R/` directory into one namespace, so
//! a bare `f()` in one file is the `f` of any other, before anything the
//! package imports. A file of `tests/` runs with that namespace around it:
//! it sees its own functions, those of the `helper*.R` and `setup*.R`
//! files beside it, then the package's. `pkg::f()` and `pkg:::f()` name a
//! package outright. The answer goes on the reference
//! ([`FileFacts::ns_calls`]); a call it says nothing about keeps its
//! ordinary reading.

use std::collections::HashMap;

use cgg_core::{FileFacts, NsCall, ids::FileId};

/// A function assigned at a file's own level.
struct Assigned {
    /// The file's place in the package's load order, and the byte.
    at: (u32, u32),
    /// Under an `if`.
    conditional: bool,
    def: (FileId, u32),
}

type Functions<'a> = HashMap<(&'a str, &'a str), Vec<Assigned>>;

/// The definitions a name has once `functions` are all loaded: the last
/// one, and each later one that depends on a condition. Doubtful when
/// every one does: another package's function may answer.
fn in_force(functions: Option<&Vec<Assigned>>) -> (Vec<(FileId, u32)>, bool) {
    let Some(all) = functions else {
        return (Vec::new(), false);
    };
    let last = all.iter().filter(|a| !a.conditional).map(|a| a.at).max();
    let defs = all
        .iter()
        .filter(|a| last.is_none_or(|l| a.at >= l))
        .map(|a| a.def)
        .collect();
    (defs, last.is_none())
}

/// The directory of a test file.
fn dir_of(f: &FileFacts) -> &str {
    f.path.parent().and_then(|p| p.to_str()).unwrap_or("")
}

/// Whether testthat sources the file before the tests beside it.
fn is_helper(f: &FileFacts) -> bool {
    f.path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("helper") || n.starts_with("setup"))
}

/// Settles the calls of a package function in the files of an R package,
/// and the `pkg::f()` calls of every R file.
pub fn settle(facts: &mut [FileFacts]) {
    if !facts.iter().any(|f| f.r_package.is_some()) {
        return;
    }
    let mut answers: Vec<(usize, Vec<(usize, Answer)>)> = Vec::new();
    {
        let facts = &*facts;
        // By package root, and by the directory of a helper file.
        let mut package: Functions<'_> = HashMap::new();
        let mut helpers: Functions<'_> = HashMap::new();
        // Each package's root by name; empty when two share it.
        let mut roots: HashMap<&str, &str> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "r") {
            let Some(p) = &f.r_package else {
                continue;
            };
            let (into, key) = match p.load_order {
                Some(_) => (&mut package, p.root.as_str()),
                None if is_helper(f) => (&mut helpers, dir_of(f)),
                None => continue,
            };
            roots
                .entry(&p.name)
                .and_modify(|r| {
                    if *r != p.root {
                        *r = "";
                    }
                })
                .or_insert(&p.root);
            for d in &f.definitions {
                if f.module_level_defs.contains(&d.start_byte) {
                    into.entry((key, d.simple_name.as_str())).or_default().push(
                        Assigned {
                            at: (p.load_order.unwrap_or(0), d.start_byte),
                            conditional: d.conditional,
                            def: (f.file, d.start_byte),
                        },
                    );
                }
            }
        }
        let in_tree: std::collections::HashSet<&str> = facts
            .iter()
            .filter(|f| f.language == "r")
            .flat_map(|f| &f.definitions)
            .map(|d| d.simple_name.as_str())
            .collect();
        for (fi, f) in facts.iter().enumerate() {
            if f.language != "r" {
                continue;
            }
            let locals = crate::scope::FileLocals::build(f);
            let mut found: Vec<(usize, Answer)> = Vec::new();
            for (ri, r) in f.references.iter().enumerate() {
                let name = r.name.as_str();
                if !in_tree.contains(name) {
                    continue;
                }
                let (defs, doubtful) = if r.path_receiver {
                    let named = r.receiver_hint.as_str();
                    let root = match &f.r_package {
                        Some(p) if p.name == named => p.root.as_str(),
                        _ => match roots.get(named) {
                            Some(r) => r,
                            None => {
                                found.push((ri, Answer::Outside(named.to_string())));
                                continue;
                            }
                        },
                    };
                    if root.is_empty() {
                        continue;
                    }
                    in_force(package.get(&(root, name)))
                } else {
                    let Some(p) = &f.r_package else {
                        continue;
                    };
                    if !r.receiver_hint.is_empty()
                        || r.dot_call
                        || locals.shadows_bare_call(r)
                        || own_function(f, name, r.site_byte, p.load_order.is_none())
                    {
                        continue;
                    }
                    let mut got = (Vec::new(), false);
                    if p.load_order.is_none() {
                        got = in_force(helpers.get(&(dir_of(f), name)));
                    }
                    if got.0.is_empty() {
                        got = in_force(package.get(&(p.root.as_str(), name)));
                    }
                    if got.0.is_empty() {
                        continue;
                    }
                    got
                };
                found.push((ri, Answer::Names(defs, doubtful)));
            }
            if !found.is_empty() {
                answers.push((fi, found));
            }
        }
    }
    for (fi, found) in answers {
        for (ri, answer) in found {
            match answer {
                Answer::Names(defs, doubtful) => {
                    let r = &facts[fi].references[ri];
                    let qn = if defs.is_empty() {
                        format!("{}.{}", r.receiver_hint, r.name)
                    } else {
                        r.name.clone()
                    };
                    facts[fi].ns_calls.insert(ri, NsCall { qn, defs, doubtful });
                }
                Answer::Outside(package) => {
                    facts[fi].dep_receivers.insert(ri, package);
                }
            }
        }
    }
}

enum Answer {
    /// The function's definitions ([`in_force`]); none when the package
    /// has no such one.
    Names(Vec<(FileId, u32)>, bool),
    /// A package outside the tree.
    Outside(String),
}

/// Whether the file itself answers a call of `name` at `site`: a function
/// assigned inside the one around the call, or, in a test file, one
/// assigned at its own level.
fn own_function(f: &FileFacts, name: &str, site: u32, test_file: bool) -> bool {
    f.definitions.iter().any(|d| {
        d.simple_name == name
            && if f.module_level_defs.contains(&d.start_byte) {
                test_file
            } else {
                f.definitions.iter().any(|o| {
                    o.start_byte < d.start_byte
                        && d.end_byte <= o.end_byte
                        && o.start_byte <= site
                        && site < o.end_byte
                }) || test_file
            }
    })
}
