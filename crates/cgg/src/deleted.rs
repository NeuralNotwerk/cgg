//! What a `--since` diff deleted.
//!
//! The analyzed tree holds no trace of a function the diff removed, so its
//! node, its callers and what it called come from analyzing the base
//! revision: the same pipeline over the files git holds for it, written to
//! a private temporary directory. No second resolver, so a removed call is
//! as well settled as any other.
//!
//! That doubles the cost of a run, so it is asked for only when something
//! was deleted: a first look analyzes the old side of the changed files
//! alone ([`Look::ChangedFiles`]), and most diffs end there.
//!
//! **What counts as deleted.** A callable of a changed file whose name is
//! declared on a line the diff removes, and whose qualified name the
//! analyzed tree has fewer of. So a function moved within what names it (a
//! Go file of the same package, a line further down) is not deleted, and
//! neither is one in a renamed file or a renamed class. One renamed, or moved to where its
//! qualified name differs (another Python module), is: nothing answers to
//! the old name any more.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use cgg_core::graph::{CallableNode, DELETED_PARSE_STATUS, FileRecord, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{SENTINEL_PARSE_STATUS, SyntheticKind};

use crate::RunOptions;
use crate::since::{self, SinceDiff};
use crate::stable_ids::{self, IdRoot, StableIds};

/// The base revision's callables a run adds, and what they called and were
/// called by.
#[derive(Default)]
pub struct Deleted {
    pub nodes: Vec<CallableNode>,
    pub files: Vec<FileRecord>,
    pub edges: Vec<cgg_core::graph::CallEdge>,
}

impl Deleted {
    /// Qualified names of the deleted callables written in source, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .nodes
            .iter()
            .filter(|n| is_written(n))
            .map(|n| n.qualified_name.clone())
            .collect();
        out.sort();
        out.dedup();
        out
    }

    pub fn add_to(self, graph: &mut Graph) {
        for f in self.files {
            graph.add_file(f);
        }
        for n in self.nodes {
            graph.add_callable(n);
        }
        graph.edges.extend(self.edges);
    }
}

/// Which files of the base revision an analysis reads.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Look {
    /// The changed files alone: enough to say whether anything is gone.
    ChangedFiles,
    /// Every file below the roots, and the manifests above them.
    WholeTree,
}

/// Find what `diff` deleted from the tree `graph` describes.
///
/// `opts` are the options `graph` was built with; `config` is the config
/// file that run read.
pub fn find(
    opts: &RunOptions,
    config: Option<&Path>,
    revspec: &str,
    diff: &SinceDiff,
    graph: &Graph,
    ids: &mut StableIds,
) -> Result<Deleted> {
    if diff.old.values().all(|f| f.removed.is_empty()) {
        return Ok(Deleted::default());
    }
    let toplevel = diff
        .toplevel
        .canonicalize()
        .unwrap_or_else(|_| diff.toplevel.clone());
    let roots = Roots::new(&opts.paths, &toplevel);
    if roots.below.is_empty() {
        return Ok(Deleted::default());
    }
    let base = since::base_revision(revspec, &toplevel)?;
    let run = |look: Look| -> Result<Option<Base>> {
        Base::analyze(opts, config, &base, diff, &toplevel, &roots, look)
    };
    let Some(first) = run(Look::ChangedFiles)? else {
        return Ok(Deleted::default());
    };
    let now = Names::new(graph);
    if gone(&first, diff, graph, &now, Look::ChangedFiles).is_empty() {
        return Ok(Deleted::default());
    }
    drop(first);
    let Some(old) = run(Look::WholeTree)? else {
        return Ok(Deleted::default());
    };
    let gone = gone(&old, diff, graph, &now, Look::WholeTree);
    Ok(collect(&old, &gone, diff, graph, &now, &roots, ids))
}

/// The analyzed paths, and where they lie in the repository.
struct Roots {
    /// For each path of the run that is inside the repository: its index
    /// and its place below the top directory.
    below: Vec<(usize, PathBuf)>,
    /// How the run displays each path (`IdRoot::display`).
    ids: Vec<IdRoot>,
    toplevel: PathBuf,
}

impl Roots {
    fn new(paths: &[PathBuf], toplevel: &Path) -> Self {
        let below = paths
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                let canon = p.canonicalize().ok()?;
                Some((i, canon.strip_prefix(toplevel).ok()?.to_path_buf()))
            })
            .collect();
        Self {
            below,
            ids: stable_ids::id_roots(paths),
            toplevel: toplevel.to_path_buf(),
        }
    }

    /// The directories above the roots, whose manifests and ignore files
    /// the walk reads.
    fn above(&self) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = self
            .below
            .iter()
            .flat_map(|(_, p)| p.ancestors().skip(1).map(Path::to_path_buf))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    fn holds(&self, path: &Path) -> bool {
        self.below.iter().any(|(_, r)| path.starts_with(r))
    }

    /// How the run would display the file at `path` below the top directory.
    fn display(&self, path: &Path) -> PathBuf {
        for (i, below) in &self.below {
            if let Ok(rest) = path.strip_prefix(below) {
                let root = &self.ids[*i].display;
                return if rest.as_os_str().is_empty() {
                    root.clone()
                } else {
                    root.join(rest)
                };
            }
        }
        self.toplevel.join(path)
    }
}

/// The base revision, analyzed.
struct Base {
    graph: Graph,
    /// Each file's path below the repository's top directory.
    paths: HashMap<FileId, PathBuf>,
    /// The checkout: `tree` in a directory of its own, named like the
    /// repository's, since the resolvers read a root's name. Removed on drop.
    tree: PathBuf,
    _dir: tempfile::TempDir,
}

impl Base {
    /// `None` when the base revision holds no file the run would read.
    fn analyze(
        opts: &RunOptions,
        config: Option<&Path>,
        base: &str,
        diff: &SinceDiff,
        toplevel: &Path,
        roots: &Roots,
        look: Look,
    ) -> Result<Option<Self>> {
        let below: Vec<PathBuf> = roots.below.iter().map(|(_, p)| p.clone()).collect();
        let max = cgg_walk::WalkConfig::default()
            .max_file_size
            .unwrap_or(u64::MAX);
        let above = match look {
            Look::ChangedFiles => Vec::new(),
            Look::WholeTree => roots.above(),
        };
        let mut blobs = since::list_blobs(toplevel, base, &below, &above, max)?;
        if look == Look::ChangedFiles {
            blobs
                .retain(|b| diff.old.get(&b.path).is_some_and(|f| !f.removed.is_empty()));
        }
        if !blobs.iter().any(|b| roots.holds(&b.path)) {
            return Ok(None);
        }

        let dir = tempfile::Builder::new()
            .prefix("cgg-since-")
            .tempdir()
            .context("creating a temporary directory for the base revision")?;
        let tree = dir
            .path()
            .join(toplevel.file_name().unwrap_or("repo".as_ref()));
        // The walk stops looking for ignore files above a repository's top.
        std::fs::create_dir_all(tree.join(".git"))
            .context("creating a temporary directory for the base revision")?;
        since::write_blobs(toplevel, &blobs, &tree)?;

        let paths: Vec<PathBuf> = below
            .iter()
            .map(|p| tree.join(p))
            .filter(|p| p.exists())
            .collect();
        let old = crate::analyze_in_pool(&RunOptions {
            paths,
            // The whole graph, and nothing but the graph.
            filter: Vec::new(),
            path_from: None,
            path_to: None,
            since: None,
            exclude_partial: Vec::new(),
            exclude_glob: Vec::new(),
            exclude_regex: Vec::new(),
            hops: -1,
            report_unreferenced: false,
            rollup: None,
            rollup_by: None,
            externals: None,
            dead_code: false,
            write_roots: false,
            why_live: Vec::new(),
            framework_coverage: false,
            profile: false,
            // The rules the analyzed tree was read with.
            roots: config.map(Path::to_path_buf),
            ..opts.clone()
        })
        .context("analyzing the base revision")?;
        let graph = old.graph;
        let shown = cgg_walk::portable_path(&tree);
        let paths = graph
            .files
            .values()
            .filter_map(|f| {
                let rel = f.path.strip_prefix(&shown).or(f.path.strip_prefix(&tree));
                Some((f.id, rel.ok()?.to_path_buf()))
            })
            .collect();
        Ok(Some(Self {
            graph,
            paths,
            tree,
            _dir: dir,
        }))
    }
}

/// Whether a node is a function someone wrote, a registered closure
/// included, and not one cgg or a code generator minted.
fn is_written(c: &CallableNode) -> bool {
    match c.synthetic_kind {
        None => !c.synthetic,
        Some(k) => k == SyntheticKind::Closure,
    }
}

/// A qualified name without what changes while the function stays: the line
/// numbers minted into it (`handler_at_12`, `closure_at_7`), which code above
/// a closure moves, and the type arguments of its owner (`Reader<'_>::get`),
/// which `impl<'a> Reader<'a>` rewrites.
fn stable_name(qn: &str) -> std::borrow::Cow<'_, str> {
    const MARK: &str = "_at_";
    if !qn.contains(MARK) && !qn.contains('<') {
        return qn.into();
    }
    let mut out = String::with_capacity(qn.len());
    let mut rest = qn;
    while let Some(c) = rest.chars().next() {
        if c == '<'
            && out.ends_with(|p: char| p.is_alphanumeric() || p == '_')
            && !out.ends_with("operator")
            && let Some(len) = angle_group(rest)
        {
            rest = &rest[len..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
        if out.ends_with(MARK) {
            rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        }
    }
    out.into()
}

/// The length of the balanced `<…>` that `s` starts with.
fn angle_group(s: &str) -> Option<usize> {
    let mut depth = 0u32;
    let mut before = ' ';
    for (i, c) in s.char_indices() {
        match c {
            '<' => depth += 1,
            // Not the arrow of `Fn() -> T`.
            '>' if before != '-' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + 1);
                }
            }
            _ => {}
        }
        before = c;
    }
    None
}

/// The callables of a graph by name.
struct Names<'g> {
    by_name: HashMap<std::borrow::Cow<'g, str>, Vec<&'g CallableNode>>,
}

impl<'g> Names<'g> {
    fn new(graph: &'g Graph) -> Self {
        let mut by_name: HashMap<_, Vec<_>> = HashMap::new();
        for c in graph.callables.values() {
            by_name
                .entry(stable_name(&c.qualified_name))
                .or_default()
                .push(c);
        }
        Self { by_name }
    }

    fn get(&self, qn: &str) -> &[&'g CallableNode] {
        self.by_name
            .get(stable_name(qn).as_ref())
            .map_or(&[], Vec::as_slice)
    }
}

/// The analyzed tree's files by canonical path.
fn files_now(graph: &Graph) -> HashMap<PathBuf, FileId> {
    graph
        .files
        .values()
        .filter(|f| f.parse_status != SENTINEL_PARSE_STATUS)
        .map(|f| {
            let p = f.path.canonicalize().unwrap_or_else(|_| f.path.clone());
            (p, f.id)
        })
        .collect()
}

/// The number of `span`'s lines the diff removes.
fn removed_lines(span: (u32, u32), removed: &[(u32, u32)]) -> u32 {
    removed
        .iter()
        .map(|&(s, e)| (e.min(span.1) + 1).saturating_sub(s.max(span.0)))
        .sum()
}

/// Whether the diff removes the line `c` is declared on: the first of its
/// lines that writes its name. Its first line may be an annotation the next
/// declaration carries too, which git can keep for that one. A callable
/// that writes no name (a closure, some constructors) is gone when most of
/// its lines are.
fn declaration_removed(
    c: &CallableNode,
    lines: &[&[u8]],
    removed: &[(u32, u32)],
) -> bool {
    let first = c.start_line.max(1) as usize - 1;
    let last = (c.end_line as usize).min(lines.len());
    let name = c.simple_name.as_bytes();
    if !name.is_empty()
        && let Some(at) = (first..last).find(|&i| holds_word(lines[i], name))
    {
        let at = at as u32 + 1;
        return removed.iter().any(|&(s, e)| s <= at && at <= e);
    }
    let span = (c.start_line, c.end_line);
    2 * removed_lines(span, removed) > c.end_line.saturating_sub(c.start_line)
}

/// Whether the diff removes a line that writes the name of the type `c` is a
/// member of, above `c`.
fn owner_removed(c: &CallableNode, lines: &[&[u8]], removed: &[(u32, u32)]) -> bool {
    let name = stable_name(&c.qualified_name);
    let mut segments = name.rsplit(['.', ':', '#', '/']).filter(|s| !s.is_empty());
    let Some(owner) = segments.nth(1) else {
        return false;
    };
    let above = lines.len().min(c.start_line as usize) as u32;
    removed.iter().any(|&(s, e)| {
        (s..=e.min(above)).any(|l| {
            lines
                .get(l as usize - 1)
                .is_some_and(|l| holds_word(l, owner.as_bytes()))
        })
    })
}

/// Whether `line` holds `word` on its own, not inside a longer name.
fn holds_word(line: &[u8], word: &[u8]) -> bool {
    let part = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_' || *b >= 0x80;
    line.windows(word.len()).enumerate().any(|(i, w)| {
        w == word
            && !(i > 0 && part(&line[i - 1]) && part(&word[0]))
            && !line
                .get(i + word.len())
                .is_some_and(|b| part(b) && part(&word[word.len() - 1]))
    })
}

/// The callables of `old` the diff deleted.
///
/// On a first look only the changed files were read, so the old tree's
/// other copies of a name are unknown: a callable counts when its own file
/// has fewer of the name now, and the second look decides.
fn gone(
    old: &Base,
    diff: &SinceDiff,
    graph: &Graph,
    now: &Names,
    look: Look,
) -> HashSet<CallableId> {
    let files = files_now(graph);
    let file_now = |f: &FileId| -> Option<FileId> {
        let to = diff.old.get(old.paths.get(f)?)?.now.as_ref()?;
        let abs = diff.toplevel.join(to);
        files.get(&abs.canonicalize().unwrap_or(abs)).copied()
    };

    // The callables of changed files, by file and by name, with the lines
    // each file lost.
    let mut by_file: indexmap::IndexMap<FileId, Vec<&CallableNode>> = Default::default();
    let mut count: HashMap<std::borrow::Cow<str>, usize> = HashMap::new();
    for c in old.graph.callables.values().filter(|c| is_written(c)) {
        *count.entry(stable_name(&c.qualified_name)).or_default() += 1;
        if old
            .paths
            .get(&c.file)
            .and_then(|p| diff.old.get(p))
            .is_some_and(|f| !f.removed.is_empty())
        {
            by_file.entry(c.file).or_default().push(c);
        }
    }

    let mut lost: indexmap::IndexMap<std::borrow::Cow<str>, Vec<(u32, &CallableNode)>> =
        Default::default();
    for (file, callables) in by_file {
        let path = &old.paths[&file];
        let was = &diff.old[path];
        let Ok(text) = std::fs::read(old.tree.join(path)) else {
            continue;
        };
        let lines: Vec<&[u8]> = text.split(|b| *b == b'\n').collect();
        let new_file = file_now(&file);
        let is_renamed = was.now.as_deref() != Some(path.as_path());
        let line_removed: HashSet<CallableId> = callables
            .iter()
            .filter(|c| declaration_removed(c, &lines, &was.removed))
            .map(|c| c.id)
            .collect();
        let still_here = same_in_file(
            &callables,
            |c| !line_removed.contains(&c.id),
            new_file,
            graph,
        );
        let mut here: HashMap<std::borrow::Cow<str>, usize> = HashMap::new();
        for c in &callables {
            *here.entry(stable_name(&c.qualified_name)).or_default() += 1;
        }
        for c in callables {
            let line_removed = line_removed.contains(&c.id);
            if still_here.contains_key(&c.id) && (is_renamed || !line_removed) {
                continue;
            }
            // Git can keep the line of a method of a removed class for the
            // same method of the next one.
            if !line_removed && !owner_removed(c, &lines, &was.removed) {
                continue;
            }
            let name = stable_name(&c.qualified_name);
            let same = now.get(&c.qualified_name);
            let fewer = match look {
                Look::ChangedFiles => {
                    let n = same.iter().filter(|n| Some(n.file) == new_file).count();
                    n < here[&name]
                }
                Look::WholeTree => same.len() < count[&name],
            };
            if fewer {
                let share = removed_lines((c.start_line, c.end_line), &was.removed)
                    * 1000
                    / (c.end_line.saturating_sub(c.start_line) + 1);
                lost.entry(name).or_default().push((share, c));
            }
        }
    }

    // Of several with one name (overloads), as many as the tree has fewer
    // of: those of which the diff removes the most.
    let mut out = HashSet::new();
    for (name, mut cs) in lost {
        cs.sort_by_key(|(share, _)| std::cmp::Reverse(*share));
        let n = match look {
            Look::ChangedFiles => cs.len(),
            Look::WholeTree => count[&name] - now.get(&name).len(),
        };
        out.extend(cs.into_iter().take(n).map(|(_, c)| c.id));
    }
    out
}

/// The segments two qualified names end in alike.
fn common_tail(a: &str, b: &str) -> usize {
    let seg = |s: &str| -> Vec<String> {
        s.rsplit(['.', ':', '/', '#'])
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect()
    };
    seg(a)
        .iter()
        .zip(&seg(b))
        .take_while(|(x, y)| x == y)
        .count()
}

/// The callables of a file that are still in it under another qualified
/// name, each with its new self: the file was renamed (`old.A.run` →
/// `new.A.run`) or the type was. `old` is every callable the file had; those
/// whose name is still there are none of this. One to one: first those the
/// diff `kept`, then the longest common endings.
fn same_in_file<'g>(
    old: &[&CallableNode],
    kept: impl Fn(&CallableNode) -> bool,
    file: Option<FileId>,
    graph: &'g Graph,
) -> HashMap<CallableId, &'g CallableNode> {
    let Some(file) = file else {
        return HashMap::new();
    };
    let new: Vec<&'g CallableNode> = graph
        .callables
        .values()
        .filter(|c| c.file == file && is_written(c))
        .collect();
    fn count<'a>(cs: &[&'a CallableNode]) -> HashMap<std::borrow::Cow<'a, str>, usize> {
        let mut out = HashMap::new();
        for c in cs {
            *out.entry(stable_name(&c.qualified_name)).or_default() += 1;
        }
        out
    }
    let (mut had, mut has) = (count(old), count(&new));
    // Whether a node is one more of its name than the other side has.
    fn one_more(
        c: &CallableNode,
        other: &mut HashMap<std::borrow::Cow<str>, usize>,
    ) -> bool {
        match other.get_mut(stable_name(&c.qualified_name).as_ref()) {
            Some(n) if *n > 0 => {
                *n -= 1;
                false
            }
            _ => true,
        }
    }
    let old: Vec<&CallableNode> = old
        .iter()
        .copied()
        .filter(|c| one_more(c, &mut has))
        .collect();
    let mut by_simple: HashMap<std::borrow::Cow<str>, Vec<&'g CallableNode>> =
        HashMap::new();
    for c in new.into_iter().filter(|c| one_more(c, &mut had)) {
        by_simple
            .entry(stable_name(&c.simple_name))
            .or_default()
            .push(c);
    }
    let mut pairs: Vec<(bool, usize, usize, usize, &'g CallableNode)> = Vec::new();
    for (i, o) in old.iter().enumerate() {
        for (j, n) in by_simple
            .get(stable_name(&o.simple_name).as_ref())
            .into_iter()
            .flatten()
            .enumerate()
        {
            let tail = common_tail(
                &stable_name(&o.qualified_name),
                &stable_name(&n.qualified_name),
            );
            pairs.push((kept(o), tail, i, j, n));
        }
    }
    pairs.sort_by_key(|&(kept, tail, i, j, _)| (std::cmp::Reverse((kept, tail)), i, j));
    let mut out: HashMap<CallableId, &'g CallableNode> = HashMap::new();
    let mut taken: HashSet<CallableId> = HashSet::new();
    for (_, _, i, _, n) in pairs {
        if !out.contains_key(&old[i].id) && taken.insert(n.id) {
            out.insert(old[i].id, n);
        }
    }
    out
}

/// The deleted nodes with the calls to and from them, their other ends
/// found in the analyzed tree.
fn collect(
    old: &Base,
    gone: &HashSet<CallableId>,
    diff: &SinceDiff,
    graph: &Graph,
    now: &Names,
    roots: &Roots,
    ids: &mut StableIds,
) -> Deleted {
    let mut out = Deleted::default();
    if gone.is_empty() {
        return out;
    }
    let files = files_now(graph);
    // Where a file of the base revision is now.
    let file_now = |f: FileId| -> Option<FileId> {
        let path = old.paths.get(&f)?;
        let to = match diff.old.get(path) {
            Some(o) => o.now.as_ref()?,
            None => path,
        };
        let abs = diff.toplevel.join(to);
        files.get(&abs.canonicalize().unwrap_or(abs)).copied()
    };
    let mut renamed: HashMap<FileId, HashMap<CallableId, &CallableNode>> = HashMap::new();
    let mut new_id: HashMap<CallableId, Option<CallableId>> = HashMap::new();

    // The surviving ends of the calls.
    for e in &old.graph.edges {
        let ends = [e.src, e.dst];
        if !ends.iter().any(|i| gone.contains(i)) {
            continue;
        }
        for id in ends {
            if gone.contains(&id) || new_id.contains_key(&id) {
                continue;
            }
            let c = &old.graph.callables[&id];
            let file = file_now(c.file);
            let same = now.get(&c.qualified_name);
            let here = || same.iter().filter(|n| Some(n.file) == file);
            let found = here()
                .min_by_key(|n| {
                    (
                        n.qualified_name != c.qualified_name,
                        n.signature_hint != c.signature_hint,
                    )
                })
                .or_else(|| (same.len() == 1).then(|| &same[0]))
                .map(|n| n.id)
                .or_else(|| {
                    // In a renamed file, or in a type that was renamed.
                    let file = file.filter(|_| is_written(c))?;
                    renamed
                        .entry(c.file)
                        .or_insert_with(|| {
                            let all: Vec<&CallableNode> = old
                                .graph
                                .callables
                                .values()
                                .filter(|o| o.file == c.file && is_written(o))
                                .collect();
                            same_in_file(
                                &all,
                                |o| !gone.contains(&o.id),
                                Some(file),
                                graph,
                            )
                        })
                        .get(&c.id)
                        .map(|n| n.id)
                });
            new_id.insert(id, found);
        }
    }

    // A deleted handler's entry, and an outside symbol only deleted code
    // called, went with it.
    let went_along = |c: &CallableNode| {
        matches!(
            c.synthetic_kind,
            Some(SyntheticKind::Entry | SyntheticKind::Exit)
        )
    };
    let mut new_file: HashMap<FileId, FileId> = HashMap::new();
    for c in old.graph.callables.values() {
        let is_gone = gone.contains(&c.id);
        let along = went_along(c) && new_id.get(&c.id) == Some(&None);
        if !is_gone && !along {
            continue;
        }
        let file = *new_file.entry(c.file).or_insert_with(|| {
            let rec = &old.graph.files[&c.file];
            // The record of a file that is still there describes it as it
            // is now; the node says it is the old revision's.
            if let Some(path) = old.paths.get(&c.file) {
                if let Some(id) = file_now(c.file)
                    && diff
                        .old
                        .get(path)
                        .is_none_or(|o| o.now.as_deref() == Some(path))
                {
                    return id;
                }
                let shown = roots.display(path);
                let id = ids.claim_file(rec.id, &shown.to_string_lossy());
                out.files.push(FileRecord {
                    id,
                    path: cgg_walk::portable_path(&shown),
                    parse_status: DELETED_PARSE_STATUS.into(),
                    ..rec.clone()
                });
                return id;
            }
            // `<framework-entry>` and the like: one record per run.
            if let Some(f) = graph.files.values().find(|f| f.path == rec.path) {
                return f.id;
            }
            let id = ids.claim_file(rec.id, &rec.path.to_string_lossy());
            out.files.push(FileRecord { id, ..rec.clone() });
            id
        });
        let id = ids.claim_callable(
            c.id,
            &c.language,
            &out_path(old, c.file),
            &c.qualified_name,
            &c.signature_hint,
        );
        new_id.insert(c.id, Some(id));
        out.nodes.push(CallableNode {
            id,
            file,
            deleted: true,
            ..c.clone()
        });
    }

    for e in &old.graph.edges {
        if !gone.contains(&e.src) && !gone.contains(&e.dst) {
            continue;
        }
        let end = |id: &CallableId| new_id.get(id).copied().flatten();
        if let (Some(src), Some(dst)) = (end(&e.src), end(&e.dst)) {
            out.edges.push(cgg_core::graph::CallEdge {
                src,
                dst,
                removed: true,
                ..e.clone()
            });
        }
    }
    out
}

fn out_path(old: &Base, file: FileId) -> String {
    match old.paths.get(&file) {
        Some(p) => p.to_string_lossy().into_owned(),
        None => old.graph.files[&file].path.to_string_lossy().into_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minted_name_loses_its_line() {
        assert_eq!(
            stable_name("app.handler_at_12.inner_at_7"),
            "app.handler_at_.inner_at_"
        );
        assert_eq!(stable_name("a.look_at_me"), "a.look_at_me");
    }

    #[test]
    fn a_name_loses_its_type_arguments() {
        assert_eq!(stable_name("m::Reader<'_>::get"), "m::Reader::get");
        assert_eq!(stable_name("m::F<Vec<A>, fn() -> B>::x"), "m::F::x");
        for kept in [
            "A::operator<",
            "A::operator<<",
            "<framework-entry>::x",
            "a<b",
        ] {
            assert_eq!(stable_name(kept), kept);
        }
    }

    #[test]
    fn removed_lines_counts_the_overlap() {
        assert_eq!(removed_lines((5, 10), &[(1, 5), (8, 20)]), 4);
        assert_eq!(removed_lines((5, 10), &[(1, 4), (11, 12)]), 0);
    }

    #[test]
    fn a_name_is_a_word_of_its_line() {
        assert!(holds_word(b"def run(self):", b"run"));
        assert!(!holds_word(b"def rerun(self):", b"run"));
        assert!(!holds_word(b"def run_all(self):", b"run"));
        assert!(holds_word(b"x.operator+(y)", b"operator+"));
    }

    #[test]
    fn the_shared_end_of_two_names() {
        assert_eq!(common_tail("pkg.old.A.run", "pkg.new.A.run"), 2);
        assert_eq!(common_tail("a::b::f", "c::f"), 1);
    }
}
