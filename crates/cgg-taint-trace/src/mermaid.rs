//! Reading a mermaid diagram cgg wrote back into a traceable graph.
//!
//! A diagram carries qualified names and arrows, never spans or call
//! sites. The tree is reanalyzed for those, and only the reanalysis's
//! edges the diagram draws are kept.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use cgg_core::graph::Graph;
use cgg_core::ids::CallableId;
use cgg_format::mermaid::mermaid_escape;

use crate::{GraphFormat, LoadedGraph};

/// The most unmatched arrows a note names before it only counts them.
const NAMED_UNMATCHED: usize = 5;

pub(crate) fn looks_like_mermaid(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        l.starts_with("flowchart ") || l.starts_with("graph ")
    })
}

#[derive(Debug, Default)]
struct Diagram {
    /// Node id -> label with any trailing `⟨…⟩` tag removed, still escaped
    /// as mermaid wrote it.
    nodes: HashMap<String, String>,
    arrows: Vec<Arrow>,
    rolled_up: bool,
}

#[derive(Debug)]
struct Arrow {
    src: String,
    dst: String,
    /// The call lines a `--locations` label lists (any file); empty when
    /// the arrow carries none.
    lines: Vec<u32>,
}

fn parse(text: &str) -> Diagram {
    let mut d = Diagram::default();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with("%%") || line.starts_with("classDef") {
            continue;
        }
        if let Some((src, rest)) = line.split_once(" -->") {
            let (label, dst) = match rest.strip_prefix('|') {
                Some(r) => match r.rfind("| ") {
                    Some(i) => (&r[..i], r[i + 2..].trim()),
                    None => continue,
                },
                None => ("", rest.trim()),
            };
            let kind = label.trim_start_matches(['"', '?', ' ']);
            if kind == "removed" || kind.starts_with("removed ") {
                continue;
            }
            d.arrows.push(Arrow {
                src: src.trim().to_string(),
                dst: dst.to_string(),
                lines: site_lines(label),
            });
            continue;
        }
        if let Some(open) = line.find("[\"")
            && line.ends_with("\"]")
            && open > 0
            && line.len() >= open + 4
        {
            let id = line[..open].trim().to_string();
            let mut label = &line[open + 2..line.len() - 2];
            if let Some(i) = label.find(" ⟨") {
                let tag = &label[i..];
                // Deleted by the `--since` diff: not in the tree to trace.
                // Its arrows are labelled `removed`.
                if tag.ends_with("deleted⟩") && !tag.contains(" fn") {
                    continue;
                }
                if tag.contains(" fn") || tag.contains("framework entries") {
                    d.rolled_up = true;
                }
                label = &label[..i];
            }
            d.nodes.insert(id, label.to_string());
        }
    }
    d
}

/// Line numbers of `path:1,9 other:3` tokens in an arrow label.
fn site_lines(label: &str) -> Vec<u32> {
    let body = label.trim_matches('"');
    let mut out = Vec::new();
    for token in body.split_whitespace() {
        let Some((path, nums)) = token.rsplit_once(':') else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let parsed: Option<Vec<u32>> = nums.split(',').map(|n| n.parse().ok()).collect();
        if let Some(ns) = parsed {
            out.extend(ns);
        }
    }
    out
}

pub(crate) fn load(text: &str, root: &Path, jobs: usize) -> Result<LoadedGraph> {
    let diagram = parse(text);
    if diagram.rolled_up {
        bail!("the diagram is rolled up (--rollup): its nodes are groups, not functions");
    }
    if diagram.arrows.is_empty() {
        bail!("the mermaid diagram has no arrows to trace");
    }
    let outcome = cgg::analyze(&cgg::RunOptions {
        lang: vec!["python".into(), "javascript".into(), "typescript".into()],
        dynamic_dispatch: true,
        reference_edges: true,
        module_scope_calls: true,
        jobs,
        ..cgg::RunOptions::new(vec![root.to_path_buf()])
    })
    .with_context(|| {
        format!(
            "reanalyzing {} for the diagram's call sites",
            root.display()
        )
    })?;
    let mut graph: Graph = outcome.graph;
    // cgg names files as it walked them, `root` included; the tracer
    // reads them back relative to `root`.
    for f in graph.files.values_mut() {
        if let Ok(rel) = f.path.strip_prefix(root) {
            f.path = rel.to_path_buf();
        }
    }

    let mut by_label: HashMap<String, Vec<CallableId>> = HashMap::new();
    for (id, c) in &graph.callables {
        by_label
            .entry(mermaid_escape(&c.qualified_name))
            .or_default()
            .push(*id);
    }
    // A repeated name carries the path tail (and line) that tells its
    // node apart: `main @ cmd/gen/main.go`.
    let ids = |node: &str| -> Vec<CallableId> {
        let Some(label) = diagram.nodes.get(node) else {
            return Vec::new();
        };
        if let Some(found) = by_label.get(label) {
            return found.clone();
        }
        let (name, Some((tail, line))) = cgg_format::labels::split_location(label) else {
            return Vec::new();
        };
        by_label
            .get(name)
            .map(|cands| {
                cands
                    .iter()
                    .copied()
                    .filter(|id| {
                        let c = &graph.callables[id];
                        graph.files.get(&c.file).is_some_and(|f| {
                            cgg_format::labels::path_ends_with(
                                &f.path.to_string_lossy(),
                                tail,
                            )
                        }) && line.is_none_or(|l| c.start_line == l)
                    })
                    .collect()
            })
            .unwrap_or_default()
    };

    let mut keep: HashSet<usize> = HashSet::new();
    let mut unmatched: Vec<String> = Vec::new();
    let mut by_pair: HashMap<(CallableId, CallableId), Vec<usize>> = HashMap::new();
    for (i, e) in graph.edges.iter().enumerate() {
        by_pair.entry((e.src, e.dst)).or_default().push(i);
    }
    for arrow in &diagram.arrows {
        let mut hit = false;
        for s in ids(&arrow.src) {
            for t in ids(&arrow.dst) {
                for &i in by_pair.get(&(s, t)).map(Vec::as_slice).unwrap_or(&[]) {
                    let e = &graph.edges[i];
                    if arrow.lines.is_empty() || arrow.lines.contains(&e.site_line) {
                        keep.insert(i);
                        hit = true;
                    }
                }
            }
        }
        if !hit {
            let name =
                |n: &str| diagram.nodes.get(n).cloned().unwrap_or_else(|| n.into());
            unmatched.push(format!("{} -> {}", name(&arrow.src), name(&arrow.dst)));
        }
    }

    let total = diagram.arrows.len();
    let mut notes = vec![format!(
        "mermaid: {} of {total} arrow(s) matched call sites in a reanalysis of {}",
        total - unmatched.len(),
        root.display()
    )];
    if !unmatched.is_empty() {
        let shown: Vec<&str> = unmatched
            .iter()
            .take(NAMED_UNMATCHED)
            .map(String::as_str)
            .collect();
        notes.push(format!(
            "mermaid: {} arrow(s) matched nothing (not Python, JavaScript or \
             TypeScript, or the tree changed since the diagram was drawn): {}{}",
            unmatched.len(),
            shown.join("; "),
            if unmatched.len() > NAMED_UNMATCHED {
                "; …"
            } else {
                ""
            }
        ));
    }
    let edges = std::mem::take(&mut graph.edges);
    graph.edges = edges
        .into_iter()
        .enumerate()
        .filter_map(|(i, e)| keep.contains(&i).then_some(e))
        .collect();
    Ok(LoadedGraph {
        graph,
        format: GraphFormat::Mermaid,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_nodes_arrows_and_locations() {
        let d = parse(
            "%% cgg: note\nflowchart LR\n  N0[\"views.run_query\"]\n  \
             N3[\"&lt;framework-entry&gt;::network::flask::route('/x') ⟨framework entry callback⟩\"]\n  \
             N1 -->|\"? ./app/views.py:13,15 b.py:2\"| N0\n  N2 --> N1\n  N3 -->|entry| N2\n",
        );
        assert_eq!(d.nodes["N0"], "views.run_query");
        assert_eq!(
            d.nodes["N3"],
            "&lt;framework-entry&gt;::network::flask::route('/x')"
        );
        assert_eq!(d.arrows.len(), 3);
        assert_eq!(d.arrows[0].lines, vec![13, 15, 2]);
        assert!(d.arrows[1].lines.is_empty());
        assert!(d.arrows[2].lines.is_empty());
        assert!(!d.rolled_up);
    }

    #[test]
    fn what_a_since_diff_deleted_is_not_read() {
        let d = parse(
            "flowchart LR\n  N0[\"a.f\"]\n  N1[\"a.g ⟨deleted⟩\"]\n  \
             N2[\"x ⟨framework entry callback, deleted⟩\"]\n  classDef deleted x;\n  \
             class N1,N2 deleted;\n  N0 -->|removed| N1\n  N0 -->|?removed 2x| N1\n  \
             N2 -->|\"removed entry a.py:3\"| N1\n  N0 -->|\"removed.py:3\"| N0\n",
        );
        assert_eq!(d.nodes.keys().collect::<Vec<_>>(), ["N0"]);
        assert_eq!(d.arrows.len(), 1, "{:?}", d.arrows);
    }

    #[test]
    fn a_rolled_up_diagram_is_refused() {
        let d = parse("flowchart LR\n  G0[\"app/views.py ⟨3 fns, 2 internal⟩\"]\n");
        assert!(d.rolled_up);
    }
}
