//! .NET dependency-injection registrations (`cgg_lang::csharp_di`):
//! Microsoft.Extensions.DependencyInjection, Autofac, Unity and Ninject.
//!
//! - A registered implementation's constructor is run by the container: a
//!   `csharp-di` lifecycle root mark (no node), routed by the service, of
//!   the weakest entry shape, so it never displaces another rule's entry.
//! - A call written against the service (`_repo.Save()` through an `IRepo`
//!   field) binds the service's member; each member of the service and of
//!   its in-tree base interfaces gets a `Via::Dispatch("csharp-di")` edge at
//!   `low` to the same-named member the implementation declares or
//!   inherits. `AsImplementedInterfaces()` registers every in-tree base of
//!   the implementation. Property and event accessors (`get`, `set`, …)
//!   are not linked: they are recorded without their property's name.
//!
//! Types are matched by simple name; several in-tree classes of one name
//! narrow to those sharing the most namespace segments with the
//! registering file, and more than `CAP` left is no match.

use std::collections::BTreeSet;

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::csharp_di::KIND;

use super::spring::JavaMembers;

/// The most same-named classes a written type may stand for.
const CAP: usize = 5;

/// A signature's parameter types, as written (names, defaults and
/// modifiers `this`/`params`/`ref`/`out`/`in` dropped): the key that
/// pairs an interface overload with its implementation.
fn param_types(sig: &str) -> Option<Vec<String>> {
    let open = sig.find('(')?;
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut out = Vec::new();
    for ch in sig[open + 1..].chars() {
        match ch {
            '(' | '<' | '[' => {
                depth += 1;
                cur.push(ch);
            }
            ')' if depth == 0 => {
                if !cur.trim().is_empty() {
                    out.push(cur.clone());
                }
                break;
            }
            ')' | '>' | ']' => {
                depth -= 1;
                cur.push(ch);
            }
            ',' if depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    Some(
        out.iter()
            .map(|p| {
                let p = p.split('=').next().unwrap_or(p).trim();
                let words: Vec<&str> = p
                    .split_whitespace()
                    .filter(|w| !matches!(*w, "this" | "params" | "ref" | "out" | "in"))
                    .collect();
                // Drop the parameter name (the last word) and attributes.
                let ty = if words.len() > 1 {
                    words[..words.len() - 1].join(" ")
                } else {
                    words.join(" ")
                };
                let ty = ty.rsplit(']').next().unwrap_or(&ty).trim().to_string();
                ty.rsplit('.').next().unwrap_or(&ty).replace(' ', "")
            })
            .collect(),
    )
}

/// The implementation overloads matching `src`: same parameter types, else
/// the same count, else all of them.
fn matching(graph: &Graph, src: CallableId, cands: Vec<CallableId>) -> Vec<CallableId> {
    if cands.len() <= 1 {
        return cands;
    }
    let sig = |id: &CallableId| {
        graph
            .callables
            .get(id)
            .and_then(|c| param_types(&c.signature_hint))
    };
    let Some(want) = sig(&src) else {
        return cands;
    };
    let same: Vec<CallableId> = cands
        .iter()
        .copied()
        .filter(|c| sig(c).as_ref() == Some(&want))
        .collect();
    if !same.is_empty() {
        return same;
    }
    let count: Vec<CallableId> = cands
        .iter()
        .copied()
        .filter(|c| sig(c).is_some_and(|p| p.len() == want.len()))
        .collect();
    if count.is_empty() { cands } else { count }
}

/// One registration: (file, ref, implementation FQNs, service FQNs).
type Registration<'a> = (
    &'a FileFacts,
    &'a cgg_core::ViewRef,
    Vec<String>,
    Vec<String>,
);

fn registrations<'a>(facts: &'a [FileFacts], idx: &JavaMembers) -> Vec<Registration<'a>> {
    let shared = |a: &str, b: &str| {
        a.split('.')
            .zip(b.split('.'))
            .take_while(|(x, y)| x == y)
            .count()
    };
    let resolve = |f: &FileFacts, simple: &str| -> Vec<String> {
        let cands = idx.classes_named(simple);
        if cands.len() <= 1 {
            return cands.to_vec();
        }
        let score =
            |c: &String| f.packages.iter().map(|p| shared(p, c)).max().unwrap_or(0);
        let best = cands.iter().map(score).max().unwrap_or(0);
        let kept: Vec<String> =
            cands.iter().filter(|c| score(c) == best).cloned().collect();
        if kept.len() > CAP { Vec::new() } else { kept }
    };
    let mut out = Vec::new();
    for f in facts.iter().filter(|f| f.language == "csharp") {
        for v in f.view_refs.iter().filter(|v| v.kind == KIND) {
            let impls = resolve(f, &v.name);
            if impls.is_empty() {
                continue;
            }
            let service = field(&v.detail, "service").unwrap_or("");
            let services: Vec<String> = if service == "*" {
                // Every in-tree base of the implementation, transitively.
                let mut seen = BTreeSet::new();
                let mut todo: Vec<String> =
                    impls.iter().flat_map(|i| idx.bases_of(i)).collect();
                while let Some(b) = todo.pop() {
                    if seen.len() < 32 && seen.insert(b.clone()) {
                        todo.extend(idx.bases_of(&b));
                    }
                }
                seen.into_iter().collect()
            } else {
                resolve(f, service)
            };
            out.push((f, v, impls, services));
        }
    }
    out
}

/// The constructors of registered implementations, as root marks.
pub fn entries(graph: &Graph, facts: &[FileFacts]) -> Vec<FrameworkEntry> {
    if !facts
        .iter()
        .any(|f| f.language == "csharp" && f.view_refs.iter().any(|v| v.kind == KIND))
    {
        return Vec::new();
    }
    let idx = JavaMembers::for_language(graph, facts, "csharp");
    let mut out = Vec::new();
    let mut seen: BTreeSet<(CallableId, String)> = BTreeSet::new();
    for (f, v, impls, _) in registrations(facts, &idx) {
        let route = field(&v.detail, "service")
            .filter(|s| *s != "*")
            .unwrap_or(v.name.as_str())
            .to_string();
        let container = field(&v.detail, "container").unwrap_or("");
        for i in &impls {
            for id in idx.find(i, "<init>") {
                let Some(c) = graph.callables.get(&id) else {
                    continue;
                };
                if !seen.insert((id, route.clone())) {
                    continue;
                }
                out.push(FrameworkEntry {
                    framework: "csharp-di".into(),
                    kind: TrustKind::Lifecycle,
                    // The weakest shape: a registration only says the
                    // container builds the type, so any other entry on the
                    // constructor (a SignalR hub, an ABP app service) wins.
                    shape: EntryShape::BaseType,
                    route: route.clone(),
                    target: id,
                    target_name: c.qualified_name.clone(),
                    evidence: format!(
                        "{} line {} {container} registration",
                        f.path.to_string_lossy().replace('\\', "/"),
                        v.site_line
                    ),
                    file: c.file,
                    site_line: c.start_line,
                    node: false,
                });
            }
        }
    }
    out
}

/// Service member → registered implementation member.
pub fn di_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    if !facts
        .iter()
        .any(|f| f.language == "csharp" && f.view_refs.iter().any(|v| v.kind == KIND))
    {
        return Vec::new();
    }
    let idx = JavaMembers::for_language(graph, facts, "csharp");
    let resolver = ResolverId::new("csharp-di");
    let mut seen: BTreeSet<(CallableId, CallableId)> = BTreeSet::new();
    let mut out = Vec::new();
    let path_of = |id: &CallableId| {
        graph
            .callables
            .get(id)
            .and_then(|c| graph.files.get(&c.file))
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    // Copies of one type in several projects share a name: keep the
    // callables nearest the registering file.
    let nearest = |ids: Vec<CallableId>, from: &str| -> Vec<CallableId> {
        if ids.len() <= 1 {
            return ids;
        }
        let shared = |id: &CallableId| {
            path_of(id)
                .split('/')
                .zip(from.split('/'))
                .take_while(|(a, b)| a == b)
                .count()
        };
        let best = ids.iter().map(shared).max().unwrap_or(0);
        ids.into_iter().filter(|id| shared(id) == best).collect()
    };
    for (f, _, impls, services) in registrations(facts, &idx) {
        let from = f.path.to_string_lossy().replace('\\', "/");
        for s in services.iter().filter(|s| !impls.contains(s)) {
            // The service and its in-tree bases (interfaces extending
            // interfaces), each member once.
            let mut chain = vec![s.clone()];
            let mut i = 0;
            while i < chain.len() && chain.len() < 16 {
                for b in idx.bases_of(&chain[i]) {
                    if !chain.contains(&b) {
                        chain.push(b);
                    }
                }
                i += 1;
            }
            for class in &chain {
                for (m, ids) in idx.declared(class) {
                    // Constructors are rooted, not linked; property and
                    // event accessors carry no property name (`I.get`), so
                    // a same-named accessor is no evidence of anything.
                    if matches!(m, "<init>" | "get" | "set" | "init" | "add" | "remove") {
                        continue;
                    }
                    let srcs = nearest(ids.to_vec(), &from);
                    for imp in &impls {
                        // A member found up the implementation's bases may
                        // be the service's own declaration: not a target.
                        let found: Vec<CallableId> = nearest(idx.find(imp, m), &from)
                            .into_iter()
                            .filter(|d| {
                                graph.callables.get(d).is_none_or(|c| {
                                    crate::names::owner_from_qn(&c.qualified_name)
                                        .is_none_or(|o| !chain.iter().any(|k| k == o))
                                })
                            })
                            .collect();
                        for &src in &srcs {
                            for dst in matching(graph, src, found.clone()) {
                                if src != dst && seen.insert((src, dst)) {
                                    let Some(c) = graph.callables.get(&src) else {
                                        continue;
                                    };
                                    out.push(CallEdge {
                                        src,
                                        dst,
                                        site_line: c.start_line,
                                        site_byte: c.start_byte,
                                        confidence: Confidence::Low,
                                        via: Via::Dispatch("csharp-di".into()),
                                        resolver: resolver.clone(),
                                        weight: 1,
                                        uncertain: None,
                                        removed: false,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    out
}
