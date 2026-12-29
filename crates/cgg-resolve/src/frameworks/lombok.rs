//! A Lombok `@Delegate` member (`cgg_lang::plugins::settle_lombok_delegates`)
//! is a body the source never writes: `return delegate.m(…)`. Each one gets
//! that call, an edge to the method it forwards to (named by its
//! `lombok-delegate-to:` attribute), so a call reaching the delegating class
//! still reaches the delegate type's method. `high` when one method carries
//! the name and parameter count, else `medium` to each; resolver
//! `lombok-delegate`.

use std::collections::BTreeMap;

use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, ResolverId};

/// Top-level parameters in a signature's first parameter list, if any.
fn arity(sig: &str) -> Option<usize> {
    let s = sig.find('(')?;
    let mut depth = 0i32;
    let mut n = 0usize;
    let mut any = false;
    for ch in sig[s + 1..].chars() {
        match ch {
            '(' | '<' | '[' => depth += 1,
            ')' if depth == 0 => return Some(if any { n + 1 } else { 0 }),
            ')' | '>' | ']' => depth -= 1,
            ',' if depth == 0 => n += 1,
            c if !c.is_whitespace() => any = true,
            _ => {}
        }
    }
    None
}

pub fn delegate_edges(graph: &Graph) -> Vec<CallEdge> {
    let prefix = cgg_lang::plugins::LOMBOK_DELEGATE_TARGET_ATTR;
    let delegates: Vec<(&cgg_core::graph::CallableNode, &str)> = graph
        .callables
        .values()
        .filter(|c| c.language == "java")
        .filter_map(|c| {
            c.attributes
                .iter()
                .find_map(|a| a.strip_prefix(prefix))
                .map(|t| (c, t))
        })
        .collect();
    if delegates.is_empty() {
        return Vec::new();
    }
    let mut by_qn: BTreeMap<&str, Vec<(CallableId, Option<usize>)>> = BTreeMap::new();
    for c in graph.callables.values().filter(|c| c.language == "java") {
        by_qn
            .entry(c.qualified_name.as_str())
            .or_default()
            .push((c.id, arity(&c.signature_hint)));
    }
    let resolver = ResolverId::new("lombok-delegate");
    let mut out = Vec::new();
    for (c, target) in delegates {
        let want = arity(&c.signature_hint);
        let Some(cands) = by_qn.get(target) else {
            continue;
        };
        let same: Vec<CallableId> = cands
            .iter()
            .filter(|(id, a)| *id != c.id && (want.is_none() || *a == want))
            .map(|(id, _)| *id)
            .collect();
        let confidence = if same.len() == 1 {
            Confidence::High
        } else {
            Confidence::Medium
        };
        // Several members of one qualified name: one class's overloads
        // the arity does not narrow, or copies of the class.
        let uncertain = (confidence != Confidence::High).then(|| {
            let file = |id: &CallableId| graph.callables.get(id).map(|n| n.file);
            if same.iter().all(|id| file(id) == file(&same[0])) {
                Uncertainty::Overloads
            } else {
                Uncertainty::Candidates
            }
        });
        for dst in same {
            out.push(CallEdge {
                src: c.id,
                dst,
                site_line: c.start_line,
                site_byte: c.start_byte,
                confidence,
                via: Via::Direct,
                resolver: resolver.clone(),
                weight: 1,
                uncertain,
                removed: false,
            });
        }
    }
    out
}
