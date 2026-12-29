//! Mermaid (flowchart) formatter.
//!
//! One flat `flowchart LR`: a node per callable (or rolled-up group),
//! labelled with its qualified name and a `⟨…⟩` tag for synthesized,
//! grouped, unreferenced or deleted nodes; a name that repeats in the document is
//! followed by ` @ ` and the path tail that tells it apart
//! ([`crate::labels`]). One arrow per caller, callee and `via` kind, its
//! label carrying the call count (`Nx`), the `via` tag (after `removed` for
//! a call a `--since` diff removed), the `?` mark of an arrow with no `high` call, and under `--locations` the call sites.
//! The caveats the document needs ride at its head as `%%` comments
//! ([`crate::notices`]). Labels are escaped for mermaid
//! ([`mermaid_escape`]); comments are not rendered and are written raw.

use std::io;

use cgg_core::Graph;
use cgg_core::frameworks::TrustKind;
use cgg_core::graph::{CallEdge, CallableNode, Confidence, Via};
use cgg_core::ids::CallableId;

use crate::locations::SiteList;
use crate::node_ids::{NodeIds, NodeNamer};
use crate::{GraphFormatter, OutputFormat};

/// Leads the label of an arrow none of whose call sites resolved at
/// `high` confidence (see `render`). One character, one token, and it
/// never appears in a `high` arrow, so `|?` is a reliable test for it.
pub const CONFIDENCE_MARK: &str = "?";

/// An arrow of the diagram: the call sites with one caller, one callee and
/// one tag.
type ArrowKey = (CallableId, CallableId, &'static str);

/// The tag of an edge's arrow: its kind, led by `removed` for a call the
/// `--since` diff removed.
fn edge_tag(e: &CallEdge) -> &'static str {
    let tag = via_tag(&e.via);
    if e.removed {
        crate::removed_tag(tag)
    } else {
        tag
    }
}

/// Short label prefix distinguishing an edge's `via` kind in the
/// mermaid label slot (mermaid has no native per-edge styling). Direct
/// edges get no tag so the common case stays clean for agents reading
/// the graph. Over-approximated edges (`dyn`, `ref`), exit-node edges
/// (`ext`, `std`) and entry-node edges (`entry`) are tagged so consumers
/// can filter them.
fn via_tag(via: &Via) -> &'static str {
    match via {
        Via::Direct => "",
        Via::Dynamic => "dyn",
        Via::Reference => "ref",
        Via::Property => "prop",
        Via::External => "ext",
        Via::Stdlib => "std",
        Via::Ffi(_) => "ffi",
        Via::Descriptor(_) => "desc",
        Via::Dispatch(_) => "dispatch",
        Via::FrameworkEntry(_) => "entry",
    }
}

/// Mermaid node ids are numbered (`N0`, `N1`, …) rather than carrying
/// the graph's base36 content hash, because the id is repeated on every
/// edge and this format is read by agents in a context window. See
/// [`crate::node_ids`] for the measurement and for why the qualified
/// name is not the alternative it looks like. `--node-ids hash` restores
/// the hashed form for anyone correlating a diagram against the JSON.
#[derive(Debug)]
pub struct MermaidFormatter {
    node_ids: NodeIds,
    /// Print each call's file and line. Off by default so an ordinary
    /// diagram is byte-identical to one from before the flag existed.
    locations: bool,
}

impl Default for MermaidFormatter {
    fn default() -> Self {
        Self::new()
    }
}

impl MermaidFormatter {
    pub fn new() -> Self {
        Self {
            node_ids: OutputFormat::Mermaid.default_node_ids(),
            locations: false,
        }
    }

    pub fn with_node_ids(node_ids: NodeIds) -> Self {
        Self {
            node_ids,
            locations: false,
        }
    }

    pub fn with_locations(mut self, locations: bool) -> Self {
        self.locations = locations;
        self
    }
}

impl GraphFormatter for MermaidFormatter {
    fn format(&self) -> OutputFormat {
        OutputFormat::Mermaid
    }

    fn render(&self, graph: &Graph, out: &mut dyn io::Write) -> io::Result<()> {
        // The caveats ride in comments, because this block gets pasted
        // into places its stderr does not follow (`notices`).
        for notice in crate::notices::notices(graph, false) {
            for line in notice {
                writeln!(out, "%% {line}")?;
            }
        }
        writeln!(out, "flowchart LR")?;

        // Nodes. Mermaid ids need to be word-safe, so the id is never
        // the qualified name — it is `N<ordinal>` by default, or
        // `C<base36 hash>` under `--node-ids hash`. Either way the
        // qualified name is the display label.
        let namer = NodeNamer::new(graph, self.node_ids, "C", "N");
        // A rolled-up test harness is one node standing for every case it
        // runs, so its tag counts the cases (its folded entry edges), not
        // its one member. Only read when the graph is rolled up.
        let mut harness_cases: std::collections::HashMap<CallableId, u32> =
            std::collections::HashMap::new();
        if graph
            .callables
            .values()
            .any(|n| n.rollup.is_some() && n.framework_entry == Some(TrustKind::Test))
        {
            for e in &graph.edges {
                if matches!(e.via, Via::FrameworkEntry(_)) {
                    *harness_cases.entry(e.src).or_default() += e.weight;
                }
            }
        }
        let locations = crate::labels::disambiguating_locations(graph);
        for (id, node) in &graph.callables {
            let label = match locations.get(id) {
                Some(loc) => mermaid_escape(&format!(
                    "{}{}{loc}",
                    node.qualified_name,
                    crate::labels::LOCATION_SEPARATOR
                )),
                None => mermaid_escape(&node.qualified_name),
            };
            // The tag is part of the label rather than only a style, so
            // it survives renderers that drop classDef and readers who
            // only see the text.
            // Entry nodes get the verbose tag deliberately. The reader
            // already has the `<framework-entry>` prefix and the
            // `|entry|` edge label; a third independent signal is
            // proportionate to a node minted from an inference rather
            // than from an observed call site.
            // A group node's member count goes in the label, not only in
            // the JSON: the whole point of a rolled-up diagram is that one
            // box stands for many functions, and a reader who only ever
            // sees the mermaid has no other way to learn how many.
            let rollup_tag = node.rollup.as_ref().map(|r| {
                // An entry group folds routes, not functions, and saying
                // "412 fns" of a `<framework-entry>` node would describe
                // the handlers rather than the entries — the count is of
                // the boundary crossings, and the reader needs to know
                // the node is still an inferred one.
                if node.framework_entry == Some(TrustKind::Test) {
                    let n = harness_cases.get(id).copied().unwrap_or(0);
                    let noun = if n == 1 { "case" } else { "cases" };
                    return format!(" ⟨test harness, {n} {noun} — INFERRED⟩");
                }
                if node.framework_entry.is_some() {
                    let noun = if r.members == 1 { "entry" } else { "entries" };
                    return format!(" ⟨{} framework {noun} — INFERRED⟩", r.members);
                }
                let unref = if r.unreferenced_members == r.members && r.members > 0 {
                    ", all unreferenced"
                } else {
                    ""
                };
                let gone = match r.deleted_members {
                    0 => String::new(),
                    n if n == r.members => ", all deleted".into(),
                    n => format!(", {n} deleted"),
                };
                let noun = if r.members == 1 { "fn" } else { "fns" };
                match r.internal_calls {
                    0 => format!(" ⟨{} {noun}{unref}{gone}⟩", r.members),
                    n => {
                        format!(" ⟨{} {noun}, {n} internal{unref}{gone}⟩", r.members)
                    }
                }
            });
            let tag: &str = if let Some(t) = rollup_tag.as_deref() {
                t
            } else if node.deleted {
                if node.framework_entry.is_some() {
                    " ⟨framework entry callback, deleted⟩"
                } else {
                    " ⟨deleted⟩"
                }
            } else if node.framework_entry.is_some() {
                " ⟨framework entry callback⟩"
            } else if node.unreferenced.is_some() {
                " ⟨unreferenced⟩"
            } else {
                ""
            };
            writeln!(out, "  {}[\"{label}{tag}\"]", namer.name(*id))?;
        }
        let mut style = |class: &str, look: &str, marked: Vec<String>| {
            if marked.is_empty() {
                return Ok(());
            }
            writeln!(out, "  classDef {class} {look};")?;
            for chunk in marked.chunks(32) {
                writeln!(out, "  class {} {class};", chunk.join(","))?;
            }
            Ok::<(), io::Error>(())
        };
        let marked = |is: &dyn Fn(&CallableNode) -> bool| -> Vec<String> {
            graph
                .callables
                .iter()
                .filter(|(_, n)| is(n))
                .map(|(id, _)| namer.name(*id))
                .collect()
        };
        style(
            "unreferenced",
            "stroke-dasharray: 4 3",
            marked(&|n| n.unreferenced.is_some()),
        )?;
        style(
            "deleted",
            "stroke:#c00,stroke-dasharray: 4 3",
            marked(&|n| n.deleted),
        )?;

        // Edges. The internal graph keeps one edge per call site (per
        // distinct `site_byte`), which makes JSON/GraphML faithful to
        // call frequency. For mermaid that produces visually-stacked
        // arrows; collapse identical `(src, dst)` pairs into a single
        // arrow and surface the multiplicity as a `|Nx|` edge label
        // when N > 1. First-occurrence order is preserved so output is
        // deterministic and diff-friendly.
        // Collapse identical (src, dst, via-kind) triples. Distinct via
        // kinds between the same pair stay separate, labeled rows so a
        // direct call and a dynamic-dispatch fan-out don't merge.
        // Keys stay `Copy` (`CallableId` is a newtype over `u64`) and the
        // base36 token is rendered only at write time. Keying on the
        // rendered `String` instead costs two allocations per edge plus
        // two more per lookup, on graphs that reach millions of edges.
        let mut order: Vec<ArrowKey> = Vec::new();
        let mut counts: std::collections::HashMap<ArrowKey, u32> =
            std::collections::HashMap::new();
        // `HashMap::new` does not allocate. Entries are inserted only
        // when `--locations` is on, so the default diagram pays nothing.
        let mut sites: std::collections::HashMap<ArrowKey, SiteList> =
            std::collections::HashMap::new();
        // An arrow stands for every call site it collapsed, so it is as
        // certain as its best site: one `high` site settles that the call
        // happens. Holds the arrows with no `high` site. Arrows whose tag
        // already says they are not a resolved call are exempt, so the
        // mark is never a constant: a framework entry and a dispatch
        // fan-out edge are minted at `low` every time, and an exit node
        // (`ext`/`std`) is a leaf standing for code outside the tree.
        let mut unsure: std::collections::HashSet<ArrowKey> =
            std::collections::HashSet::new();
        for edge in &graph.edges {
            let key = (edge.src, edge.dst, edge_tag(edge));
            // `weight`, not `1`: an ordinary edge stands for one call
            // site and carries weight 1, so this is unchanged for every
            // graph that was not rolled up — but a folded edge already
            // knows how many call sites it represents, and counting it as
            // one would throw that away exactly where it matters most.
            let entry = counts.entry(key).or_insert(0);
            let first = *entry == 0;
            *entry += edge.weight;
            if first {
                order.push(key);
                if edge.confidence != Confidence::High
                    && !matches!(
                        edge.via,
                        Via::FrameworkEntry(_)
                            | Via::Dynamic
                            | Via::External
                            | Via::Stdlib
                    )
                {
                    unsure.insert(key);
                }
            } else if edge.confidence == Confidence::High {
                unsure.remove(&key);
            }
            if self.locations {
                sites.entry(key).or_default().observe(graph, edge);
            }
        }
        for (src, dst, tag) in order {
            let n = counts[&(src, dst, tag)];
            // `?` leads the label of an arrow with no `high` call site.
            // High is the unmarked default, so a trusted edge costs no
            // tokens; the marker sits inside `|…|` so `-->` stays the one
            // arrow token every consumer matches on.
            let mark = if unsure.contains(&(src, dst, tag)) {
                CONFIDENCE_MARK
            } else {
                ""
            };
            // A complete site list replaces the count: the lines are the
            // detail `Nx` was standing in for. An incomplete list (a
            // rolled-up edge, a synthetic caller) keeps `Nx`.
            let located = self
                .locations
                .then(|| sites.get(&(src, dst, tag)).and_then(SiteList::label))
                .flatten();
            let label = if let Some(loc) = located {
                let body = if tag.is_empty() {
                    format!("{mark}{loc}")
                } else {
                    format!("{mark}{tag} {loc}")
                };
                mermaid_edge_label(&body)
            } else {
                match (tag.is_empty(), n > 1) {
                    (true, false) if mark.is_empty() => String::new(),
                    (true, false) => format!("|{mark}|"),
                    (true, true) => format!("|{mark}{n}x|"),
                    (false, false) => format!("|{mark}{tag}|"),
                    (false, true) => format!("|{mark}{tag} {n}x|"),
                }
            };
            let (src, dst) = (namer.name(src), namer.name(dst));
            if label.is_empty() {
                writeln!(out, "  {src} --> {dst}")?;
            } else {
                writeln!(out, "  {src} -->{label} {dst}")?;
            }
        }

        if graph.callables.is_empty() {
            // Mermaid needs at least one node to render anything — emit
            // a structured placeholder so the file is still valid.
            writeln!(out, "  Empty[\"no callables\"]")?;
        }

        Ok(())
    }
}

/// Escape a label for a quoted mermaid slot (`["..."]` or `|"..."|`).
///
/// Every rule here was checked by rendering with mermaid-cli:
///
/// - `"` would close the quote, and mermaid has no escape for it inside
///   one, so it becomes `'`.
/// - `<` and `>` are read as HTML (`lt<gt>` renders as `lt`).
/// - `&` before a letter, digit or `#` can start an HTML entity, which
///   the renderer decodes even without its `;` (`amp&amp.py` renders as
///   `amp&.py`), so it becomes `&amp;`. `& ` and `&'` are left alone.
/// - A line break becomes a space. Mermaid renders one inside quotes,
///   but a label spanning lines splits a statement across lines, and
///   agents and tools read mermaid a line at a time (`grep -- '-->'`).
///   Some extracted names carry one: a C prototype's wrapped parameter
///   list, a Clojure form.
/// - `#name;` and `#123;` are mermaid entity codes, decoded before
///   display (`x#quot;y` renders as `x"y`). The `#` is written as `#35;`,
///   which decodes back to a literal `#`. A `#` that does not start one
///   (`C#`, `Foo#bar`) is left alone, so ordinary labels keep their bytes.
/// - A leading backtick turns the label into a markdown string. When
///   that string is not well formed — F#'s ``` ``double ticks`` ```, an
///   unclosed tick — mermaid rejects the **whole diagram**; when it is,
///   the ticks vanish. It is written as `#96;`.
///
/// `|`, `\`, `::` and the rest need nothing inside quotes, and escaping
/// them anyway shows the escape to the reader.
pub fn mermaid_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for (i, c) in s.char_indices() {
        match c {
            '"' => out.push('\''),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '&' if s[i + 1..]
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'#') =>
            {
                out.push_str("&amp;")
            }
            '\n' | '\r' => out.push(' '),
            '#' if starts_entity(&s[i + 1..]) => out.push_str("#35;"),
            '`' if i == 0 => out.push_str("#96;"),
            c => out.push(c),
        }
    }
    out
}

/// Whether `rest` (what follows a `#`) completes a mermaid entity code:
/// one or more word characters, then `;`.
fn starts_entity(rest: &str) -> bool {
    let word = rest
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
        .count();
    word > 0 && rest.as_bytes().get(word) == Some(&b';')
}

/// A location label, quoted so a path with a space survives the `|…|`
/// slot, and escaped like a node label.
fn mermaid_edge_label(body: &str) -> String {
    format!("|\"{}\"|", mermaid_escape(body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{
        graph::{
            CallEdge, CallableKind, CallableNode, Confidence, FileRecord, Graph, Via,
        },
        ids::{CallableId, FileId, ResolverId},
    };
    use std::path::PathBuf;

    fn mk_graph() -> Graph {
        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("t.rs"),
            language: "rust".into(),
            detected_via: "extension:.rs".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 1,
            parse_ms: 0.1,
            parse_status: "ok".into(),
            ..Default::default()
        });
        let a = g.add_callable(CallableNode {
            id: CallableId::new(0),
            qualified_name: "crate::a".into(),
            simple_name: "a".into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 1,
            start_byte: 0,
            end_byte: 10,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: Vec::new(),
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        let b = g.add_callable(CallableNode {
            id: CallableId::new(1),
            qualified_name: "crate::b".into(),
            simple_name: "b".into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 2,
            end_line: 2,
            start_byte: 10,
            end_byte: 20,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: Vec::new(),
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        g.add_edge(CallEdge {
            src: a,
            dst: b,
            site_line: 1,
            site_byte: 5,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        g
    }

    #[test]
    fn renders_nodes_and_edge() {
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .render(&mk_graph(), &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.starts_with("flowchart LR\n"));
        assert!(s.contains("N0[\"crate::a\"]"));
        assert!(s.contains("N1[\"crate::b\"]"));
        assert!(s.contains("N0 --> N1"));
    }

    #[test]
    fn hash_scheme_restores_the_base36_ids() {
        let mut buf = Vec::new();
        MermaidFormatter::with_node_ids(NodeIds::Hash)
            .render(&mk_graph(), &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("C0[\"crate::a\"]"), "got:\n{s}");
        assert!(s.contains("C1[\"crate::b\"]"), "got:\n{s}");
        assert!(s.contains("C0 --> C1"), "got:\n{s}");
        assert!(!s.contains("N0"), "got:\n{s}");
    }

    /// The reason node ids are numbered rather than replaced by the
    /// qualified name. Two callables can share a qualified name —
    /// overloads, same-named helpers in different files — and on cgg's
    /// own tree 41 of 2,202 callables do. Numbering keeps them apart;
    /// naming would merge them and silently reroute their edges.
    #[test]
    fn callables_sharing_a_qualified_name_get_distinct_ids() {
        let mut g = mk_graph();
        // Give `b` the same qualified name as `a`, then add an edge that
        // only the second one receives.
        g.callables
            .get_mut(&CallableId::new(1))
            .unwrap()
            .qualified_name = "crate::a".into();
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // Two nodes, each label telling its node apart (same file, so
        // by line), and the edge still runs between them rather than
        // becoming a self-loop on a merged node.
        assert!(s.contains("N0[\"crate::a @ t.rs:1\"]"), "got:\n{s}");
        assert!(s.contains("N1[\"crate::a @ t.rs:2\"]"), "got:\n{s}");
        assert!(s.contains("N0 --> N1"), "got:\n{s}");
    }

    /// Numbering is by position in the graph, which is the order the
    /// nodes are declared in — so the id of the n-th declaration is `n`,
    /// with no gaps, whatever the underlying hashes are.
    #[test]
    fn numbering_follows_declaration_order() {
        let mut g = Graph::new();
        for i in 0..4u32 {
            // Non-sequential hashes, to prove the ordinal is positional
            // and not just the raw id in disguise.
            let id = CallableId::new_u64(9_000_000 + u64::from(i) * 7_919);
            g.add_callable(CallableNode {
                id,
                qualified_name: format!("crate::f{i}"),
                simple_name: format!("f{i}"),
                kind: CallableKind::Function,
                language: "rust".into(),
                file: FileId::new(0),
                ..Default::default()
            });
        }
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        for i in 0..4 {
            assert!(s.contains(&format!("N{i}[\"crate::f{i}\"]")), "got:\n{s}");
        }
    }

    #[test]
    fn empty_graph_is_still_valid() {
        let g = Graph::new();
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("flowchart LR"));
        assert!(s.contains("no callables"));
    }

    #[test]
    fn angle_brackets_escaped() {
        let mut g = mk_graph();
        g.callables
            .get_mut(&CallableId::new(0))
            .unwrap()
            .qualified_name = "crate::<A as B>::m".into();
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("&lt;A as B&gt;"));
        assert!(!s.contains("<A"));
    }

    fn edge_with(confidence: Confidence, via: Via, byte: u32) -> CallEdge {
        CallEdge {
            src: CallableId::new(0),
            dst: CallableId::new(1),
            site_line: 1,
            site_byte: byte,
            confidence,
            via,
            resolver: ResolverId::new("cross-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        }
    }

    fn render_edges(edges: Vec<CallEdge>) -> String {
        let mut g = mk_graph();
        g.edges.clear();
        for e in edges {
            g.add_edge(e);
        }
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        String::from_utf8(buf).unwrap()
    }

    #[test]
    fn a_high_edge_carries_no_confidence_mark() {
        let s = render_edges(vec![edge_with(Confidence::High, Via::Direct, 1)]);
        assert!(s.contains("N0 --> N1"), "got:\n{s}");
        assert!(!s.contains('?'), "got:\n{s}");
    }

    #[test]
    fn medium_and_low_edges_lead_their_label_with_the_mark() {
        let s = render_edges(vec![edge_with(Confidence::Medium, Via::Direct, 1)]);
        assert!(s.contains("N0 -->|?| N1"), "got:\n{s}");
        let s = render_edges(vec![
            edge_with(Confidence::Low, Via::Direct, 1),
            edge_with(Confidence::Medium, Via::Direct, 2),
        ]);
        assert!(s.contains("N0 -->|?2x| N1"), "got:\n{s}");
        let s = render_edges(vec![edge_with(Confidence::Medium, Via::Reference, 1)]);
        assert!(s.contains("N0 -->|?ref| N1"), "got:\n{s}");
    }

    #[test]
    fn arrows_whose_tag_already_says_unresolved_are_never_marked() {
        // Dispatch fan-out and framework entries are minted at `low`
        // every time, and exit nodes stand for code outside the tree: a
        // mark on them would be constant, so it would carry nothing.
        for (via, tag) in [
            (Via::Dynamic, "dyn"),
            (Via::External, "ext"),
            (Via::Stdlib, "std"),
            (Via::FrameworkEntry("flask".into()), "entry"),
        ] {
            let s = render_edges(vec![edge_with(Confidence::Low, via, 1)]);
            assert!(s.contains(&format!("N0 -->|{tag}| N1")), "got:\n{s}");
            assert!(!s.contains('?'), "got:\n{s}");
        }
    }

    #[test]
    fn one_high_site_makes_the_collapsed_arrow_unmarked() {
        // Order must not matter: the high site may come first or last.
        for edges in [
            vec![
                edge_with(Confidence::Medium, Via::Direct, 1),
                edge_with(Confidence::High, Via::Direct, 2),
            ],
            vec![
                edge_with(Confidence::High, Via::Direct, 1),
                edge_with(Confidence::Medium, Via::Direct, 2),
            ],
        ] {
            let s = render_edges(edges);
            assert!(s.contains("N0 -->|2x| N1"), "got:\n{s}");
            assert!(!s.contains('?'), "got:\n{s}");
        }
    }

    #[test]
    fn parallel_edges_collapse_with_count_label() {
        // Three call sites from a -> b at distinct byte positions.
        // The graph keeps three CallEdge entries; the renderer must
        // collapse them into a single arrow with a `|3x|` label.
        let mut g = mk_graph();
        for site in [11_u32, 22, 33] {
            g.add_edge(CallEdge {
                src: CallableId::new(0),
                dst: CallableId::new(1),
                site_line: 1,
                site_byte: site,
                confidence: Confidence::High,
                via: Via::Direct,
                resolver: ResolverId::new("intra-file"),
                weight: 1,
                uncertain: None,
                removed: false,
            });
        }
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // The original edge from mk_graph + 3 new ones = 4 total.
        assert!(s.contains("N0 -->|4x| N1"), "got:\n{s}");
        // Exactly one rendered arrow line for this pair.
        let arrows = s
            .lines()
            .filter(|l| l.contains("--> ") || l.contains("-->|"))
            .count();
        assert_eq!(arrows, 1, "got:\n{s}");
        // The bare-arrow form must not appear when a label is required.
        assert!(!s.contains("N0 --> N1"), "got:\n{s}");
    }

    #[test]
    fn locations_list_every_site_on_the_one_arrow() {
        let mut g = mk_graph();
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: CallableId::new(1),
            site_line: 9,
            site_byte: 40,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .with_locations(true)
            .render(&g, &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        // mk_graph's edge is line 1; the one added here is line 9.
        assert!(
            s.contains(r#"N0 -->|"t.rs:1,9"| N1"#),
            "want both lines on one arrow:\n{s}"
        );
        assert!(
            !s.contains("|2x|"),
            "the count must not stand in for the lines:\n{s}"
        );
    }

    #[test]
    fn locations_keep_the_count_when_there_is_no_single_site() {
        let mut g = mk_graph();
        g.edges.clear();
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: CallableId::new(1),
            site_line: 0,
            site_byte: 0,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 4,
            uncertain: None,
            removed: false,
        });
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .with_locations(true)
            .render(&g, &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("N0 -->|4x| N1"), "got:\n{s}");
        assert!(!s.contains("t.rs:"), "an aggregate edge has no line:\n{s}");
    }

    #[test]
    fn locations_skip_a_synthetic_caller() {
        let mut g = mk_graph();
        g.callables.get_mut(&CallableId::new(0)).unwrap().synthetic = true;
        g.edges.clear();
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: CallableId::new(1),
            site_line: 7,
            site_byte: 1,
            confidence: Confidence::Low,
            via: Via::FrameworkEntry("flask".into()),
            resolver: ResolverId::new("framework-entry"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .with_locations(true)
            .render(&g, &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("N0 -->|entry| N1"), "got:\n{s}");
        assert!(!s.contains("t.rs:"), "got:\n{s}");
    }

    /// Each case was rendered with mermaid-cli before and after: the
    /// right-hand side is what displays as the left-hand side.
    #[test]
    fn labels_escape_what_mermaid_would_misread() {
        let cases = [
            // Inside quotes `|` and `\` need nothing; escaping them
            // showed the escape (`p\|q`, `back\\slash`).
            ("./p|q.py:2", "./p|q.py:2"),
            (r"./back\slash.py:2", r"./back\slash.py:2"),
            // Read as HTML: `lt<gt>` displayed as `lt`.
            ("lt<gt>", "lt&lt;gt&gt;"),
            // Entities decode even without `;`: `amp&amp.py` showed `amp&.py`.
            ("amp&amp.py", "amp&amp;amp.py"),
            ("&#35;", "&amp;#35;35;"),
            ("<&'a T as X>", "&lt;&'a T as X&gt;"),
            ("a & b", "a & b"),
            // No escape for `"` inside a quoted label.
            ("a\"b", "a'b"),
            // One statement per line.
            ("nl\nx\r", "nl x "),
            // Entity codes are decoded: `x#quot;y` displayed as `x"y`.
            ("x#quot;y", "x#35;quot;y"),
            ("x#35;y", "x#35;35;y"),
            // A `#` that starts no entity keeps its bytes.
            ("C#", "C#"),
            ("Foo#bar", "Foo#bar"),
            ("a#b c;", "a#b c;"),
            // A leading backtick makes a markdown string; F#'s double
            // ticks made mermaid reject the whole diagram.
            ("`does a thing`", "#96;does a thing`"),
            ("``does a thing``", "#96;`does a thing``"),
            ("T.`does a thing`", "T.`does a thing`"),
        ];
        for (raw, want) in cases {
            assert_eq!(mermaid_escape(raw), want, "escaping {raw:?}");
        }
        assert_eq!(mermaid_edge_label("./p|q.py:2"), r#"|"./p|q.py:2"|"#);
    }

    #[test]
    fn a_hostile_path_stays_on_one_edge_statement() {
        let mut g = mk_graph();
        g.files.get_mut(&FileId::new(0)).unwrap().path =
            PathBuf::from("dir/\"odd\"\n<name>|#quot;.rs");
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .with_locations(true)
            .render(&g, &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(
            s.contains(r#"N0 -->|"dir/'odd' &lt;name&gt;|#35;quot;.rs:1"| N1"#),
            "got:\n{s}"
        );
    }

    #[test]
    fn single_edge_renders_without_label() {
        // mk_graph emits one a->b edge — must NOT carry a count label.
        let mut buf = Vec::new();
        MermaidFormatter::new()
            .render(&mk_graph(), &mut buf)
            .unwrap();
        let s = String::from_utf8(buf).unwrap();
        assert!(s.contains("N0 --> N1"), "got:\n{s}");
        assert!(!s.contains("|1x|"), "got:\n{s}");
    }

    #[test]
    fn first_occurrence_order_preserved() {
        // Build edges in a deliberate non-sorted order; emitted arrows
        // must follow first-occurrence order so output is deterministic
        // and diffs cleanly.
        let mut g = mk_graph();
        let c = g.add_callable(CallableNode {
            id: CallableId::new(2),
            qualified_name: "crate::c".into(),
            simple_name: "c".into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 3,
            end_line: 3,
            start_byte: 20,
            end_byte: 30,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: Vec::new(),
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        });
        // Order: a->c first, then a second occurrence of a->b, then a->c again.
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: c,
            site_line: 2,
            site_byte: 100,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: CallableId::new(1),
            site_line: 3,
            site_byte: 200,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        g.add_edge(CallEdge {
            src: CallableId::new(0),
            dst: c,
            site_line: 4,
            site_byte: 300,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        let mut buf = Vec::new();
        MermaidFormatter::new().render(&g, &mut buf).unwrap();
        let s = String::from_utf8(buf).unwrap();
        // a->b was the very first edge from mk_graph(), so it must
        // render before a->c despite a->c being added before the second
        // a->b.
        let ab = s.find("N0 -->|2x| N1").expect("a->b arrow");
        let ac = s.find("N0 -->|2x| N2").expect("a->c arrow");
        assert!(ab < ac, "expected a->b before a->c in output:\n{s}");
    }
}
