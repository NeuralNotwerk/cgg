//! tRPC procedures as entries routed by their path (`post.byId`).
//!
//! `cgg_lang::trpc` records each router's procedures and mounts relative
//! to the const the router is assigned to (its owner). Here the mounts
//! are joined across files — a mounted name is resolved through the
//! file's import (the module specifier compared with the declaring file's
//! path), else the same file, else the nearest declaring file — and
//! every procedure reachable from a root router (an owner nothing mounts)
//! becomes a `network` entry of the `trpc` rule whose route is its full
//! path. The channel linker joins client calls to those routes.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::Graph;
use cgg_core::ids::{CallableId, FileId};
use cgg_lang::angularjs::field;
use cgg_lang::trpc::{MOUNT_KIND, PROCEDURE_KIND, spec_score};

/// Deepest router nesting followed.
const MAX_DEPTH: usize = 16;

struct Proc<'a> {
    path: &'a str,
    verb: &'a str,
    fnbyte: Option<u32>,
    fn_name: Option<&'a str>,
    line: u32,
}

struct Mount<'a> {
    path: &'a str,
    name: &'a str,
    import: Option<&'a str>,
    orig: Option<&'a str>,
}

#[derive(Default)]
struct Owner<'a> {
    procs: Vec<Proc<'a>>,
    mounts: Vec<Mount<'a>>,
}

type OwnerKey<'a> = (FileId, &'a str);

/// How many leading directories two paths share.
pub(crate) fn shared_dirs(a: &str, b: &str) -> usize {
    let dir = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let (a, b) = (dir(a), dir(b));
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .count()
}

pub fn entries(
    graph: &Graph,
    facts: &[FileFacts],
    active: &dyn Fn(&str, &str) -> bool,
) -> Vec<FrameworkEntry> {
    let mut owners: BTreeMap<OwnerKey<'_>, Owner<'_>> = BTreeMap::new();
    let mut paths: BTreeMap<FileId, String> = BTreeMap::new();
    for f in facts {
        if !matches!(f.language.as_str(), "typescript" | "javascript")
            || !active("trpc", &f.language)
        {
            continue;
        }
        for v in &f.view_refs {
            let is_proc = v.kind == PROCEDURE_KIND;
            if !is_proc && v.kind != MOUNT_KIND {
                continue;
            }
            paths
                .entry(f.file)
                // Inside the tree: an alias's trailing segments are scored
                // against the tree's own directories, and a `..` climbs
                // out of it the same way under every spelling of the root.
                .or_insert_with(|| f.path_in_tree().replace('\\', "/"));
            let owner = field(&v.detail, "owner").unwrap_or("");
            let path = field(&v.detail, "path").unwrap_or("");
            let o = owners.entry((f.file, owner)).or_default();
            if is_proc {
                o.procs.push(Proc {
                    path,
                    verb: field(&v.detail, "verb").unwrap_or(""),
                    fnbyte: field(&v.detail, "fnbyte").and_then(|b| b.parse().ok()),
                    fn_name: field(&v.detail, "fn"),
                    line: v.site_line,
                });
            } else if let Some(name) = field(&v.detail, "ref") {
                o.mounts.push(Mount {
                    path,
                    name,
                    import: field(&v.detail, "import"),
                    orig: field(&v.detail, "orig"),
                });
            }
        }
    }
    if owners.is_empty() {
        return Vec::new();
    }
    // Owners by name, for mounts.
    let mut by_name: BTreeMap<&str, Vec<OwnerKey<'_>>> = BTreeMap::new();
    for k in owners.keys() {
        if !k.1.is_empty() {
            by_name.entry(k.1).or_default().push(*k);
        }
    }
    let path_of = |f: FileId| paths.get(&f).map(String::as_str).unwrap_or("");
    let resolve = |from: FileId, m: &Mount<'_>| -> Vec<OwnerKey<'_>> {
        let name = m.orig.filter(|o| *o != "default").unwrap_or(m.name);
        let Some(cands) = by_name.get(name) else {
            return Vec::new();
        };
        if m.import.is_none()
            && let Some(own) = cands.iter().find(|k| k.0 == from)
        {
            return vec![*own];
        }
        let score = |k: &OwnerKey<'_>| match m.import {
            Some(spec) => spec_score(path_of(from), spec, path_of(k.0)),
            None => shared_dirs(path_of(from), path_of(k.0)),
        };
        let best = cands.iter().map(score).max().unwrap_or(0);
        if m.import.is_some() && best == 0 {
            // An import the tree does not declare (a package's router).
            return Vec::new();
        }
        cands.iter().filter(|k| score(k) == best).copied().collect()
    };
    let mut children: BTreeMap<OwnerKey<'_>, Vec<(&str, OwnerKey<'_>)>> = BTreeMap::new();
    let mut mounted: BTreeSet<OwnerKey<'_>> = BTreeSet::new();
    for (k, o) in &owners {
        for m in &o.mounts {
            for t in resolve(k.0, m) {
                if t != *k {
                    mounted.insert(t);
                    children.entry(*k).or_default().push((m.path, t));
                }
            }
        }
    }

    // Callables by (file, start byte) and by (file, simple name).
    let mut at: BTreeMap<(FileId, u32), CallableId> = BTreeMap::new();
    let mut named: BTreeMap<(FileId, &str), CallableId> = BTreeMap::new();
    for c in graph.callables.values() {
        if paths.contains_key(&c.file) && !c.qualified_name.starts_with('<') {
            at.insert((c.file, c.start_byte), c.id);
            named
                .entry((c.file, c.simple_name.as_str()))
                .or_insert(c.id);
        }
    }

    let mut out = Vec::new();
    let mut seen: BTreeSet<(CallableId, String)> = BTreeSet::new();
    // Depth-first from each root, with the owners on the way as a guard.
    let mut stack: Vec<(OwnerKey<'_>, String, Vec<OwnerKey<'_>>)> = owners
        .keys()
        .filter(|k| !mounted.contains(k))
        .map(|k| (*k, String::new(), vec![*k]))
        .collect();
    while let Some((k, prefix, trail)) = stack.pop() {
        let Some(o) = owners.get(&k) else { continue };
        for p in &o.procs {
            let full = join(&prefix, p.path);
            if full.is_empty() {
                continue;
            }
            let target = match (p.fnbyte, p.fn_name) {
                (Some(b), _) => at.get(&(k.0, b)).copied(),
                (None, Some(n)) => named.get(&(k.0, n)).copied(),
                _ => None,
            };
            let Some(target) = target else { continue };
            let Some(c) = graph.callables.get(&target) else {
                continue;
            };
            if !seen.insert((target, full.clone())) {
                continue;
            }
            out.push(FrameworkEntry {
                framework: "trpc".to_string(),
                kind: TrustKind::Network,
                shape: if c.synthetic || c.simple_name.starts_with("handler_at_") {
                    EntryShape::Closure
                } else {
                    EntryShape::Registrar
                },
                route: full,
                target,
                target_name: c.qualified_name.clone(),
                evidence: format!("registered by `procedure.{}`", p.verb),
                file: k.0,
                site_line: p.line,
                node: true,
            });
        }
        if trail.len() >= MAX_DEPTH {
            continue;
        }
        for (path, child) in children.get(&k).into_iter().flatten() {
            if trail.contains(child) {
                continue;
            }
            let mut t = trail.clone();
            t.push(*child);
            stack.push((*child, join(&prefix, path), t));
        }
    }
    out
}

fn join(prefix: &str, key: &str) -> String {
    match (prefix.is_empty(), key.is_empty()) {
        (true, _) => key.to_string(),
        (_, true) => prefix.to_string(),
        _ => format!("{prefix}.{key}"),
    }
}
