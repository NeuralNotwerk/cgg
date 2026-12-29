//! InversifyJS dependency injection (`cgg_lang::inversify`): a call through
//! an injected member — `this.weapon.hit()` where the class declares
//! `@inject(TYPES.Weapon) weapon: IWeapon`, or `weapon.hit()` inside the
//! constructor for a parameter that declares no property — reaches the
//! same-named method of each class bound to that service:
//! `container.bind<IWeapon>(TYPES.Weapon).to(Katana)` gives `Katana.hit`.
//!
//! The class bound to the injection's identifier is taken first; with no
//! binding of the identifier, the classes bound under the injection's
//! declared type. A class bound to its own type (`bind<Svc>(…).to(Svc)`)
//! adds nothing, since the typed receiver already reaches it. Edges are
//! `Via::Dispatch("inversify-di")` at `low`: identifiers are matched as
//! written, and a container may rebind.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::inversify::{BIND_KIND, CALL_KIND, INJECT_KIND};

use crate::names::owner_from_qn;

fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

fn last_segment(s: &str) -> &str {
    s.rsplit(['.', ':']).next().unwrap_or(s)
}

pub fn di_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let views = || {
        facts
            .iter()
            .filter(|f| js(&f.language))
            .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
    };
    if !views().any(|(_, v)| v.kind == BIND_KIND) {
        return Vec::new();
    }
    // Service identifier and bound type -> implementation classes.
    let mut by_id: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut by_type: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (_, v) in views().filter(|(_, v)| v.kind == BIND_KIND) {
        if let Some(id) = field(&v.detail, "id") {
            by_id.entry(id).or_default().insert(v.name.as_str());
        }
        if let Some(t) = field(&v.detail, "type") {
            by_type.entry(t).or_default().insert(v.name.as_str());
        }
    }
    // (owner class, method) -> callables, and each file's callables.
    let mut members: BTreeMap<(&str, &str), Vec<CallableId>> = BTreeMap::new();
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    for c in graph.callables.values().filter(|c| js(&c.language)) {
        if let Some(owner) = owner_from_qn(&c.qualified_name) {
            members
                .entry((last_segment(owner), c.simple_name.as_str()))
                .or_default()
                .push(c.id);
        }
        by_file
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
    }
    let innermost = |file: FileId, at: u32| -> Option<CallableId> {
        by_file
            .get(&file)?
            .iter()
            .filter(|(s, e, _)| *s <= at && at < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, id)| *id)
    };
    let resolver = ResolverId::new("inversify");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in views().filter(|(_, v)| v.kind == INJECT_KIND) {
        let (Some(id), Some(prop)) = (field(&v.detail, "id"), field(&v.detail, "prop"))
        else {
            continue;
        };
        let impls: Vec<&str> = by_id
            .get(id)
            .or_else(|| by_type.get(v.name.as_str()))
            .into_iter()
            .flatten()
            .copied()
            .filter(|i| *i != v.name)
            .collect();
        if impls.is_empty() {
            continue;
        }
        // A bare constructor parameter is used inside the constructor only.
        let param = field(&v.detail, "param").is_some();
        let ctor = if param {
            let Some(ctor) = innermost(f.file, v.site_byte) else {
                continue;
            };
            let c = &graph.callables[&ctor];
            Some((c.start_byte, c.end_byte))
        } else {
            None
        };
        for call in f.view_refs.iter().filter(|r| {
            r.kind == CALL_KIND
                && field(&r.detail, "prop") == Some(prop)
                && field(&r.detail, "bare").is_some() == param
                && ctor.is_none_or(|(s, e)| s <= r.site_byte && r.site_byte < e)
        }) {
            let Some(src) = innermost(f.file, call.site_byte) else {
                continue;
            };
            for imp in &impls {
                for &dst in members
                    .get(&(*imp, call.name.as_str()))
                    .into_iter()
                    .flatten()
                {
                    if dst != src && seen.insert((src, dst, call.site_byte)) {
                        out.push(CallEdge {
                            src,
                            dst,
                            site_line: call.site_line,
                            site_byte: call.site_byte,
                            confidence: Confidence::Low,
                            via: Via::Dispatch("inversify-di".into()),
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
    out
}
