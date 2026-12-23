//! Directory walker.
//!
//! Produces a stream of [`FileCandidate`]s plus [`Skip`] records for
//! every path that was discovered but not analyzed. Both are rolled
//! up into the audit log.
//!
//! Behavior layers (each layer may reject a path):
//!
//! 1. Built-in deny directories: `node_modules`, `.venv`, `venv`,
//!    `site-packages`, `vendor`, `target`, `build`, `bin`, `obj`,
//!    `dist`, `.git`, `.gradle`, `.cargo`, `__pycache__`, `.next`,
//!    `.nuxt`. Matched by exact directory name anywhere below the
//!    root: the directories a tree sits in, and the root itself, are
//!    never the tree's own (`cgg ~/build/proj` analyzes `proj`).
//!    A name listed in [`WalkConfig::allow_dirs`] is removed from the
//!    list for this run — the caller's explicit decision to analyze
//!    vendored or generated code it knows to be real source.
//! 2. `.gitignore` walked up the tree (via [`ignore`] defaults).
//! 3. `.cggignore` parsed at every directory boundary
//!    (gitignore-syntax). Ignore files above the root apply to the paths
//!    below it that their patterns match (`*.gen.ts`, `dist/`); one that
//!    names the root or a directory holding it (`proj/`) never hides the
//!    root the user asked for. Both are matched on the root's absolute
//!    path, so every spelling of the root walks the same files.
//! 4. Symlink-out-of-root detection.
//! 5. Binary-content heuristic (first 8KB: NUL byte present).
//! 6. Minified-source heuristic, **only when
//!    [`WalkConfig::skip_minified`] is set**, and then for
//!    `.js`/`.mjs`/`.cjs`/`.css` only: a `name.min.<ext>` filename, or
//!    an average line length over 2,000 bytes on the same 8KB probe
//!    used for the binary check. Bundled/minified files carry no
//!    useful callable structure and dominate wall time on a
//!    mixed-language tree — but they are still real, parseable source,
//!    so dropping them is the caller's decision and never the
//!    walker's. Off by default; every other layer above is
//!    unconditional.
//!
//! Unrecognized extensions are *not* filtered here — the walker emits
//! them with `language=None` and later stages (language detector)
//! classify them as `skip_reason: unknown-extension` in the audit.
//!
//! Every skip is reported so nothing is silently dropped.

#![deny(missing_debug_implementations)]
#![warn(unreachable_pub)]

use anyhow::{Context, Result};
use ignore::WalkBuilder;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use cgg_core::audit::SkipReason;

/// Directory segments that are always excluded regardless of user
/// configuration, minus whatever [`WalkConfig::allow_dirs`] removes.
pub const BUILTIN_DENY_DIRS: &[&str] = &[
    "node_modules",
    ".venv",
    "venv",
    "site-packages",
    "vendor",
    "target",
    "build",
    "bin",
    "obj",
    "dist",
    ".git",
    ".gradle",
    ".cargo",
    "__pycache__",
    ".next",
    ".nuxt",
];

/// Bytes read from each file head for the binary-content and
/// minified-source heuristics.
const BINARY_SNIFF_BYTES: usize = 8 * 1024;

/// Extensions eligible for the minified-source heuristic (VERIFIED
/// §1k / §3.11). Deliberately narrow: these are the languages that
/// have a `.min.<ext>` build-artifact convention and where an
/// extreme average line length is a hard signal of bundled output
/// rather than of dense hand-written source.
const MINIFIABLE_EXTS: &[&str] = &["js", "mjs", "cjs", "css"];

/// Average bytes-per-line above which a minifiable-extension file is
/// treated as minified, even without a `.min.<ext>` filename.
const MINIFIED_AVG_LINE_LEN: usize = 2000;

/// A file the walker has decided to pass on to language detection.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FileCandidate {
    pub path: PathBuf,
    pub size_bytes: u64,
}

/// A file discovered but excluded from analysis.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Skip {
    pub path: PathBuf,
    pub reason: SkipReason,
}

/// Walker result combining produced candidates and skipped entries.
#[derive(Clone, Debug, Default)]
pub struct WalkOutcome {
    pub candidates: Vec<FileCandidate>,
    pub skips: Vec<Skip>,
}

impl WalkOutcome {
    pub fn is_empty(&self) -> bool {
        self.candidates.is_empty() && self.skips.is_empty()
    }
}

/// Configuration for [`walk`].
#[derive(Clone, Debug)]
pub struct WalkConfig {
    /// Roots to scan. Each must exist.
    pub roots: Vec<PathBuf>,
    /// Additional ignore file applied on top of built-ins + gitignore
    /// + .cggignore.
    pub extra_ignore_file: Option<PathBuf>,
    /// Follow symlinks. We still reject symlinks whose canonicalized
    /// target lies outside any root.
    pub follow_symlinks: bool,
    /// Byte threshold; files larger than this are skipped with
    /// `SkipReason::TooLarge`. `None` disables the check.
    pub max_file_size: Option<u64>,
    /// Apply the minified-source heuristic (`SkipReason::Minified`).
    ///
    /// **Default `false`**, unlike every other check here. The others
    /// reject files cgg cannot usefully analyze at all — too large to
    /// hold, binary, ignored by the user's own rules. A minified
    /// bundle is none of those: it is real source that parses, and
    /// skipping it removes callables the caller never asked to lose.
    /// So this one is opt-in, matching the rest of cgg's
    /// graph-content switches.
    pub skip_minified: bool,
    /// Directory names removed from [`BUILTIN_DENY_DIRS`] for this
    /// walk, by exact component match — the same match the deny list
    /// itself applies. An allow-set is the caller's answer to a deny
    /// list that has no per-project override: `vendor/` holds build
    /// artifacts nine times out of ten, and vendored real source the
    /// tenth. Naming a directory here is the caller vouching for that
    /// tenth case. Names not on the deny list are no-ops; `.git`
    /// stays denied regardless, since nothing in it is project
    /// source under any convention.
    pub allow_dirs: Vec<String>,
}

impl Default for WalkConfig {
    fn default() -> Self {
        Self {
            roots: Vec::new(),
            extra_ignore_file: None,
            follow_symlinks: false,
            // 25 MiB — anything bigger is almost certainly generated.
            max_file_size: Some(25 * 1024 * 1024),
            // Opt-in: the default walk analyzes every file it can parse.
            skip_minified: false,
            // Empty: the deny list is intact unless the caller names
            // directories to remove from it.
            allow_dirs: Vec::new(),
        }
    }
}

/// Walk every root and return candidates + skips.
pub fn walk(cfg: &WalkConfig) -> Result<WalkOutcome> {
    let mut out = WalkOutcome::default();
    let canonical_roots: Vec<PathBuf> = cfg
        .roots
        .iter()
        .map(|p| {
            fs::canonicalize(p)
                .with_context(|| format!("canonicalizing input path {}", p.display()))
        })
        .collect::<Result<_>>()?;

    for (root, canon) in cfg.roots.iter().zip(canonical_roots.iter()) {
        walk_one(&walk_root(root), canon, cfg, &mut out)?;
    }

    // One normalization point for every path cgg reports: everything
    // downstream (graph, audit, ids, every output format and binding)
    // takes its paths from here.
    for c in &mut out.candidates {
        c.path = portable_path(&c.path);
    }
    for s in &mut out.skips {
        s.path = portable_path(&s.path);
    }

    Ok(out)
}

/// The root the walker composes file paths from: `root` with `x/..`
/// pairs folded (`/a/b/../x` walks as `/a/x`) when that names the same
/// directory, which it does unless a folded segment is a symlink.
///
/// Every consumer that joins a relative import onto a file's directory
/// folds `..` lexically, so a file path still holding `b/..` matched no
/// import. A leading `..` (`../x`) has nothing to fold into and stays;
/// `.` segments are dropped later, by [`portable_path`]. Callers that
/// strip the root back off a file path (stable ids) must strip this form.
pub fn walk_root(root: &Path) -> PathBuf {
    use std::path::Component;
    let mut clean = PathBuf::new();
    for c in root.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(clean.components().next_back(), Some(Component::Normal(_))) {
                    clean.pop();
                } else if !matches!(
                    clean.components().next_back(),
                    Some(Component::RootDir | Component::Prefix(_))
                ) {
                    clean.push("..");
                }
            }
            other => clean.push(other.as_os_str()),
        }
    }
    if clean.as_os_str().is_empty() {
        clean.push(".");
    }
    if clean == root {
        return clean;
    }
    match (fs::canonicalize(&clean), fs::canonicalize(root)) {
        (Ok(a), Ok(b)) if a == b => clean,
        _ => root.to_path_buf(),
    }
}

/// The path as cgg reports it: `/`-separated on every platform.
///
/// On Windows the walker yields native `\` paths, so the same tree gave
/// different paths in every output — and, because stable ids hash the
/// relative path, different ids — than on Linux and macOS. Windows file
/// APIs accept `/`, so the normalized path still opens. A `\\?\C:\…`
/// verbatim prefix is dropped first, because verbatim paths are the one
/// form that does not accept `/` (std re-adds it internally for long
/// paths). `\\?\UNC\…` and device paths are left untouched.
///
/// Elsewhere `\` is an ordinary file-name byte and must not be rewritten.
///
/// On every platform the path is also cleaned of `.` segments and doubled
/// or trailing separators (`./x/a.ts`, `x//a.ts` and `x/./a.ts` all become
/// `x/a.ts`); `..` is kept, since resolving it lexically is wrong through a
/// symlink. The walker composes file paths from the root as typed, and
/// every consumer that joins a relative import onto a file's directory
/// normalizes the result, so `cgg ./x` gave file paths no normalized import
/// path could ever equal: a relative import resolved to nothing and the
/// resolver fell back to every same-named definition. Cleaning here, at the
/// one point every reported path passes through, makes the root's spelling
/// irrelevant to the graph.
pub fn portable_path(path: &Path) -> PathBuf {
    if cfg!(windows) {
        match path.to_str() {
            Some(s) => PathBuf::from(portable_windows_str(s)),
            None => path.to_path_buf(),
        }
    } else {
        // On Unix `components()` already folds doubled, trailing and
        // interior `.` separators; only a leading `.` survives it.
        path.components()
            .filter(|c| !matches!(c, std::path::Component::CurDir))
            .collect()
    }
}

/// `s` (already `/`-separated) without `.` segments or empty ones, keeping
/// a leading `/` or `//` (UNC). The string twin of the Unix component
/// cleanup in [`portable_path`], so it is tested on every host.
fn drop_cur_dirs(s: &str) -> String {
    let lead = if s.starts_with("//") {
        "//"
    } else if s.starts_with('/') {
        "/"
    } else {
        ""
    };
    let body: Vec<&str> = s
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    format!("{lead}{}", body.join("/"))
}

/// The string half of [`portable_path`] for a Windows path, kept
/// platform-independent so it is tested on every host.
pub fn portable_windows_str(s: &str) -> String {
    let s = match s.strip_prefix(r"\\?\") {
        // `\\?\C:\…` — a plain drive path in verbatim form.
        Some(rest)
            if rest.len() >= 2
                && rest.as_bytes()[0].is_ascii_alphabetic()
                && rest.as_bytes()[1] == b':' =>
        {
            rest
        }
        // `\\?\UNC\…`, `\\?\Volume{…}` and friends must stay verbatim.
        Some(_) => return s.to_string(),
        None => s,
    };
    drop_cur_dirs(&s.replace('\\', "/"))
}

fn walk_one(
    display_root: &Path,
    canonical_root: &Path,
    cfg: &WalkConfig,
    out: &mut WalkOutcome,
) -> Result<()> {
    // If the user passed a file directly, short-circuit: still apply
    // the per-file checks so single-file audits stay consistent. The
    // deny list is not one of them: it names directories *inside* a
    // tree, and every directory of a file named as a root lies above it
    // (`cgg vendor/x.py` asks for exactly that file).
    if display_root.is_file() {
        if let Some(skip) = classify_file(display_root, cfg)? {
            out.skips.push(skip);
        } else {
            push_candidate(display_root, out)?;
        }
        return Ok(());
    }

    // Walk the root's absolute form and report each file under the root
    // as typed. Every ignore file — the tree's own, its parents', the
    // `--ignore-file` — then matches one spelling of each path, whatever
    // the root's: the `ignore` crate strips an ignore file's directory
    // off a path only when the path is written under it, so a relative
    // walk matched an ignore file elsewhere against the path as typed.
    // Not canonicalised: symlinks stay as written, and on Windows the
    // path keeps its drive form instead of a `\\?\` verbatim one.
    let abs_root =
        std::path::absolute(display_root).unwrap_or_else(|_| display_root.to_path_buf());
    let mut builder = tree_walker(&abs_root, canonical_root, cfg, None);

    // Sort, or the graph depends on readdir order.
    //
    // Without this the walker yields whatever order the filesystem hands
    // back, which differs between machines for byte-identical trees.
    // Node ids are positional, so the same commit produced a different
    // `C0`/`C1`/… assignment and a different declaration order on each
    // one — caught by running the same fixture through five distribution
    // channels in five containers and getting three distinct graphs.
    //
    // `--jobs` determinism never saw this: it varies thread count against
    // one directory on one host, where readdir order is a constant.
    // "Deterministic" and "diffable in a PR" both mean across machines,
    // not just across runs.
    builder.sort_by_file_path(std::path::Path::cmp);

    for entry in builder.build() {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                // ignore-crate errors don't expose a uniform path
                // accessor; extract one if the variant carries one,
                // otherwise fall back to the root path.
                let path = extract_err_path(&err)
                    .map(|p| as_typed(&p, &abs_root, display_root))
                    .unwrap_or_else(|| display_root.to_path_buf());
                out.skips.push(Skip {
                    path,
                    reason: SkipReason::ParseError(err.to_string()),
                });
                continue;
            }
        };

        // Directories that aren't root are handled implicitly by the
        // walker descending into them. We only act on files.
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }

        let typed = as_typed(entry.path(), &abs_root, display_root);
        let path = typed.as_path();

        // Built-in deny check, on the part of the path below the root
        // only: the directories the tree sits in (`~/build/proj`, a
        // checkout under some `target/`) are not the tree's, and the
        // root itself is what the user asked for.
        let below_root = entry.path().strip_prefix(&abs_root).unwrap_or(entry.path());
        if let Some(reason) = builtin_reason(below_root, &cfg.allow_dirs) {
            out.skips.push(Skip {
                path: path.to_path_buf(),
                reason,
            });
            continue;
        }

        // Symlink-out-of-root check.
        if entry.file_type().map(|ft| ft.is_symlink()).unwrap_or(false)
            || is_symlink_chain(path)
        {
            match fs::canonicalize(path) {
                Ok(target) => {
                    if !target.starts_with(canonical_root) {
                        out.skips.push(Skip {
                            path: path.to_path_buf(),
                            reason: SkipReason::SymlinkOutsideRoot,
                        });
                        continue;
                    }
                }
                Err(err) => {
                    out.skips.push(Skip {
                        path: path.to_path_buf(),
                        reason: SkipReason::ParseError(err.to_string()),
                    });
                    continue;
                }
            }
        }

        if let Some(skip) = classify_file(path, cfg)? {
            out.skips.push(skip);
        } else {
            push_candidate(path, out)?;
        }
    }

    Ok(())
}

/// Which entries a walk visits: the path, and whether it is a directory.
type Accept = Box<dyn Fn(&Path, bool) -> bool + Send + Sync>;

/// The walker of one directory root. With `only`, git's ignore files are not
/// read and just the entries `only` accepts are visited; every other rule
/// stands.
fn tree_walker(
    abs_root: &Path,
    canonical_root: &Path,
    cfg: &WalkConfig,
    only: Option<Accept>,
) -> WalkBuilder {
    let mut builder = WalkBuilder::new(abs_root);
    builder
        .hidden(false)
        .git_ignore(only.is_none())
        .git_global(false)
        .git_exclude(only.is_none())
        .parents(true)
        .follow_links(cfg.follow_symlinks)
        .add_custom_ignore_filename(".cggignore");
    let explicit = cfg
        .extra_ignore_file
        .as_ref()
        .map(|extra| ExplicitIgnore::new(extra, abs_root, canonical_root));
    if explicit.is_some() || only.is_some() {
        let root = abs_root.to_path_buf();
        builder.filter_entry(move |e| {
            let rel = e.path().strip_prefix(&root).unwrap_or(e.path());
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            explicit.as_ref().is_none_or(|x| !x.ignores(rel, is_dir))
                && only.as_ref().is_none_or(|accept| accept(e.path(), is_dir))
        });
    }
    builder
}

/// The files called one of `names` that only git's ignore files kept out of
/// `walked`, in the directories that hold (or lead to) a walked file.
///
/// `.gitignore` says what git does not add by itself; a manifest matched
/// by it can be committed all the same (`**/package.json` beside a build
/// that writes others), and it names the package of the sources around it.
/// `.cggignore`, `.ignore`, `--ignore-file`, the deny list and the symlink
/// rule still hold.
pub fn gitignored_manifests(
    cfg: &WalkConfig,
    walked: &WalkOutcome,
    names: &[&str],
) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for root in &cfg.roots {
        let display_root = walk_root(root);
        if display_root.is_file() {
            continue;
        }
        let canonical_root = fs::canonicalize(root)
            .with_context(|| format!("canonicalizing input path {}", root.display()))?;
        let abs_root =
            std::path::absolute(&display_root).unwrap_or_else(|_| display_root.clone());
        let files: HashSet<PathBuf> = walked
            .candidates
            .iter()
            .filter_map(|c| std::path::absolute(&c.path).ok())
            .filter(|p| p.starts_with(&abs_root))
            .collect();
        let own = files
            .iter()
            .filter(|p| p.file_name().is_some_and(|n| n == ".gitignore"))
            .cloned();
        if !own
            .chain(gitignores_above(&abs_root))
            .any(|f| may_ignore(&f, names))
        {
            continue;
        }
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        for f in &files {
            for d in f.ancestors().skip(1) {
                if !d.starts_with(&abs_root) || !dirs.insert(d.to_path_buf()) {
                    break;
                }
            }
        }
        let wanted: Vec<String> = names.iter().map(|n| n.to_string()).collect();
        let accept: Accept = Box::new(move |path, is_dir| {
            if is_dir {
                dirs.contains(path)
            } else {
                path.file_name()
                    .is_some_and(|n| wanted.iter().any(|w| n == w.as_str()))
            }
        });
        let mut builder = tree_walker(&abs_root, &canonical_root, cfg, Some(accept));
        builder.sort_by_file_path(Path::cmp);
        for entry in builder.build().flatten() {
            let path = entry.path();
            let below_root = path.strip_prefix(&abs_root).unwrap_or(path);
            if entry.file_type().is_some_and(|t| t.is_file())
                && !files.contains(path)
                && !is_symlink_chain(path)
                && builtin_reason(below_root, &cfg.allow_dirs).is_none()
            {
                out.push(portable_path(&as_typed(path, &abs_root, &display_root)));
            }
        }
    }
    Ok(out)
}

/// The `.gitignore` files above `dir`, up to its repository's root.
fn gitignores_above(dir: &Path) -> Vec<PathBuf> {
    let above: Vec<&Path> = dir.ancestors().collect();
    let Some(repo) = above.iter().position(|d| d.join(".git").exists()) else {
        return Vec::new();
    };
    above[..=repo]
        .iter()
        .skip(1)
        .map(|d| d.join(".gitignore"))
        .filter(|f| f.is_file())
        .collect()
}

/// Whether a line of the ignore file `path` can match a file called one of
/// `names`, judged by the line's last segment.
fn may_ignore(path: &Path, names: &[&str]) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let mut b = ignore::gitignore::GitignoreBuilder::new("");
    for line in text.lines().map(str::trim) {
        if line.starts_with(['#', '!']) || line.ends_with('/') {
            continue;
        }
        let last = line.rsplit('/').next().unwrap_or(line);
        let _ = b.add_line(None, last);
    }
    b.build()
        .is_ok_and(|m| names.iter().any(|n| m.matched(n, false).is_ignore()))
}

/// `walked` (a path under `abs_root`) as the root was typed:
/// `display_root` joined with the part below `abs_root`.
fn as_typed(walked: &Path, abs_root: &Path, display_root: &Path) -> PathBuf {
    match walked.strip_prefix(abs_root) {
        Ok(rest) if rest.as_os_str().is_empty() => display_root.to_path_buf(),
        Ok(rest) => display_root.join(rest),
        Err(_) => walked.to_path_buf(),
    }
}

/// The `--ignore-file` matcher, read like a `.gitignore` sitting in the
/// directory that holds the file when that directory holds the root too
/// (`cgg src --ignore-file .cgg-ignore`), and otherwise like one at the
/// root (`cgg . --ignore-file ci/cgg.ignore`, a shared file elsewhere):
/// the anchored patterns (`/gen`, `src/gen/`) name paths of the tree it
/// applies to either way. Decided on canonical paths, so the spelling of
/// the root and of the file changes nothing.
#[derive(Debug)]
struct ExplicitIgnore {
    matcher: ignore::gitignore::Gitignore,
    /// The root's path below the file's directory (empty when the file
    /// is read at the root), prefixed to each path below the root.
    prefix: PathBuf,
}

impl ExplicitIgnore {
    fn new(file: &Path, abs_root: &Path, canonical_root: &Path) -> Self {
        let file_dir = std::path::absolute(file)
            .ok()
            .and_then(|f| f.parent().map(Path::to_path_buf))
            .and_then(|d| fs::canonicalize(d).ok());
        let prefix = file_dir
            .as_deref()
            .and_then(|d| canonical_root.strip_prefix(d).ok())
            .map(Path::to_path_buf)
            .unwrap_or_default();
        // Matched with relative paths only, so the builder's root is never
        // stripped from one; it is the root for the error messages.
        let mut b = ignore::gitignore::GitignoreBuilder::new(abs_root);
        // A malformed line is skipped, as the `ignore` crate's own
        // `add_ignore` skips it.
        let _ = b.add(file);
        let matcher = b
            .build()
            .unwrap_or_else(|_| ignore::gitignore::Gitignore::empty());
        Self { matcher, prefix }
    }

    /// Whether the file ignores `rel`, a path below the root.
    fn ignores(&self, rel: &Path, is_dir: bool) -> bool {
        if rel.as_os_str().is_empty() {
            return false;
        }
        self.matcher
            .matched(self.prefix.join(rel), is_dir)
            .is_ignore()
    }
}

fn push_candidate(path: &Path, out: &mut WalkOutcome) -> Result<()> {
    let md = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    out.candidates.push(FileCandidate {
        path: path.to_path_buf(),
        size_bytes: md.len(),
    });
    Ok(())
}

fn is_symlink_chain(p: &Path) -> bool {
    fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
}

/// Return a skip reason if the file fails a per-file check
/// (size, minified-filename, binary sniffing, minified-line-length).
/// Returns `None` if the file is acceptable.
///
/// Both minified checks are gated on [`WalkConfig::skip_minified`];
/// the rest are unconditional.
fn classify_file(path: &Path, cfg: &WalkConfig) -> Result<Option<Skip>> {
    let md = fs::metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if let Some(max) = cfg.max_file_size
        && md.len() > max
    {
        return Ok(Some(Skip {
            path: path.to_path_buf(),
            reason: SkipReason::TooLarge,
        }));
    }

    // `None` when the caller did not ask for the heuristic, so both
    // branches below fall through and nothing pays for the check.
    let minifiable_ext = if cfg.skip_minified {
        minifiable_extension(path)
    } else {
        None
    };

    // The filename convention is decided from the path alone, before
    // any read — cheapest check first.
    if let Some(ext) = minifiable_ext
        && has_min_dot_extension(path, ext)
    {
        return Ok(Some(Skip {
            path: path.to_path_buf(),
            reason: SkipReason::Minified,
        }));
    }

    // One probe read serves both the binary heuristic and the
    // average-line-length heuristic below.
    let probe = read_probe(path)?;
    if probe.contains(&0) {
        return Ok(Some(Skip {
            path: path.to_path_buf(),
            reason: SkipReason::Binary,
        }));
    }

    if minifiable_ext.is_some() && average_line_len(&probe) > MINIFIED_AVG_LINE_LEN {
        return Ok(Some(Skip {
            path: path.to_path_buf(),
            reason: SkipReason::Minified,
        }));
    }

    Ok(None)
}

/// Read up to [`BINARY_SNIFF_BYTES`] from the head of `path`.
fn read_probe(path: &Path) -> Result<Vec<u8>> {
    let mut buf = [0u8; BINARY_SNIFF_BYTES];
    let mut f =
        fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let n = f
        .read(&mut buf)
        .with_context(|| format!("read {}", path.display()))?;
    Ok(buf[..n].to_vec())
}

/// The file's extension, if it is one of [`MINIFIABLE_EXTS`].
fn minifiable_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?;
    MINIFIABLE_EXTS.iter().find(|&&e| e == ext).copied()
}

/// `name.min.<ext>` — the filename convention bundlers use to mark an
/// already-minified build artifact.
fn has_min_dot_extension(path: &Path, ext: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(&format!(".min.{ext}")))
}

/// Average bytes-per-line over `buf` (bytes/lines). A buffer with no
/// newline counts as one line, so a single unbroken minified line is
/// measured at its own full length rather than dividing by zero.
fn average_line_len(buf: &[u8]) -> usize {
    if buf.is_empty() {
        return 0;
    }
    let lines = buf.iter().filter(|&&b| b == b'\n').count().max(1);
    buf.len() / lines
}

/// Match any component of `path` against the built-in deny list,
/// minus the names `allow_dirs` removes. `.git` is exempt from the
/// allow-set: its contents are VCS internals, not project source
/// under any convention, and the rest of the pipeline only gets
/// noise from them.
fn builtin_reason(path: &Path, allow_dirs: &[String]) -> Option<SkipReason> {
    for comp in path.components() {
        if let Some(name) = comp.as_os_str().to_str()
            && BUILTIN_DENY_DIRS.contains(&name)
            && (name == ".git" || !allow_dirs.iter().any(|a| a == name))
        {
            return Some(SkipReason::Builtin(name.to_string()));
        }
    }
    None
}

/// Walk an [`ignore::Error`] tree looking for a `WithPath { path, .. }`
/// layer; return the first path found, if any.
fn extract_err_path(err: &ignore::Error) -> Option<PathBuf> {
    use ignore::Error as E;
    match err {
        E::WithPath { path, .. } => Some(path.clone()),
        E::WithLineNumber { err, .. } => extract_err_path(err),
        E::WithDepth { err, .. } => extract_err_path(err),
        E::Partial(list) => list.iter().find_map(extract_err_path),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::Write;
    use tempfile::TempDir;

    #[test]
    fn windows_paths_report_with_forward_slashes() {
        let p = portable_windows_str;
        assert_eq!(
            p(r"C:\Users\me\repo\lib\one.sh"),
            "C:/Users/me/repo/lib/one.sh"
        );
        assert_eq!(p(r"repo\src\main.rs"), "repo/src/main.rs");
        assert_eq!(p(r".\src\main.rs"), "src/main.rs");
        assert_eq!(p(r"repo\.\src\\main.rs"), "repo/src/main.rs");
        assert_eq!(p(r"..\repo\a.rs"), "../repo/a.rs");
        assert_eq!(p("already/portable.rs"), "already/portable.rs");
        // A verbatim drive path drops its prefix: verbatim forbids `/`.
        assert_eq!(p(r"\\?\C:\repo\a.rs"), "C:/repo/a.rs");
        // Verbatim UNC and device paths cannot be rewritten at all.
        assert_eq!(p(r"\\?\UNC\srv\share\a.rs"), r"\\?\UNC\srv\share\a.rs");
        assert_eq!(p(r"\\?\Volume{0}\a.rs"), r"\\?\Volume{0}\a.rs");
        // A plain UNC path is fine with `/`.
        assert_eq!(p(r"\\srv\share\a.rs"), "//srv/share/a.rs");
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_is_a_file_name_byte_on_unix() {
        let p = Path::new(r"dir/odd\name.rs");
        assert_eq!(portable_path(p), p);
    }

    #[test]
    fn the_root_spelling_does_not_reach_the_path() {
        for (given, want) in [
            ("./x/a.ts", "x/a.ts"),
            ("x/./a.ts", "x/a.ts"),
            ("x//a.ts", "x/a.ts"),
            ("../x/a.ts", "../x/a.ts"),
            ("/abs/./x/a.ts", "/abs/x/a.ts"),
            (".", ""),
        ] {
            assert_eq!(portable_path(Path::new(given)), Path::new(want), "{given}");
            assert_eq!(drop_cur_dirs(given), want, "{given}");
        }
    }

    fn write(dir: &Path, name: &str, body: &[u8]) {
        let p = dir.join(name);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::File::create(&p).unwrap().write_all(body).unwrap();
    }

    #[test]
    fn discovers_plain_files() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "a.py", b"print('hi')\n");
        write(tmp.path(), "b.rs", b"fn x() {}\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert_eq!(out.candidates.len(), 2);
        assert!(out.skips.is_empty());
    }

    #[test]
    fn builtin_deny_skips_node_modules_and_target() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "src/a.rs", b"fn x() {}\n");
        write(
            tmp.path(),
            "node_modules/lodash.js",
            b"module.exports={};\n",
        );
        write(tmp.path(), "target/debug/out.bin", b"binary-looking\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(out.candidates.iter().any(|c| c.path.ends_with("a.rs")));
        assert!(
            out.skips.iter().any(
                |s| matches!(&s.reason, SkipReason::Builtin(d) if d == "node_modules")
            )
        );
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(&s.reason, SkipReason::Builtin(d) if d == "target"))
        );
    }

    #[test]
    fn allow_dir_re_enables_a_denied_dir() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "src/a.rs", b"fn x() {}\n");
        write(tmp.path(), "vendor/dep.rs", b"fn dep() {}\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            allow_dirs: vec!["vendor".to_string()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(out.candidates.iter().any(|c| c.path.ends_with("dep.rs")));
        // No skip record at all: an allowed directory never ran the
        // deny check, so there is nothing to report.
        assert!(out.skips.is_empty());
    }

    #[test]
    fn allow_dir_leaves_every_other_denied_dir_deny() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "vendor/dep.rs", b"fn dep() {}\n");
        write(
            tmp.path(),
            "node_modules/lodash.js",
            b"module.exports={};\n",
        );
        write(tmp.path(), "target/debug/out.rs", b"fn out() {}\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            allow_dirs: vec!["vendor".to_string()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(out.candidates.iter().any(|c| c.path.ends_with("dep.rs")));
        assert!(
            out.skips.iter().any(
                |s| matches!(&s.reason, SkipReason::Builtin(d) if d == "node_modules")
            )
        );
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(&s.reason, SkipReason::Builtin(d) if d == "target"))
        );
    }

    #[test]
    fn allow_dir_cannot_re_enable_git() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), ".git/config", b"[core]\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            allow_dirs: vec![".git".to_string()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(!out.candidates.iter().any(|c| c.path.ends_with("config")));
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(&s.reason, SkipReason::Builtin(d) if d == ".git"))
        );
    }

    #[test]
    fn allow_dir_name_not_on_deny_list_is_a_noop() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "src/a.rs", b"fn x() {}\n");
        write(tmp.path(), "vendor/dep.rs", b"fn dep() {}\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            allow_dirs: vec!["third_party".to_string()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(out.candidates.iter().any(|c| c.path.ends_with("a.rs")));
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(&s.reason, SkipReason::Builtin(d) if d == "vendor"))
        );
    }

    #[test]
    fn cggignore_is_honored() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "keep.py", b"pass\n");
        write(tmp.path(), "drop.py", b"pass\n");
        write(tmp.path(), ".cggignore", b"drop.py\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        let kept: Vec<_> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(kept.contains(&"keep.py".to_string()));
        assert!(!kept.contains(&"drop.py".to_string()));
        // Note: `.cggignore` itself is currently emitted as a
        // candidate because it isn't a source extension — the
        // language detector (Task 3) handles unknown-extension skips.
    }

    /// A manifest a `.gitignore` matches is found again beside walked
    /// sources only, and never past the user's own ignore files.
    #[test]
    fn gitignored_manifests_beside_walked_files() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir(tmp.path().join(".git")).unwrap();
        write(tmp.path(), "a/.gitignore", b"**/package.json\nout/\n");
        write(tmp.path(), "a/package.json", b"{}");
        write(tmp.path(), "a/other.json", b"{}");
        write(tmp.path(), "a/src/x.ts", b"x\n");
        write(tmp.path(), "a/out/package.json", b"{}");
        write(tmp.path(), "a/node_modules/m/package.json", b"{}");
        write(tmp.path(), "a/mine/y.ts", b"y\n");
        write(tmp.path(), "a/mine/package.json", b"{}");
        write(tmp.path(), "a/mine/.cggignore", b"package.json\n");
        let find = |root: PathBuf| {
            let cfg = WalkConfig {
                roots: vec![root],
                ..Default::default()
            };
            let walked = walk(&cfg).unwrap();
            assert!(
                !walked
                    .candidates
                    .iter()
                    .any(|c| c.path.ends_with("package.json"))
            );
            gitignored_manifests(&cfg, &walked, &["package.json"]).unwrap()
        };
        let want = [portable_path(&tmp.path().join("a/package.json"))];
        assert_eq!(find(tmp.path().to_path_buf()), want);
        assert_eq!(find(tmp.path().join("a")), want);
        // Nothing can match a manifest: no second walk, no result.
        write(tmp.path(), "a/.gitignore", b"*.log\n!package.json\ndist/\n");
        assert!(!may_ignore(
            &tmp.path().join("a/.gitignore"),
            &["package.json"]
        ));
    }

    #[test]
    fn gitignore_is_honored() {
        let tmp = TempDir::new().unwrap();
        // Initialize a minimal git dir so .gitignore activates.
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        write(tmp.path(), ".gitignore", b"secret.py\n");
        write(tmp.path(), "secret.py", b"pw='1'\n");
        write(tmp.path(), "visible.py", b"pass\n");

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        let kept: Vec<_> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(kept.contains(&"visible.py".to_string()));
        assert!(!kept.contains(&"secret.py".to_string()));
    }

    #[test]
    fn binary_file_is_skipped() {
        let tmp = TempDir::new().unwrap();
        // NUL byte inside -> binary heuristic trips.
        write(tmp.path(), "blob.dat", b"head\x00tail");
        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(s.reason, SkipReason::Binary))
        );
    }

    #[test]
    fn too_large_is_skipped() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "big.py", &vec![b'a'; 32 * 1024]);
        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            // 16 KiB cap for the test
            max_file_size: Some(16 * 1024),
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert!(
            out.skips
                .iter()
                .any(|s| matches!(s.reason, SkipReason::TooLarge))
        );
    }

    /// Write the three-file minified fixture: a `.min.js` by name, a
    /// `.js` whose single 3,000-byte line trips the average-line-length
    /// rule, and an ordinary multi-line `.js` that must survive both.
    fn minified_fixture() -> TempDir {
        let tmp = TempDir::new().unwrap();
        // Filename convention: `name.min.<ext>`.
        write(tmp.path(), "a.min.js", b"function f(){return 1}\n");
        // No `.min.` in the name, but a single 3,000-byte line — over
        // the 2,000-byte average-line-length threshold on the probe.
        let long_line: Vec<u8> = vec![b'x'; 3000];
        write(tmp.path(), "b.js", &long_line);
        // Ordinary multi-line source: must NOT be skipped either way.
        write(
            tmp.path(),
            "c.js",
            b"function add(a, b) {\n  return a + b;\n}\n",
        );
        tmp
    }

    /// The default walk analyzes minified files like any other source.
    ///
    /// The heuristic is accurate, and that is exactly why this test
    /// exists: an accurate filter that nobody switched on still removes
    /// callables the caller never agreed to lose. Every other cgg
    /// switch that changes what lands in the graph is opt-in, and this
    /// is the only one that *removes*.
    #[test]
    fn minified_files_are_analyzed_by_default() {
        let tmp = minified_fixture();
        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();

        assert!(
            !out.skips
                .iter()
                .any(|s| matches!(s.reason, SkipReason::Minified)),
            "no file may be skipped as Minified without --skip-minified; \
             skips: {:?}",
            out.skips
        );
        let analyzed: Vec<String> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        for want in ["a.min.js", "b.js", "c.js"] {
            assert!(
                analyzed.contains(&want.to_string()),
                "{want} must be analyzed at the default; analyzed: {analyzed:?}"
            );
        }
    }

    /// VERIFIED §1k / §3.11 (change c9): with `skip_minified` set, a
    /// `.min.js` filename and an extreme-average-line-length `.js` file
    /// are both skipped as `Minified`, while an ordinary `.js` file is
    /// analyzed normally.
    #[test]
    fn minified_js_is_skipped_by_name_and_by_line_length() {
        let tmp = minified_fixture();

        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            skip_minified: true,
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();

        let skipped_minified: Vec<String> = out
            .skips
            .iter()
            .filter(|s| matches!(s.reason, SkipReason::Minified))
            .map(|s| s.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            skipped_minified.contains(&"a.min.js".to_string()),
            "a.min.js should be skipped as Minified by filename; skipped: {skipped_minified:?}"
        );
        assert!(
            skipped_minified.contains(&"b.js".to_string()),
            "b.js should be skipped as Minified by average line length; skipped: {skipped_minified:?}"
        );

        let analyzed: Vec<String> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().to_string())
            .collect();
        assert!(
            analyzed.contains(&"c.js".to_string()),
            "c.js is ordinary source and must be analyzed, not skipped; analyzed: {analyzed:?}"
        );
    }

    fn names(out: &WalkOutcome) -> Vec<String> {
        let mut v: Vec<String> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    /// The deny list names directories of the tree, never the ones it
    /// sits in: a checkout under `~/build/` or a scratch tree under some
    /// `target/` was walked as nothing but `Builtin("target")` skips.
    #[test]
    fn deny_list_reads_only_the_path_below_the_root() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "target/build/proj/a.py", b"pass\n");
        write(tmp.path(), "target/build/proj/vendor/v.py", b"pass\n");
        write(tmp.path(), "target/build/proj/node_modules/m.js", b"x\n");
        fs::create_dir_all(tmp.path().join("target/x")).unwrap();
        for root in [
            tmp.path().join("target/build/proj"),
            tmp.path().join("target/x/../build/proj"),
        ] {
            let out = walk(&WalkConfig {
                roots: vec![root.clone()],
                ..Default::default()
            })
            .unwrap();
            assert_eq!(names(&out), ["a.py"], "{root:?}");
            let mut denied: Vec<String> = out
                .skips
                .iter()
                .filter_map(|s| match &s.reason {
                    SkipReason::Builtin(d) => Some(d.clone()),
                    _ => None,
                })
                .collect();
            denied.sort();
            // Inside the tree the list still applies.
            assert_eq!(denied, ["node_modules", "vendor"], "{root:?}");
        }
        // A denied directory as the root itself is what was asked for.
        let out = walk(&WalkConfig {
            roots: vec![tmp.path().join("target/build/proj/vendor")],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(names(&out), ["v.py"]);
    }

    #[test]
    fn a_file_named_as_the_root_is_never_denied_by_its_directories() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "vendor/lib/x.py", b"pass\n");
        let out = walk(&WalkConfig {
            roots: vec![tmp.path().join("vendor/lib/x.py")],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(names(&out), ["x.py"]);
        assert!(out.skips.is_empty(), "{:?}", out.skips);
    }

    /// A parent's ignore file applies to the paths below the root its
    /// patterns match, and a pattern naming the root (or a directory
    /// holding it) does not hide the root.
    #[test]
    fn parent_ignore_files_apply_below_the_root_only() {
        let tmp = TempDir::new().unwrap();
        fs::create_dir_all(tmp.path().join(".git")).unwrap();
        write(
            tmp.path(),
            ".gitignore",
            b"*.gen.ts\n/app/dist/\nscratch/\n",
        );
        write(tmp.path(), ".cggignore", b"*.skip.py\n");
        write(tmp.path(), "app/a.ts", b"export function a() {}\n");
        write(tmp.path(), "app/b.gen.ts", b"export function b() {}\n");
        write(tmp.path(), "app/dist/d.ts", b"export function d() {}\n");
        write(tmp.path(), "app/c.skip.py", b"pass\n");
        write(tmp.path(), "scratch/proj/s.py", b"pass\n");
        for root in [tmp.path().join("app"), tmp.path().join("scratch/../app")] {
            let out = walk(&WalkConfig {
                roots: vec![root.clone()],
                ..Default::default()
            })
            .unwrap();
            assert_eq!(names(&out), ["a.ts"], "{root:?}");
        }
        let out = walk(&WalkConfig {
            roots: vec![tmp.path().join("scratch/proj")],
            ..Default::default()
        })
        .unwrap();
        assert_eq!(names(&out), ["s.py"]);
    }

    /// `--ignore-file` reads like a `.gitignore` in its own directory when
    /// that directory holds the root, else like one at the root.
    #[test]
    fn ignore_file_anchors_at_its_directory_or_the_root() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "repo/src/gen/g.py", b"pass\n");
        write(tmp.path(), "repo/src/keep.py", b"pass\n");
        write(tmp.path(), "repo/src/x.tmp.py", b"pass\n");
        // At the repo root, naming paths from there.
        write(tmp.path(), "repo/.cgg-ignore", b"/src/gen/\n*.tmp.py\n");
        // Elsewhere, naming paths from the root it is applied to.
        write(tmp.path(), "repo/ci/cgg.ignore", b"/gen/\n*.tmp.py\n");
        let run = |root: &str, file: &str| {
            names(
                &walk(&WalkConfig {
                    roots: vec![tmp.path().join(root)],
                    extra_ignore_file: Some(tmp.path().join(file)),
                    ..Default::default()
                })
                .unwrap(),
            )
        };
        assert_eq!(run("repo/src", "repo/.cgg-ignore"), ["keep.py"]);
        assert_eq!(
            run("repo", "repo/.cgg-ignore"),
            [".cgg-ignore", "cgg.ignore", "keep.py"]
        );
        assert_eq!(run("repo/src", "repo/ci/cgg.ignore"), ["keep.py"]);
        assert_eq!(
            run("repo/src", "repo/ci/../.cgg-ignore"),
            ["keep.py"],
            "the file's spelling changes nothing"
        );
    }

    #[test]
    fn single_file_input_works() {
        let tmp = TempDir::new().unwrap();
        write(tmp.path(), "solo.rs", b"fn main() {}\n");
        let cfg = WalkConfig {
            roots: vec![tmp.path().join("solo.rs")],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        assert_eq!(out.candidates.len(), 1);
    }

    /// The walk must not depend on filesystem enumeration order.
    ///
    /// Shipped through 0.6.4: `WalkBuilder::build()` yields readdir
    /// order, which differs between machines for byte-identical trees.
    /// Node ids downstream are positional, so the same commit produced
    /// different ids and a different declaration order on each machine.
    /// Found by running one fixture through five distribution channels
    /// in five containers and getting three distinct graphs.
    ///
    /// The `--jobs` determinism test could not catch it: it varies
    /// thread count against one directory on one host, where readdir
    /// order is a constant.
    ///
    /// Asserts the property directly rather than trying to provoke a
    /// shuffle — creation order is the only lever available, and on a
    /// name-hashing filesystem it is not one.
    #[test]
    fn walk_order_is_sorted_not_readdir() {
        let tmp = TempDir::new().unwrap();
        // Neither sorted nor reverse-sorted on creation.
        for name in ["m.rs", "a.rs", "z.rs", "b.rs", "c.rs"] {
            write(tmp.path(), name, b"fn f() {}\n");
        }
        let cfg = WalkConfig {
            roots: vec![tmp.path().to_path_buf()],
            ..Default::default()
        };
        let out = walk(&cfg).unwrap();
        let names: Vec<String> = out
            .candidates
            .iter()
            .map(|c| c.path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        let mut sorted = names.clone();
        sorted.sort();
        assert_eq!(
            names, sorted,
            "walk yielded readdir order, not sorted order — the graph \
             will differ between machines for the same tree"
        );
    }
}
