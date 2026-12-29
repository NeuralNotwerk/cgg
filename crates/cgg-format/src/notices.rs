//! What a document has to say about itself.
//!
//! A diagram or a graph file is pasted, stored and read far from the
//! stderr of the run that wrote it, so the caveats that change how it must
//! be read travel inside it: mermaid writes them as `%%` comments, JSON as
//! the `notices` field. One list, so the two formats cannot drift apart —
//! a rolled-up JSON document once carried none of the warnings its mermaid
//! twin did. A notice names nothing the document does not itself carry
//! (the coverage table is on stderr and in the audit log, not here).

use cgg_core::Graph;

/// The notices `graph` needs, in order, each as the lines mermaid writes
/// after `%% `. JSON (`json`, which names an edge's count `weight`, not
/// `Nx`) joins each notice's lines with a space.
pub fn notices(graph: &Graph, json: bool) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    if graph
        .callables
        .values()
        .any(|n| n.framework_entry.is_some())
    {
        // An entry node asserts a caller that appears nowhere in the
        // source.
        out.push(vec![
            "cgg: <framework-entry> nodes are SYNTHESIZED. No call to them exists".into(),
            "in your source; they represent control entering from a framework.".into(),
            "BEST EFFORT — a framework cgg has no rules for gets no entry node, so a"
                .into(),
            "missing entry is not proof that nothing calls in.".into(),
        ]);
    }
    // A rolled-up graph is a well-formed graph of something that is not
    // what was analyzed, and nothing in its shape says so — the group keys
    // read as perfectly ordinary module paths.
    if let Some(meta) = graph.callables.values().find_map(|n| n.rollup.as_ref()) {
        // Counts describe the whole document, not only the folded part.
        let nodes = graph.callables.len();
        let members: usize = graph
            .callables
            .values()
            .map(|n| n.rollup.as_ref().map_or(1, |r| r.members as usize))
            .sum();
        out.push(vec![
            format!(
                "cgg: ROLLED UP to `{}` — {nodes} node(s) standing for {members} callable(s).",
                meta.level
            ),
            if json {
                "Each edge means at least one call between the two groups; `weight` is how".into()
            } else {
                "Each arrow means at least one call between the two groups; `Nx` is how".into()
            },
            "many call sites it stands for. This is not the full call graph.".into(),
        ]);
        if json {
            // The records name callables the groups replaced, so they are
            // not carried; their count is.
            out.last_mut().expect("just pushed").push(
                "`metrics` counts this rolled-up graph's nodes and edges; \
                 `metrics.before_rollup` those of the graph it folds. The \
                 unresolved call records are not listed; `metrics.unresolved_calls` \
                 counts them."
                    .into(),
            );
        }
    }
    if graph.callables.values().any(|n| n.deleted)
        || graph.edges.iter().any(|e| e.removed)
    {
        out.push(vec![
            if json {
                "cgg: nodes marked `deleted` and edges marked `removed` are NOT in the"
                    .into()
            } else {
                "cgg: nodes tagged `deleted` and arrows labelled `removed` are NOT in the"
                    .into()
            },
            "analyzed tree: they were in the base revision of `--since`, whose line"
                .into(),
            "numbers they carry.".into(),
        ]);
    }
    if graph.callables.values().any(|n| n.unreferenced.is_some()) {
        out.push(vec![
            "cgg: nodes tagged `unreferenced` are BEST-EFFORT findings —".into(),
            "cgg could not find a caller, which is not proof none exists.".into(),
        ]);
    }
    out
}
