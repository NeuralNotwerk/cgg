//! Writer → reader edges through a store (`--shared-state-edges`), from the
//! `state-write`/`state-read` view refs `cgg_lang::shared_state` records:
//! each callable writing a key reaches each callable reading the same key
//! of the same family (a react-query key, a Redux action type).
//!
//! Keys match exactly; a slice action (`dispatch(add())`) also matches a
//! slice reducer of that name, and a written type `s/add` a slice reducer
//! `add`. A key read in more than [`CAP`] callables links nothing (a key
//! that common names no particular consumer). Edges are
//! `Via::Reference` at `low`, resolver `shared-state`: no call exists, and
//! the key is compared as written.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::shared_state::{READ_KIND, WRITE_KIND};

const CAP: usize = 5;

struct Site {
    file: FileId,
    byte: u32,
    line: u32,
    key: String,
    family: String,
    slice: bool,
    at_fn: bool,
}

pub fn edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let mut writes = Vec::new();
    let mut reads = Vec::new();
    for f in facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
    {
        for v in &f.view_refs {
            let list = if v.kind == WRITE_KIND {
                &mut writes
            } else if v.kind == READ_KIND {
                &mut reads
            } else {
                continue;
            };
            list.push(Site {
                file: f.file,
                byte: v.site_byte,
                line: v.site_line,
                key: v.name.clone(),
                family: field(&v.detail, "family").unwrap_or("").to_string(),
                slice: field(&v.detail, "slice").is_some(),
                at_fn: field(&v.detail, "at").is_some(),
            });
        }
    }
    if writes.is_empty() || reads.is_empty() {
        return Vec::new();
    }
    // Each file's callables by span.
    let mut spans: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    for c in graph
        .callables
        .values()
        .filter(|c| matches!(c.language.as_str(), "javascript" | "typescript"))
    {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
    }
    let holder = |s: &Site| -> Option<CallableId> {
        let list = spans.get(&s.file)?;
        if s.at_fn
            && let Some((_, _, id)) = list.iter().find(|(a, _, _)| *a == s.byte)
        {
            return Some(*id);
        }
        list.iter()
            .filter(|(a, b, _)| *a <= s.byte && s.byte < *b)
            .min_by_key(|(a, b, _)| b - a)
            .map(|(_, _, id)| *id)
    };
    // Readers by (family, key), and slice reducers by name.
    let mut readers: BTreeMap<(&str, &str), BTreeSet<CallableId>> = BTreeMap::new();
    let mut reducers: BTreeMap<&str, BTreeSet<CallableId>> = BTreeMap::new();
    for r in &reads {
        let Some(id) = holder(r) else {
            continue;
        };
        if r.slice {
            reducers.entry(r.key.as_str()).or_default().insert(id);
        } else {
            readers
                .entry((r.family.as_str(), r.key.as_str()))
                .or_default()
                .insert(id);
        }
    }
    let resolver = ResolverId::new("shared-state");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for w in &writes {
        let Some(src) = holder(w) else {
            continue;
        };
        let mut dsts: BTreeSet<CallableId> = BTreeSet::new();
        let mut add = |set: Option<&BTreeSet<CallableId>>| {
            if let Some(s) = set.filter(|s| s.len() <= CAP) {
                dsts.extend(s.iter().copied());
            }
        };
        add(readers.get(&(w.family.as_str(), w.key.as_str())));
        if w.family == "action" {
            if w.slice {
                add(reducers.get(w.key.as_str()));
            } else if let Some((_, name)) = w.key.rsplit_once('/') {
                add(reducers.get(name));
            }
        }
        for dst in dsts {
            if dst != src && seen.insert((src, dst, w.line)) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: w.line,
                    site_byte: w.byte,
                    confidence: Confidence::Low,
                    via: Via::Reference,
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    out
}
