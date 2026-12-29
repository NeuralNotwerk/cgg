// Pipeline helpers thread run state explicitly rather than through a
// context struct, which keeps each stage's inputs visible at the call
// site. The arity is the point, not an accident.
#![allow(clippy::too_many_arguments)]
//! Query engine — filter, N-hop neighborhood, and full-path enumeration.
//!
//! * `--filter PATTERN` selects seed nodes by regex or glob match on
//!   qualified names.
//! * `-n N` (N > 0) expands the seed set to all nodes within N hops.
//! * `-n 0` enumerates all entry-to-exit paths passing through seeds,
//!   capped by `--max-paths`.
//! * `--path-from` + `--path-to` resolve one directed witness path
//!   between two single callables with a deterministic BFS.
//! * No filter → full graph (no pruning).

use std::collections::{HashMap, HashSet, VecDeque};

use cgg_core::graph::{Confidence, Graph, SyntheticKind, Via};
use cgg_core::ids::CallableId;
use regex::Regex;

/// Deepest path `-n 0` enumeration will follow before treating the walk
/// as truncated. `dfs_paths` recurses one frame per edge on a path, so a
/// pathological call chain (each function calling the next, tens of
/// thousands deep) would otherwise overflow the stack and abort. This is
/// far above any real call depth and well within the analysis thread's
/// stack; hitting it sets the same `truncated` signal `--max-paths` does.
const MAX_PATH_DEPTH: u32 = 100_000;

/// What `-n 0` path enumeration did, beyond the graph it returned.
///
/// Truncation is the only interesting field and it exists because a
/// silently capped path set reads as a complete one: the caller asked
/// "every way this gets called" and got "the first 1000 ways", with no
/// way to tell the difference. `paths_emitted == max_paths` is not a
/// reliable substitute — a run can land exactly on the cap without
/// having dropped anything.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct QueryStats {
    /// `-n 0` stopped early because `--max-paths` was reached, so the
    /// returned graph omits paths that exist.
    pub paths_truncated: bool,
    /// Entry-to-exit paths through a seed that were kept.
    pub paths_emitted: u32,
}

/// What a `--path-from` / `--path-to` query found.
///
/// The weakest edge on the witness is carried because a path is only as
/// trustworthy as its least certain hop: reporting the shortest route
/// without it would present a chain of guesses as a chain of calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathStats {
    /// Whether `to` was reached from `from` at all.
    pub found: bool,
    /// Edges on the witness; `0` when `from` and `to` are the same
    /// callable.
    pub hops: u32,
    /// Weakest confidence on the witness; `None` for a zero-hop path.
    pub weakest: Option<Confidence>,
    /// The resolved `--path-from` callable.
    pub from: CallableId,
    /// The resolved `--path-to` callable.
    pub to: CallableId,
    /// How many callables share the `--path-from` qualified name.
    pub from_copies: u32,
    /// How many callables share the `--path-to` qualified name.
    pub to_copies: u32,
    /// With no path found: the hops of the one interface or trait
    /// dispatch edges (`--dynamic-dispatch`) would open, when they would.
    pub dispatch_hops: Option<u32>,
}

/// Apply filter + hop logic, returning a pruned graph and what the
/// query had to leave out.
///
/// Errors if any `--filter` pattern fails to compile.
pub fn apply_query(
    graph: &Graph,
    filters: &[String],
    hops: i32,
    max_paths: u32,
) -> Result<(Graph, QueryStats), String> {
    if filters.is_empty() {
        return Ok((graph.clone(), QueryStats::default()));
    }

    let seeds = find_seeds(graph, filters)?;
    if seeds.is_empty() {
        return Ok((Graph::new(), QueryStats::default()));
    }

    if hops == 0 {
        // Full-path mode: find all entry→exit paths through seeds.
        return Ok(paths_through(graph, &seeds, max_paths));
    }

    // N-hop neighborhood (hops > 0, or -1 which we treat as "seeds only
    // with all their direct edges" — but per spec -1 means full graph
    // which is handled above by the empty-filter check).
    let depth = if hops < 0 { 1 } else { hops as u32 };
    Ok((neighborhood(graph, &seeds, depth), QueryStats::default()))
}

/// Resolve one directed witness path from `--path-from` to `--path-to`.
///
/// Both selectors are required. Each must name one qualified name: a
/// pattern matching callables of *different* names is an error listing
/// them, never an arbitrary pick. Several callables sharing the one name
/// (overloads, `#[cfg]` twins, copies in several files) cannot be told
/// apart by a pattern, so they are one endpoint: the walk starts from
/// every copy of `from` and stops at the first copy of `to` it reaches.
///
/// The walk is a breadth-first search over invocation edges only —
/// `Reference` edges record a function passed as a value, and
/// `Descriptor` edges link a declaration to its implementation, and
/// neither is a call. Among the shortest routes, one whose weakest hop
/// is strongest wins (a high-only route beats one through a medium
/// guess); within that, the callee's graph position, then the edge's
/// own order decide — so the same graph always yields the same witness.
///
/// The returned graph holds the witness vertices and exactly one edge
/// per hop, **both in path order** (start first), with the real
/// `src`/`dst`/site/resolver. A chord, a reverse edge, a cycle back to a
/// witness vertex and a competing parallel site are all left out: they
/// are real calls, but they are not hops of the reported walk. A
/// zero-hop answer is the single vertex and no edge (not even a
/// self-loop).
pub fn apply_path_query(
    graph: &Graph,
    from: Option<&str>,
    to: Option<&str>,
) -> Result<(Graph, PathStats), String> {
    let (from_pat, to_pat) = match (from, to) {
        (Some(f), Some(t)) => (f, t),
        (Some(_), None) => {
            return Err("--path-from needs --path-to: the two are a pair".into());
        }
        (None, Some(_)) => {
            return Err("--path-to needs --path-from: the two are a pair".into());
        }
        (None, None) => {
            return Err("--path-from and --path-to are both missing; pass both".into());
        }
    };
    let froms = resolve_endpoint(graph, from_pat, "--path-from")?;
    let tos = resolve_endpoint(graph, to_pat, "--path-to")?;
    let to_set: HashSet<CallableId> = tos.iter().copied().collect();

    let mut adj: HashMap<CallableId, Vec<usize>> = HashMap::new();
    for (idx, e) in graph.edges.iter().enumerate() {
        if is_invocation(e) {
            adj.entry(e.src).or_default().push(idx);
        }
    }
    // Deterministic, strongest-first. HashMap iteration alone would let
    // `RandomState` decide which of two equal-length routes is reported.
    for edges in adj.values_mut() {
        edges.sort_by_cached_key(|&i| {
            let e = &graph.edges[i];
            (
                graph.callables.get_index_of(&e.dst).unwrap_or(usize::MAX),
                conf_rank(e.confidence),
                i,
            )
        });
    }

    let stats = |found: bool,
                 hops: u32,
                 weakest: Option<Confidence>,
                 from: CallableId,
                 to: CallableId| PathStats {
        found,
        hops,
        weakest,
        from,
        to,
        from_copies: froms.len() as u32,
        to_copies: tos.len() as u32,
        dispatch_hops: None,
    };

    // Shortest over every invocation edge first; then the same search
    // restricted to high, then to high + medium edges, taken only when
    // it is just as short. Three BFS passes at most, each linear.
    let Some(mut best) = bfs_witness(graph, &adj, &froms, &to_set, Confidence::Low)
    else {
        // Empty on purpose: the answer is "no path", not "these two
        // callables and nothing between them".
        return Ok((
            prune(graph, &HashSet::new()),
            stats(false, 0, None, froms[0], tos[0]),
        ));
    };
    if !best.edges.is_empty() {
        for floor in [Confidence::High, Confidence::Medium] {
            if conf_rank(best.weakest(graph)) <= conf_rank(floor) {
                break;
            }
            if let Some(w) = bfs_witness(graph, &adj, &froms, &to_set, floor)
                && w.edges.len() == best.edges.len()
            {
                best = w;
                break;
            }
        }
    }

    let hops = best.edges.len() as u32;
    let weakest = (!best.edges.is_empty()).then(|| best.weakest(graph));
    let (start, end) = (best.start, best.end);
    Ok((
        path_graph(graph, start, &best.edges),
        stats(true, hops, weakest, start, end),
    ))
}

/// One BFS witness: its start and end vertices and its edges, in order.
struct Witness {
    start: CallableId,
    end: CallableId,
    edges: Vec<usize>,
}

impl Witness {
    fn weakest(&self, graph: &Graph) -> Confidence {
        self.edges
            .iter()
            .map(|&i| graph.edges[i].confidence)
            .fold(Confidence::High, weaker)
    }
}

/// Multi-source BFS from `froms` (graph order) to the first vertex of
/// `tos`, over edges no weaker than `floor`.
fn bfs_witness(
    graph: &Graph,
    adj: &HashMap<CallableId, Vec<usize>>,
    froms: &[CallableId],
    tos: &HashSet<CallableId>,
    floor: Confidence,
) -> Option<Witness> {
    let mut prev: HashMap<CallableId, usize> = HashMap::new();
    let mut seen: HashSet<CallableId> = froms.iter().copied().collect();
    let mut queue: VecDeque<CallableId> = froms.iter().copied().collect();
    while let Some(node) = queue.pop_front() {
        if tos.contains(&node) {
            let mut edges = Vec::new();
            let mut cur = node;
            while let Some(&ei) = prev.get(&cur) {
                edges.push(ei);
                cur = graph.edges[ei].src;
            }
            edges.reverse();
            return Some(Witness {
                start: cur,
                end: node,
                edges,
            });
        }
        for &ei in adj.get(&node).map(Vec::as_slice).unwrap_or(&[]) {
            if conf_rank(graph.edges[ei].confidence) > conf_rank(floor) {
                continue;
            }
            let next = graph.edges[ei].dst;
            if seen.insert(next) {
                prev.insert(next, ei);
                queue.push_back(next);
            }
        }
    }
    None
}

/// The witness as a graph: vertices and edges in path order, so every
/// format (and mermaid's `N0`, `N1`, … numbering) reads start to end.
fn path_graph(graph: &Graph, start: CallableId, edges: &[usize]) -> Graph {
    let mut order = vec![start];
    order.extend(edges.iter().map(|&i| graph.edges[i].dst));
    let mut out = Graph::new();
    let kept_files: HashSet<_> = order
        .iter()
        .filter_map(|id| graph.callables.get(id))
        .map(|c| c.file)
        .collect();
    for (fid, frec) in &graph.files {
        if kept_files.contains(fid) {
            out.files.insert(*fid, frec.clone());
        }
    }
    for id in &order {
        if let Some(c) = graph.callables.get(id) {
            out.callables.insert(*id, c.clone());
        }
    }
    for &i in edges {
        out.edges.push(graph.edges[i].clone());
    }
    out.metrics = graph.metrics.clone();
    out
}

/// The note both pipeline front-ends print for a path query.
pub fn path_note(stats: &PathStats, from: &str, to: &str) -> String {
    let mut note = if !stats.found {
        format!(
            "cgg: no path from '{from}' to '{to}' in THIS graph — reference \
             edges and descriptor-only relations are not invocation; a saved \
             graph is the post-query graph of its run and cannot recover \
             paths pruned from it\n"
        ) + &stats
            .dispatch_hops
            .map(|n| {
                format!(
                    "cgg: a path of {n} hop(s) runs through interface/trait \
                     dispatch edges, which this run left out; rerun with \
                     --dynamic-dispatch to see it\n"
                )
            })
            .unwrap_or_default()
    } else if stats.hops == 0 {
        format!("cgg: '{from}' and '{to}' name the same callable (0 hops)\n")
    } else {
        let weakest = stats.weakest.map(conf_name).unwrap_or("none");
        format!(
            "cgg: path '{from}' → '{to}': {} hop(s), weakest edge \
             confidence {weakest}\n",
            stats.hops
        )
    };
    for (flag, pat, n) in [
        ("--path-from", from, stats.from_copies),
        ("--path-to", to, stats.to_copies),
    ] {
        if n > 1 {
            note.push_str(&format!(
                "cgg: {flag} '{pat}' names {n} callables of one qualified \
                 name; the walk used every copy\n"
            ));
        }
    }
    note
}

/// The line saying that `--filter`, `--since` or the exclusions left no callable of a
/// graph that had some; `None` when any is left. `total`, `selected` and
/// `left` count the callables of the graph, of what the filters kept, and of
/// what the exclusions kept of that.
pub(crate) fn nothing_selected_note(
    opts: &crate::RunOptions,
    (total, selected, left): (usize, usize, usize),
) -> Option<String> {
    let named = |flag: &str, pats: &[String]| {
        let mut list: Vec<String> =
            pats.iter().take(3).map(|p| format!("'{p}'")).collect();
        if pats.len() > 3 {
            list.push(format!("and {} more", pats.len() - 3));
        }
        (!pats.is_empty()).then(|| format!("{flag} {}", list.join(", ")))
    };
    if total == 0 || left > 0 {
        return None;
    }
    let what = if selected == 0 {
        let by: Vec<String> = [
            named("--filter", &opts.filter),
            opts.since.as_ref().map(|r| format!("--since {r}")),
        ]
        .into_iter()
        .flatten()
        .collect();
        if by.is_empty() {
            return None;
        }
        format!("{} matched no callable", by.join(" and "))
    } else {
        let by: Vec<String> = [
            named("--exclude-partial", &opts.exclude_partial),
            named("--exclude-glob", &opts.exclude_glob),
            named("--exclude-regex", &opts.exclude_regex),
        ]
        .into_iter()
        .flatten()
        .collect();
        format!("{} removed every callable selected", by.join(", "))
    };
    Some(format!("note: {what}; the graph is empty\n"))
}

/// The callables `pat` selects, in graph order — all of one qualified
/// name, or an error naming the distinct names it matched.
fn resolve_endpoint(
    graph: &Graph,
    pat: &str,
    flag: &str,
) -> Result<Vec<CallableId>, String> {
    let patterns =
        compile_patterns(&[pat.to_string()]).map_err(|e| format!("{flag}: {e}"))?;
    let found: Vec<&cgg_core::graph::CallableNode> = graph
        .callables
        .values()
        .filter(|c| patterns.iter().any(|p| p.matches(&c.qualified_name)))
        .collect();
    if found.is_empty() {
        return Err(format!("{flag} '{pat}' matched no callable in this graph"));
    }
    let mut names: Vec<&str> = Vec::new();
    for c in &found {
        if !names.contains(&c.qualified_name.as_str()) {
            names.push(c.qualified_name.as_str());
        }
    }
    if names.len() == 1 {
        return Ok(found.iter().map(|c| c.id).collect());
    }
    let shown: Vec<String> = found
        .iter()
        .take(8)
        .map(|c| {
            let path = graph
                .files
                .get(&c.file)
                .map(|f| f.path.display().to_string())
                .unwrap_or_default();
            format!("{} ({path}:{})", c.qualified_name, c.start_line)
        })
        .collect();
    let more = if found.len() > shown.len() {
        format!(", and {} more", found.len() - shown.len())
    } else {
        String::new()
    };
    Err(format!(
        "{flag} '{pat}' is ambiguous — it matches {} callables of {} different \
         names ({}{more}); narrow it with an anchored regex",
        found.len(),
        names.len(),
        shown.join(", ")
    ))
}

fn is_invocation(e: &cgg_core::graph::CallEdge) -> bool {
    // A call the `--since` diff removed is no longer made.
    !e.removed && !matches!(e.via, Via::Reference | Via::Descriptor(_))
}

fn conf_rank(c: Confidence) -> u8 {
    match c {
        Confidence::High => 0,
        Confidence::Medium => 1,
        Confidence::Low => 2,
    }
}

fn weaker(a: Confidence, b: Confidence) -> Confidence {
    if conf_rank(a) >= conf_rank(b) { a } else { b }
}

fn conf_name(c: Confidence) -> &'static str {
    match c {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
    }
}

/// Remove nodes matching any exclusion pattern from the graph.
/// Applied after --filter + -n.
pub fn apply_exclusions(
    graph: &Graph,
    partials: &[String],
    globs: &[String],
    regexes: &[String],
) -> Result<Graph, String> {
    if partials.is_empty() && globs.is_empty() && regexes.is_empty() {
        return Ok(graph.clone());
    }

    let glob_pats: Vec<glob::Pattern> = globs
        .iter()
        .map(|g| {
            glob::Pattern::new(g)
                .map_err(|e| format!("--exclude-glob: invalid glob pattern '{g}': {e}"))
        })
        .collect::<Result<_, _>>()?;
    let regex_pats: Vec<Regex> = regexes
        .iter()
        .map(|r| {
            Regex::new(r)
                .map_err(|e| format!("--exclude-regex: invalid regex pattern '{r}': {e}"))
        })
        .collect::<Result<_, _>>()?;

    let keep: HashSet<CallableId> = graph
        .callables
        .values()
        .filter(|c| {
            let qn = &c.qualified_name;
            // Exclude if any pattern matches
            if partials.iter().any(|p| qn.contains(p.as_str())) {
                return false;
            }
            if glob_pats.iter().any(|g| g.matches(qn)) {
                return false;
            }
            if regex_pats.iter().any(|r| r.is_match(qn)) {
                return false;
            }
            true
        })
        .map(|c| c.id)
        .collect();

    Ok(prune(graph, &keep))
}

/// Compile patterns, surfacing any syntax error.
///
/// Shared with dead-code mode so both use the same grammar: regex by
/// default, `glob:` prefix for glob.
pub fn compile_patterns(pats: &[String]) -> Result<Vec<Pattern>, String> {
    pats.iter().map(|p| Pattern::try_new(p)).collect()
}

/// Callables whose qualified name matches any pattern, in graph order.
pub fn match_callables(
    graph: &Graph,
    patterns: &[String],
) -> Result<Vec<CallableId>, String> {
    let pats = compile_patterns(patterns)?;
    Ok(graph
        .callables
        .values()
        .filter(|c| pats.iter().any(|p| p.matches(&c.qualified_name)))
        .map(|c| c.id)
        .collect())
}

fn find_seeds(graph: &Graph, filters: &[String]) -> Result<HashSet<CallableId>, String> {
    let mut seeds = HashSet::new();
    let patterns: Vec<Pattern> = filters
        .iter()
        .map(|f| Pattern::try_new(f).map_err(|e| format!("--filter: {e}")))
        .collect::<Result<_, _>>()?;
    for c in graph.callables.values() {
        if patterns.iter().any(|p| p.matches(&c.qualified_name)) {
            seeds.insert(c.id);
        }
    }
    Ok(seeds)
}

/// Everything within `depth` steps of a seed, either way along an edge.
///
/// An entry or exit node is shown but not walked through: what one test
/// harness runs, or what calls one library function, is not near each other
/// in the code. A seed is walked from whatever it is.
fn neighborhood(graph: &Graph, seeds: &HashSet<CallableId>, depth: u32) -> Graph {
    // BFS in both directions from seeds.
    let mut visited: HashSet<CallableId> = seeds.clone();
    let mut frontier: VecDeque<(CallableId, u32)> =
        seeds.iter().map(|&id| (id, 0)).collect();

    // Build adjacency (both directions).
    let mut fwd: std::collections::HashMap<CallableId, Vec<CallableId>> =
        Default::default();
    let mut rev: std::collections::HashMap<CallableId, Vec<CallableId>> =
        Default::default();
    for e in &graph.edges {
        fwd.entry(e.src).or_default().push(e.dst);
        rev.entry(e.dst).or_default().push(e.src);
    }

    while let Some((node, d)) = frontier.pop_front() {
        if d >= depth || (d > 0 && is_hub(graph, node)) {
            continue;
        }
        for &next in fwd.get(&node).unwrap_or(&Vec::new()) {
            if visited.insert(next) {
                frontier.push_back((next, d + 1));
            }
        }
        for &next in rev.get(&node).unwrap_or(&Vec::new()) {
            if visited.insert(next) {
                frontier.push_back((next, d + 1));
            }
        }
    }

    prune(graph, &visited)
}

/// Whether a node stands for the outside world rather than for code.
fn is_hub(graph: &Graph, id: CallableId) -> bool {
    graph.callables.get(&id).is_some_and(|c| {
        matches!(
            c.synthetic_kind,
            Some(SyntheticKind::Entry | SyntheticKind::Exit)
        )
    })
}

fn paths_through(
    graph: &Graph,
    seeds: &HashSet<CallableId>,
    max_paths: u32,
) -> (Graph, QueryStats) {
    // Find all nodes on any path from an entry (in-degree 0) to an
    // exit (out-degree 0) that passes through at least one seed.
    let mut fwd: std::collections::HashMap<CallableId, Vec<CallableId>> =
        Default::default();
    let mut in_degree: std::collections::HashMap<CallableId, u32> = Default::default();
    let mut out_degree: std::collections::HashMap<CallableId, u32> = Default::default();
    // Paths run through the analyzed tree alone, so what a `--since` diff
    // deleted neither changes them nor takes from `--max-paths`.
    for c in graph.callables.values().filter(|c| !c.deleted) {
        in_degree.entry(c.id).or_insert(0);
        out_degree.entry(c.id).or_insert(0);
    }
    for e in graph.edges.iter().filter(|e| !e.removed) {
        fwd.entry(e.src).or_default().push(e.dst);
        *in_degree.entry(e.dst).or_insert(0) += 1;
        *out_degree.entry(e.src).or_insert(0) += 1;
    }

    let mut entries: Vec<CallableId> = in_degree
        .iter()
        .filter(|(_, d)| **d == 0)
        .map(|(&id, _)| id)
        .collect();
    // Sorted. `in_degree` is a HashMap and `RandomState` reseeds per
    // process, so the entry order — and therefore WHICH entries get
    // walked before `--max-paths` stops the walk — differed on every
    // run. Without the cap the result was the same set either way, which
    // is why this stayed invisible: the defect only appears once
    // truncation actually turns work away.
    // Sorted by graph position, not by id value: ids are content
    // hashes, so sorting by value is an arbitrary order, and this
    // order decides WHICH entries get walked before `--max-paths`
    // stops the walk.
    entries.sort_by_cached_key(|id| graph.callables.get_index_of(id));

    // DFS from each entry, collecting nodes on paths that hit a seed.
    let mut on_path: HashSet<CallableId> = HashSet::new();
    let mut path_count: u32 = 0;
    // Set the moment the cap turns away work that had already been
    // reached. Exact in the direction that matters: it never stays false
    // when something was declined.
    let mut truncated = false;

    for &entry in &entries {
        if path_count >= max_paths {
            // Entries remain and the cap stopped us from walking them.
            truncated = true;
            break;
        }
        let mut stack: Vec<CallableId> = Vec::new();
        let mut visited_local: HashSet<CallableId> = HashSet::new();
        dfs_paths(
            entry,
            &fwd,
            &out_degree,
            seeds,
            &mut stack,
            &mut visited_local,
            &mut on_path,
            &mut path_count,
            max_paths,
            &mut truncated,
            0,
        );
    }

    // A deleted match is on no path any more: it comes with the callables
    // that called it and those it called, however many paths there are.
    let is_deleted = |id: &CallableId| seeds.contains(id) && graph.callables[id].deleted;
    on_path.extend(seeds.iter().filter(|id| graph.callables[*id].deleted));
    for e in graph.edges.iter().filter(|e| e.removed) {
        if is_deleted(&e.src) || is_deleted(&e.dst) {
            on_path.extend([e.src, e.dst]);
        }
    }

    (
        prune(graph, &on_path),
        QueryStats {
            paths_truncated: truncated,
            paths_emitted: path_count,
        },
    )
}

fn dfs_paths(
    node: CallableId,
    fwd: &std::collections::HashMap<CallableId, Vec<CallableId>>,
    out_degree: &std::collections::HashMap<CallableId, u32>,
    seeds: &HashSet<CallableId>,
    stack: &mut Vec<CallableId>,
    visited: &mut HashSet<CallableId>,
    on_path: &mut HashSet<CallableId>,
    count: &mut u32,
    max: u32,
    truncated: &mut bool,
    depth: u32,
) {
    cgg_core::deadline::check();
    if *count >= max {
        // This node was reached and the cap refused to explore it.
        *truncated = true;
        return;
    }
    if depth > MAX_PATH_DEPTH {
        // A call chain deeper than any real program — stop before the
        // recursion overflows the stack, and report it like any other
        // truncation rather than descending further.
        *truncated = true;
        return;
    }
    if visited.contains(&node) {
        return;
    }
    visited.insert(node);
    stack.push(node);

    let is_exit = out_degree.get(&node).copied().unwrap_or(0) == 0;
    if is_exit {
        // Check if path contains a seed.
        if stack.iter().any(|n| seeds.contains(n)) {
            on_path.extend(stack.iter().copied());
            *count += 1;
        }
    } else if let Some(nexts) = fwd.get(&node) {
        for &next in nexts {
            dfs_paths(
                next,
                fwd,
                out_degree,
                seeds,
                stack,
                visited,
                on_path,
                count,
                max,
                truncated,
                depth + 1,
            );
        }
    }

    stack.pop();
    visited.remove(&node);
}

pub(crate) fn prune(graph: &Graph, keep: &HashSet<CallableId>) -> Graph {
    let mut out = Graph::new();
    // Copy files that have at least one kept callable.
    let kept_files: HashSet<_> = graph
        .callables
        .values()
        .filter(|c| keep.contains(&c.id))
        .map(|c| c.file)
        .collect();
    for (fid, frec) in &graph.files {
        if kept_files.contains(fid) {
            out.files.insert(*fid, frec.clone());
        }
    }
    for (id, c) in &graph.callables {
        if keep.contains(id) {
            out.callables.insert(*id, c.clone());
        }
    }
    for e in &graph.edges {
        if keep.contains(&e.src) && keep.contains(&e.dst) {
            out.edges.push(e.clone());
        }
    }
    out.metrics = graph.metrics.clone();
    out
}

#[derive(Debug)]
pub enum Pattern {
    Regex(Regex),
    Glob(glob::Pattern),
}

impl Pattern {
    /// Compile a pattern, reporting the underlying syntax error.
    ///
    /// An invalid pattern is always a user error and is never silently
    /// absorbed: the previous behaviour mapped a bad regex to `.*` (match
    /// everything) and a bad glob to `*`, while `apply_exclusions` instead
    /// dropped bad patterns entirely — two opposite silent failures for the
    /// same mistake. Both now surface.
    pub fn try_new(s: &str) -> Result<Self, String> {
        if let Some(g) = s.strip_prefix("glob:") {
            glob::Pattern::new(g)
                .map(Pattern::Glob)
                .map_err(|e| format!("invalid glob pattern '{g}': {e}"))
        } else {
            Regex::new(s)
                .map(Pattern::Regex)
                .map_err(|e| format!("invalid regex pattern '{s}': {e}"))
        }
    }

    pub fn matches(&self, name: &str) -> bool {
        match self {
            Pattern::Regex(r) => r.is_match(name),
            Pattern::Glob(g) => g.matches(name),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::graph::{
        CallEdge, CallableKind, CallableNode, Confidence, FileRecord, Via,
    };
    use cgg_core::ids::{FileId, ResolverId};
    use std::path::PathBuf;

    fn mk_graph() -> Graph {
        let mut g = Graph::new();
        g.add_file(FileRecord {
            id: FileId::new(0),
            path: PathBuf::from("a.rs"),
            language: "rust".into(),
            detected_via: "ext".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 5,
            parse_ms: 0.1,
            parse_status: "ok".into(),
            ..Default::default()
        });
        for i in 0..4u32 {
            g.add_callable(CallableNode {
                id: CallableId::new(i),
                qualified_name: format!("fn_{i}"),
                simple_name: format!("fn_{i}"),
                kind: CallableKind::Function,
                language: "rust".into(),
                file: FileId::new(0),
                start_line: i + 1,
                end_line: i + 1,
                start_byte: i * 10,
                end_byte: (i + 1) * 10,
                signature_hint: String::new(),
                visibility: String::new(),
                attributes: vec![],
                synthetic: false,
                trait_impl_target: None,
                ..Default::default()
            });
        }
        // Chain: fn_0 -> fn_1 -> fn_2 -> fn_3
        for i in 0..3u32 {
            g.add_edge(CallEdge {
                src: CallableId::new(i),
                dst: CallableId::new(i + 1),
                site_line: i + 1,
                site_byte: i * 10 + 5,
                confidence: Confidence::High,
                via: Via::Direct,
                resolver: ResolverId::new("test"),
                weight: 1,
                uncertain: None,
                removed: false,
            });
        }
        g
    }

    #[test]
    fn filter_selects_seed() {
        let g = mk_graph();
        let (out, _) = apply_query(&g, &["fn_1".into()], 1, 100).unwrap();
        // 1-hop from fn_1: fn_0, fn_1, fn_2
        assert_eq!(out.callables.len(), 3);
    }

    #[test]
    fn n_zero_paths_through() {
        let g = mk_graph();
        // fn_0 is entry, fn_3 is exit. Path fn_0->fn_1->fn_2->fn_3
        // passes through fn_2.
        let (out, _) = apply_query(&g, &["fn_2".into()], 0, 100).unwrap();
        assert_eq!(out.callables.len(), 4); // entire chain
    }

    #[test]
    fn glob_pattern() {
        let g = mk_graph();
        let (out, _) = apply_query(&g, &["glob:fn_[01]".into()], 1, 100).unwrap();
        // Seeds: fn_0, fn_1. 1-hop adds fn_2.
        assert_eq!(out.callables.len(), 3);
    }

    #[test]
    fn an_uncapped_run_does_not_claim_truncation() {
        let g = mk_graph();
        let (_, stats) = apply_query(&g, &["fn_2".into()], 0, 100).unwrap();
        assert!(
            !stats.paths_truncated,
            "one path, cap of 100 — nothing was dropped"
        );
        assert_eq!(stats.paths_emitted, 1);
    }

    #[test]
    fn max_paths_truncation_is_reported() {
        // Regression: `--max-paths` used to stop enumeration silently, so
        // a capped `-n 0` graph was indistinguishable from a complete
        // one. Two entries, two seed-hitting paths, a cap of one.
        let mut g = mk_graph();
        // Second chain: fn_4 -> fn_5, with fn_5 as another seed.
        for i in 4..6u32 {
            g.add_callable(CallableNode {
                id: CallableId::new(i),
                qualified_name: format!("fn_{i}"),
                simple_name: format!("fn_{i}"),
                kind: CallableKind::Function,
                language: "rust".into(),
                file: FileId::new(0),
                start_line: i + 1,
                end_line: i + 1,
                start_byte: i * 10,
                end_byte: (i + 1) * 10,
                signature_hint: String::new(),
                visibility: String::new(),
                attributes: vec![],
                synthetic: false,
                trait_impl_target: None,
                ..Default::default()
            });
        }
        g.add_edge(CallEdge {
            src: CallableId::new(4),
            dst: CallableId::new(5),
            site_line: 5,
            site_byte: 45,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("test"),
            weight: 1,
            uncertain: None,
            removed: false,
        });

        let (_, stats) = apply_query(&g, &["glob:fn_*".into()], 0, 1).unwrap();
        assert!(
            stats.paths_truncated,
            "cap of 1 with 2 paths must report truncation"
        );
        assert_eq!(stats.paths_emitted, 1);
    }

    #[test]
    fn pattern_try_new_rejects_bad_regex() {
        let err = Pattern::try_new("[").unwrap_err();
        assert!(err.contains("invalid regex pattern '['"), "{err}");
    }

    #[test]
    fn pattern_try_new_rejects_bad_glob() {
        let err = Pattern::try_new("glob:[").unwrap_err();
        assert!(err.contains("invalid glob pattern '['"), "{err}");
    }

    #[test]
    fn pattern_try_new_accepts_valid() {
        assert!(Pattern::try_new("^foo$").is_ok());
        assert!(Pattern::try_new("glob:foo*").is_ok());
    }

    #[test]
    fn bad_filter_is_an_error_not_match_all() {
        // Regression: `Pattern::new` used to map a bad regex to `.*`,
        // silently selecting every callable.
        let g = mk_graph();
        let err = apply_query(&g, &["[".into()], 1, 100).unwrap_err();
        assert!(err.starts_with("--filter:"), "{err}");
    }

    #[test]
    fn bad_exclusion_is_an_error_not_silently_dropped() {
        // Regression: `apply_exclusions` used to `filter_map(..ok())`,
        // silently ignoring the exclusion entirely.
        let g = mk_graph();
        let err = apply_exclusions(&g, &[], &["[".into()], &[]).unwrap_err();
        assert!(err.starts_with("--exclude-glob:"), "{err}");
        let err = apply_exclusions(&g, &[], &[], &["[".into()]).unwrap_err();
        assert!(err.starts_with("--exclude-regex:"), "{err}");
    }

    fn set_edge(
        g: &mut Graph,
        src: u32,
        dst: u32,
        line: u32,
        confidence: Confidence,
        via: Via,
    ) {
        g.add_edge(CallEdge {
            src: CallableId::new(src),
            dst: CallableId::new(dst),
            site_line: line,
            site_byte: line * 10,
            confidence,
            via,
            resolver: ResolverId::new("test"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
    }

    fn path(g: &Graph, from: &str, to: &str) -> (Graph, PathStats) {
        apply_path_query(g, Some(from), Some(to)).unwrap()
    }

    #[test]
    fn path_reports_one_witness_and_keeps_each_edge_site() {
        // fn_0 -> fn_1 (line 7, medium) -> fn_2 (line 13, low)
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 1, 7, Confidence::Medium, Via::Direct);
        set_edge(&mut g, 1, 2, 13, Confidence::Low, Via::Direct);

        let (out, stats) = path(&g, "^fn_0$", "^fn_2$");
        assert!(stats.found);
        assert_eq!(stats.hops, 2);
        // A path is only as good as its least certain hop.
        assert_eq!(stats.weakest, Some(Confidence::Low));
        assert_eq!(out.callables.len(), 3);
        assert_eq!(out.edges.len(), 2);
        assert_eq!(
            out.edges
                .iter()
                .map(|e| (e.src, e.dst, e.site_line, e.confidence))
                .collect::<Vec<_>>(),
            vec![
                (
                    CallableId::new(0),
                    CallableId::new(1),
                    7,
                    Confidence::Medium
                ),
                (CallableId::new(1), CallableId::new(2), 13, Confidence::Low),
            ]
        );
    }

    #[test]
    fn path_is_directed() {
        // fn_3 never calls back toward fn_0.
        let g = mk_graph();
        let (out, stats) = path(&g, "^fn_3$", "^fn_0$");
        assert!(!stats.found);
        assert!(out.callables.is_empty());
        assert!(out.edges.is_empty());
    }

    #[test]
    fn path_terminates_on_a_cycle_and_drops_the_back_edge() {
        let mut g = mk_graph();
        set_edge(&mut g, 3, 0, 4, Confidence::High, Via::Direct);
        let (out, stats) = path(&g, "^fn_0$", "^fn_3$");
        assert!(stats.found);
        assert_eq!(stats.hops, 3);
        // The 3 -> 0 edge closes a cycle but is not a hop, so it is not
        // in the answer.
        assert_eq!(out.edges.len(), 3);
        assert!(
            !out.edges
                .iter()
                .any(|e| e.src == CallableId::new(3) && e.dst == CallableId::new(0)),
            "the back edge is not a witness hop"
        );
    }

    #[test]
    fn zero_hops_is_one_node_and_no_self_loop() {
        let mut g = mk_graph();
        set_edge(&mut g, 1, 1, 6, Confidence::High, Via::Direct);
        let (out, stats) = path(&g, "^fn_1$", "^fn_1$");
        assert!(stats.found);
        assert_eq!(stats.hops, 0);
        assert_eq!(out.callables.len(), 1);
        assert_eq!(out.edges.len(), 0, "a self-loop is not a hop");
        assert_eq!(stats.weakest, None);
    }

    #[test]
    fn path_branch_choice_is_deterministic_and_drops_the_chord() {
        // Branch: fn_0 -> fn_1 -> fn_3 and fn_0 -> fn_2 -> fn_3.
        // Chord: fn_3 -> fn_1 is a back edge; both ends are on the
        // witness, but BFS never used it, so it is not output.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 1, 1, Confidence::High, Via::Direct);
        set_edge(&mut g, 0, 2, 2, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 3, 3, Confidence::High, Via::Direct);
        set_edge(&mut g, 2, 3, 4, Confidence::High, Via::Direct);
        set_edge(&mut g, 3, 1, 5, Confidence::High, Via::Direct);

        let (first, stats) = path(&g, "^fn_0$", "^fn_3$");
        assert!(stats.found);
        // A graph-order tie-break picks fn_1, not whichever the map
        // happened to yield.
        assert_eq!(
            first
                .edges
                .iter()
                .map(|e| (e.src, e.dst, e.site_line))
                .collect::<Vec<_>>(),
            vec![
                (CallableId::new(0), CallableId::new(1), 1),
                (CallableId::new(1), CallableId::new(3), 3),
            ]
        );
        assert!(
            !first
                .edges
                .iter()
                .any(|e| e.src == CallableId::new(3) && e.dst == CallableId::new(1)),
            "a chord between witness nodes is not a witness hop"
        );

        for _ in 0..5 {
            let (again, _) = path(&g, "^fn_0$", "^fn_3$");
            assert_eq!(
                first.edges.iter().map(|e| e.site_line).collect::<Vec<_>>(),
                again.edges.iter().map(|e| e.site_line).collect::<Vec<_>>(),
            );
        }
    }

    #[test]
    fn parallel_edges_keep_only_the_chosen_site_and_its_confidence() {
        // Two parallel 0 -> 1 sites: low at line 9, high at line 3. Then
        // a single low hop 1 -> 2. The walk takes the high parallel edge;
        // the low site is a competing call, not a hop.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 1, 9, Confidence::Low, Via::Direct);
        set_edge(&mut g, 0, 1, 3, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 2, 13, Confidence::Low, Via::Direct);

        let (out, stats) = path(&g, "^fn_0$", "^fn_2$");
        // The weakest edge is derived from the chosen hops only.
        assert_eq!(stats.weakest, Some(Confidence::Low));
        assert_eq!(
            out.edges
                .iter()
                .map(|e| (e.src, e.dst, e.site_line, e.confidence))
                .collect::<Vec<_>>(),
            vec![
                (CallableId::new(0), CallableId::new(1), 3, Confidence::High),
                (CallableId::new(1), CallableId::new(2), 13, Confidence::Low),
            ]
        );
    }

    #[test]
    fn a_reference_chord_between_witness_nodes_is_not_output() {
        // The walk is 0 -> 1 -> 2 over calls. 2 -> 0 is a reference edge:
        // both ends are witness vertices, but it is not a hop.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 1, 1, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 2, 2, Confidence::High, Via::Direct);
        set_edge(&mut g, 2, 0, 3, Confidence::High, Via::Reference);

        let (out, stats) = path(&g, "^fn_0$", "^fn_2$");
        assert!(stats.found);
        assert_eq!(
            out.edges
                .iter()
                .map(|e| (e.src, e.dst, e.via.clone()))
                .collect::<Vec<_>>(),
            vec![
                (CallableId::new(0), CallableId::new(1), Via::Direct),
                (CallableId::new(1), CallableId::new(2), Via::Direct),
            ]
        );
    }

    #[test]
    fn reference_and_descriptor_edges_alone_are_not_a_path() {
        let mut ref_only = mk_graph();
        ref_only.edges.clear();
        set_edge(&mut ref_only, 0, 1, 1, Confidence::High, Via::Reference);
        let (out, stats) = path(&ref_only, "^fn_0$", "^fn_1$");
        assert!(!stats.found, "a reference is not an invocation");
        assert!(out.callables.is_empty());

        let mut desc_only = mk_graph();
        desc_only.edges.clear();
        set_edge(
            &mut desc_only,
            0,
            1,
            1,
            Confidence::Low,
            Via::Descriptor("grpc".into()),
        );
        let (_, stats) = path(&desc_only, "^fn_0$", "^fn_1$");
        assert!(!stats.found, "a descriptor relation is not an invocation");
    }

    #[test]
    fn path_endpoints_are_required_and_must_be_unambiguous() {
        let g = mk_graph();
        let err = apply_path_query(&g, Some("^fn_0$"), None).unwrap_err();
        assert!(err.contains("--path-to"), "{err}");
        let err = apply_path_query(&g, None, Some("^fn_0$")).unwrap_err();
        assert!(err.contains("--path-from"), "{err}");
        let err = apply_path_query(&g, None, None).unwrap_err();
        assert!(err.contains("--path-from and --path-to"), "{err}");

        let err = apply_path_query(&g, Some("^fn_none$"), Some("^fn_0$")).unwrap_err();
        assert!(err.contains("matched no callable"), "{err}");

        // `fn_` matches every callable.
        let err = apply_path_query(&g, Some("fn_"), Some("^fn_0$")).unwrap_err();
        assert!(err.contains("ambiguous"), "{err}");
        assert!(err.contains("matches 4 callables"), "{err}");
    }

    #[test]
    fn witness_vertices_and_edges_come_out_in_path_order() {
        // Edges stored back to front: 2 -> 3, then 1 -> 2, then 0 -> 1.
        // The answer still reads start to end.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 2, 3, 30, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 2, 20, Confidence::High, Via::Direct);
        set_edge(&mut g, 0, 1, 10, Confidence::High, Via::Direct);
        // Callables stored in reverse path order too.
        g.callables.reverse();
        let (out, stats) = path(&g, "^fn_0$", "^fn_3$");
        assert_eq!(stats.hops, 3);
        assert_eq!(
            out.edges.iter().map(|e| e.site_line).collect::<Vec<_>>(),
            vec![10, 20, 30]
        );
        assert_eq!(
            out.callables.keys().copied().collect::<Vec<_>>(),
            (0..4).map(CallableId::new).collect::<Vec<_>>()
        );
    }

    #[test]
    fn among_shortest_routes_the_strongest_weakest_hop_wins() {
        // fn_0 -> fn_1 -> fn_3 is earlier in graph order but runs through
        // a low hop; fn_0 -> fn_2 -> fn_3 is as short and all high.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 1, 1, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 3, 2, Confidence::Low, Via::Direct);
        set_edge(&mut g, 0, 2, 3, Confidence::High, Via::Direct);
        set_edge(&mut g, 2, 3, 4, Confidence::High, Via::Direct);
        let (out, stats) = path(&g, "^fn_0$", "^fn_3$");
        assert_eq!(stats.weakest, Some(Confidence::High));
        assert_eq!(
            out.edges.iter().map(|e| e.site_line).collect::<Vec<_>>(),
            vec![3, 4]
        );

        // A stronger route that is longer never beats a shorter one.
        let mut g = mk_graph();
        g.edges.clear();
        set_edge(&mut g, 0, 3, 1, Confidence::Low, Via::Direct);
        set_edge(&mut g, 0, 1, 2, Confidence::High, Via::Direct);
        set_edge(&mut g, 1, 3, 3, Confidence::High, Via::Direct);
        let (out, stats) = path(&g, "^fn_0$", "^fn_3$");
        assert_eq!((stats.hops, stats.weakest), (1, Some(Confidence::Low)));
        assert_eq!(out.edges[0].site_line, 1);
    }

    #[test]
    fn copies_of_one_name_are_one_endpoint() {
        // fn_1 and fn_2 renamed to one qualified name `dup`: a pattern
        // cannot tell them apart, so neither side is an error, and the
        // walk uses whichever copy connects.
        let mut g = mk_graph();
        for i in [1u32, 2] {
            g.callables
                .get_mut(&CallableId::new(i))
                .unwrap()
                .qualified_name = "dup".into();
        }
        g.edges.clear();
        set_edge(&mut g, 2, 3, 7, Confidence::High, Via::Direct);
        let (out, stats) = path(&g, "^dup$", "^fn_3$");
        assert!(stats.found);
        assert_eq!(stats.from, CallableId::new(2));
        assert_eq!(stats.from_copies, 2);
        assert_eq!(out.edges.len(), 1);
        let note = path_note(&stats, "^dup$", "^fn_3$");
        assert!(
            note.contains("names 2 callables of one qualified name"),
            "{note}"
        );

        // Different names stay an error, and list where each one is.
        let err = apply_path_query(&g, Some("^(dup|fn_0)$"), Some("^fn_3$")).unwrap_err();
        assert!(err.contains("2 different names"), "{err}");
        assert!(err.contains("a.rs:"), "{err}");
    }

    #[test]
    fn the_no_path_note_says_it_is_this_graph() {
        let g = mk_graph();
        let (_, stats) = path(&g, "^fn_3$", "^fn_0$");
        let note = path_note(&stats, "^fn_3$", "^fn_0$");
        assert!(note.contains("no path"), "{note}");
        assert!(note.contains("THIS graph"), "{note}");
        assert!(note.contains("not invocation"), "{note}");
    }

    /// fn_1 and fn_2 share only an entry (4) and an exit (5).
    #[test]
    fn hops_stop_at_entry_and_exit_nodes() {
        let mut g = Graph::new();
        for id in 0..6 {
            let mut c = mk_graph().callables[0].clone();
            c.id = CallableId::new(id);
            c.qualified_name = format!("n_{id}");
            c.synthetic_kind = match id {
                4 => Some(SyntheticKind::Entry),
                5 => Some(SyntheticKind::Exit),
                // Real code: walked through.
                0 => Some(SyntheticKind::Closure),
                _ => None,
            };
            c.synthetic = c.synthetic_kind.is_some();
            g.callables.insert(c.id, c);
        }
        for (i, (src, dst)) in [(4, 1), (4, 2), (1, 5), (2, 5), (1, 0), (0, 3)]
            .into_iter()
            .enumerate()
        {
            set_edge(&mut g, src, dst, i as u32, Confidence::High, Via::Direct);
        }
        let near = |filter: &str, hops| {
            let (out, _) = apply_query(&g, &[filter.into()], hops, 10).unwrap();
            out.callables
                .values()
                .map(|c| c.qualified_name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(near("^n_1$", 5), ["n_0", "n_1", "n_3", "n_4", "n_5"]);
        // A seed is walked from, whatever it is.
        assert_eq!(near("^n_4$", 1), ["n_1", "n_2", "n_4"]);
    }
}
