//! `--since <revspec>` support.
//!
//! Shells out to `git diff <revspec> --unified=0 --no-color` and parses
//! the resulting unified diff to recover, per file, the set of line
//! ranges that were touched in the new revision. The orchestrator in
//! `main.rs` intersects those ranges against the callables cgg
//! extracted, turning each modified function into a seed for the
//! existing `--filter` machinery.
//!
//! Why shell out to `git` instead of vendoring a diff parser:
//!   - Rev-spec parsing (`HEAD~5`, `main..HEAD`, `abc..def`,
//!     `main...feature`) is exactly what `git diff` already does. We
//!     don't want to reimplement that.
//!   - Renames are followed by `git diff -M`, so we always read the
//!     post-rename path and post-rename line numbers — no manual
//!     bookkeeping needed.
//!
//! The parser is intentionally narrow. It recognises only the file names
//! (`--- a/<path>`, `+++ b/<path>`, `rename from`/`rename to`) and the
//! hunk ranges (`@@ -start[,count] +start[,count] @@`) of each side.
//!
//! The rest reads the base revision's files out of git, for
//! `crate::deleted`: what the diff deleted is not in the analyzed tree.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow, bail};

/// Per-file map of changed line ranges in the *new* (post-change) side
/// of the diff. Ranges are inclusive `[start, end]`, 1-based.
pub type ChangedRanges = BTreeMap<PathBuf, Vec<(u32, u32)>>;

/// Environment variables through which git scopes itself to a *particular*
/// repository. Git exports these to any process it spawns — every hook
/// runs with `GIT_DIR` and `GIT_INDEX_FILE` set — and they take precedence
/// over `-C <path>`. Left in place, `--since` run from inside a hook (or
/// from any git-spawned process) would resolve the revspec against
/// whatever repository invoked the hook instead of the tree being
/// analyzed, silently returning that repository's changed ranges.
///
/// `--since` is documented as anchored on the tree being analyzed rather
/// than on the process environment, so they are cleared.
const GIT_SCOPING_VARS: &[&str] = &[
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
    "GIT_PREFIX",
];

/// `git`, hardened for running against a repository whose contents are
/// not trusted.
///
/// Two independent dangers, because `--since` points git at whatever
/// tree is being analyzed:
///
/// * **Environment scoping.** [`GIT_SCOPING_VARS`] are stripped so
///   `-C <path>` is what decides which repository is read, not the
///   environment of whatever invoked cgg (e.g. a git hook).
/// * **Repo-controlled command execution.** A checked-out repository can
///   carry a `.git/config` that names commands git will run — most
///   directly `core.fsmonitor`, verified to execute during a plain
///   `git diff`. `-c core.fsmonitor=false` on the command line overrides
///   the repo's value (command-line `-c` wins over repo config), closing
///   that arbitrary-code-execution path. The diff-driver and textconv
///   paths are closed at the call site with `--no-ext-diff --no-textconv`.
fn git_command() -> Command {
    let mut c = Command::new("git");
    // Overrides any `core.fsmonitor` set in the analyzed repo's config,
    // which git would otherwise execute as a command.
    c.arg("-c").arg("core.fsmonitor=false");
    for v in GIT_SCOPING_VARS {
        c.env_remove(v);
    }
    c
}

/// What `git diff <revspec>` says: the changed lines on each side.
#[derive(Debug, Default)]
pub struct SinceDiff {
    /// Absolute path of the repository's top directory.
    pub toplevel: PathBuf,
    /// New-side ranges by absolute path.
    pub changed: ChangedRanges,
    /// Files whose old side lost lines or that were renamed, by their old
    /// path relative to `toplevel`.
    pub old: BTreeMap<PathBuf, OldFile>,
}

/// The old side of one file of the diff.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OldFile {
    /// Lines the diff removes or rewrites, `[start, end]`, 1-based.
    pub removed: Vec<(u32, u32)>,
    /// Where the file went, relative to `toplevel`: `None` when it is
    /// deleted, its own path when it was only edited.
    pub now: Option<PathBuf>,
}

/// Run `git diff <revspec> --unified=0 --no-color -M` and parse the
/// output. New-side paths are absolute (joined to the git toplevel) so
/// they can be matched against cgg's stored file paths regardless of the
/// user's CWD.
pub fn resolve_since(revspec: &str, cwd: &Path) -> Result<SinceDiff> {
    let toplevel = git_toplevel(cwd).context(
        "`--since` requires a git repository — `git rev-parse --show-toplevel` failed",
    )?;

    let out = git_command()
        // A path with a non-ASCII letter comes as itself, not as octal
        // escapes in quotes.
        .arg("-c")
        .arg("core.quotePath=false")
        .arg("-C")
        .arg(&toplevel)
        .arg("diff")
        .arg("--unified=0")
        .arg("--no-color")
        .arg("-M") // follow renames; new path appears in `+++ b/...`
        // Whatever `diff.noprefix` / `diff.mnemonicPrefix` say.
        .arg("--src-prefix=a/")
        .arg("--dst-prefix=b/")
        // Repo-controlled command execution via a per-path diff driver
        // or textconv filter (both nameable in `.gitattributes` +
        // config) — disabled for the same reason as `core.fsmonitor`.
        .arg("--no-ext-diff")
        .arg("--no-textconv")
        // Everything after this is a positional argument, never an
        // option, so a revspec beginning with `-` (e.g.
        // `--output=/etc/cron.d/x`) cannot smuggle in a git flag.
        .arg("--end-of-options")
        .arg(revspec)
        .output()
        .context("failed to invoke `git diff`")?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        bail!(
            "`git diff {revspec}` failed (exit {}): {}",
            out.status.code().unwrap_or(-1),
            stderr.trim()
        );
    }

    // Lossy: a changed line may hold any bytes (a Latin-1 source), and
    // only headers are read.
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_diff(&text, &toplevel))
}

/// The commit whose tree is the old side of `git diff <revspec>`: `A` of
/// `A` and `A..B`, the merge base of `A...B`.
pub fn base_revision(revspec: &str, toplevel: &Path) -> Result<String> {
    if revspec.starts_with('-') {
        bail!("`{revspec}` names no revision");
    }
    let out = git_command()
        .arg("-C")
        .arg(toplevel)
        .args(["rev-parse", "--revs-only", revspec])
        .output()
        .context("failed to invoke `git rev-parse`")?;
    let text = String::from_utf8_lossy(&out.stdout);
    let revs: Vec<&str> = text.lines().map(str::trim).collect();
    // `A..B` prints `B` and `^A`; `A...B` prints both and `^<merge base>`.
    let base = revs
        .iter()
        .find_map(|r| r.strip_prefix('^'))
        .or_else(|| (revs.len() == 1).then(|| revs[0]))
        .filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_hexdigit()));
    base.map(str::to_string)
        .ok_or_else(|| anyhow!("`{revspec}` names no single base revision"))
}

/// One regular file of a revision's tree.
#[derive(Debug, Clone)]
pub struct Blob {
    pub oid: String,
    /// Relative to the repository's top directory.
    pub path: PathBuf,
}

/// The regular files of `rev` no larger than `max_bytes`: all below each of
/// `below` (`""` is the whole tree), and those directly inside each of
/// `inside`. Symlinks and submodules are left out.
pub fn list_blobs(
    toplevel: &Path,
    rev: &str,
    below: &[PathBuf],
    inside: &[PathBuf],
    max_bytes: u64,
) -> Result<Vec<Blob>> {
    let mut out: BTreeMap<PathBuf, Blob> = BTreeMap::new();
    let mut list = |recursive: bool, dirs: &[PathBuf]| -> Result<()> {
        if dirs.is_empty() {
            return Ok(());
        }
        let mut c = git_command();
        c.arg("-C")
            .arg(toplevel)
            .args(["ls-tree", "-z", "-l", "--full-tree"]);
        if recursive {
            c.arg("-r");
        }
        c.arg(rev).arg("--");
        let whole = dirs.iter().any(|d| d.as_os_str().is_empty());
        if !whole {
            for d in dirs {
                let mut p = d.to_string_lossy().replace('\\', "/");
                if !recursive {
                    p.push('/');
                }
                c.arg(p);
            }
        }
        let got = c.output().context("failed to invoke `git ls-tree`")?;
        if !got.status.success() {
            bail!(
                "`git ls-tree {rev}` failed: {}",
                String::from_utf8_lossy(&got.stderr).trim()
            );
        }
        for rec in got.stdout.split(|b| *b == 0) {
            // `<mode> <type> <oid> <size>\t<path>`
            let Ok(rec) = std::str::from_utf8(rec) else {
                continue;
            };
            let Some((meta, path)) = rec.split_once('\t') else {
                continue;
            };
            let mut f = meta.split_ascii_whitespace();
            let (mode, kind, oid, size) = (f.next(), f.next(), f.next(), f.next());
            let path = PathBuf::from(path);
            if kind != Some("blob")
                || !mode.is_some_and(|m| m.starts_with("100"))
                || !is_plain_relative(&path)
            {
                continue;
            }
            // `BAD` for a file this clone lacks. Without it the graph of
            // the base revision would be wrong, not just smaller.
            let Some(size) = size.and_then(|s| s.parse::<u64>().ok()) else {
                bail!("{} is not in this clone", path.display());
            };
            if size > max_bytes {
                continue;
            }
            let oid = oid.unwrap_or_default().to_string();
            out.insert(path.clone(), Blob { oid, path });
        }
        Ok(())
    };
    list(true, below)?;
    // The top directory has no name to give `ls-tree`.
    let (top, dirs): (Vec<PathBuf>, Vec<PathBuf>) = inside
        .iter()
        .cloned()
        .partition(|d| d.as_os_str().is_empty());
    list(false, &top)?;
    list(false, &dirs)?;
    Ok(out.into_values().collect())
}

/// A tree object can be written by hand, with entries no checkout would
/// make: `..`, an absolute path, a `.git`.
fn is_plain_relative(p: &Path) -> bool {
    p.components().all(|c| {
        matches!(c, std::path::Component::Normal(n)
            if !n.to_string_lossy().eq_ignore_ascii_case(".git"))
    })
}

/// Write `blobs` below `dest`, byte for byte as git stores them. Read with
/// `cat-file`, never checked out: a checkout runs the smudge filters and
/// hooks the repository's own config names.
pub fn write_blobs(toplevel: &Path, blobs: &[Blob], dest: &Path) -> Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    if blobs.is_empty() {
        return Ok(());
    }
    let mut child = git_command()
        // A partial clone lacks some blobs: fail, never fetch.
        .env("GIT_NO_LAZY_FETCH", "1")
        .arg("-C")
        .arg(toplevel)
        .args(["cat-file", "--batch"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("failed to invoke `git cat-file`")?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout is piped"));
    let written = std::thread::scope(|scope| -> Result<()> {
        // Fed from its own thread: git answers as it reads, and both pipes
        // full would stop the two of us.
        scope.spawn(move || {
            for b in blobs {
                if writeln!(stdin, "{}", b.oid).is_err() {
                    break;
                }
            }
        });
        let mut made: std::collections::HashSet<PathBuf> = Default::default();
        let mut buf = Vec::new();
        for b in blobs {
            let mut head = String::new();
            stdout
                .read_line(&mut head)
                .context("reading `git cat-file`")?;
            // `<oid> blob <size>`, or `<oid> missing`
            let size: usize = head
                .split_ascii_whitespace()
                .nth(2)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| anyhow!("{} is not in this clone", b.path.display()))?;
            buf.resize(size + 1, 0);
            stdout
                .read_exact(&mut buf)
                .context("reading `git cat-file`")?;
            let to = dest.join(&b.path);
            let dir = to.parent().unwrap_or(dest);
            if made.insert(dir.to_path_buf()) {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("creating {}", dir.display()))?;
            }
            std::fs::write(&to, &buf[..size])
                .with_context(|| format!("writing {}", to.display()))?;
        }
        Ok(())
    });
    if written.is_err() {
        let _ = child.kill();
    }
    let _ = child.wait();
    written
}

fn git_toplevel(cwd: &Path) -> Result<PathBuf> {
    let out = git_command()
        .arg("-C")
        .arg(cwd)
        .arg("rev-parse")
        .arg("--show-toplevel")
        .output()
        .context("failed to invoke `git rev-parse`")?;
    if !out.status.success() {
        return Err(anyhow!("{}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let s = String::from_utf8(out.stdout)
        .context("`git rev-parse` output was not valid UTF-8")?;
    Ok(PathBuf::from(s.trim()))
}

/// Parse a unified-zero diff into the changed lines of each side.
///
/// Pure deletions (a hunk like `@@ -10,5 +9,0 @@` — five old lines
/// removed, zero new lines) produce no new-side range: such a change can't
/// anchor a current-source callable. They are the old side's.
///
/// Hunk bodies are skipped by their line counts, since a removed line
/// `-- x` prints as `--- x` and reads like a file header.
fn parse_diff(text: &str, repo_root: &Path) -> SinceDiff {
    let mut out = SinceDiff {
        toplevel: repo_root.to_path_buf(),
        ..Default::default()
    };
    // Paths of the file being read, relative to the top directory.
    let mut old: Option<PathBuf> = None;
    let mut new: Option<PathBuf> = None;
    let (mut old_left, mut new_left) = (0u32, 0u32);

    for line in text.lines() {
        if old_left > 0 && line.starts_with('-') {
            old_left -= 1;
        } else if new_left > 0 && line.starts_with('+') {
            new_left -= 1;
        } else if line.starts_with("diff --git ") {
            (old, new) = (None, None);
        } else if let Some(p) = line.strip_prefix("rename from ") {
            old = Some(PathBuf::from(unquote(p)));
        } else if let Some(p) = line.strip_prefix("rename to ") {
            new = Some(PathBuf::from(unquote(p)));
            if let Some(o) = &old {
                out.old.entry(o.clone()).or_default().now = new.clone();
            }
        } else if let Some(p) = line.strip_prefix("--- ") {
            old = parse_side_path(p);
        } else if let Some(p) = line.strip_prefix("+++ ") {
            new = parse_side_path(p);
        } else if line.starts_with("@@") {
            let (o, n) = (hunk_side(line, '-'), hunk_side(line, '+'));
            old_left = o.map_or(0, |(_, c)| c);
            new_left = n.map_or(0, |(_, c)| c);
            if let (Some(path), Some(r)) = (&new, n.and_then(as_range)) {
                out.changed.entry(repo_root.join(path)).or_default().push(r);
            }
            if let (Some(path), Some(r)) = (&old, o.and_then(as_range)) {
                let f = out.old.entry(path.clone()).or_default();
                f.removed.push(r);
                f.now.clone_from(&new);
            }
        }
    }
    out
}

/// `b/path/to/file` → `path/to/file`; `/dev/null` (no file on this side)
/// → `None`.
fn parse_side_path(field: &str) -> Option<PathBuf> {
    // Git ends a header path holding a space with a tab.
    let field = unquote(field.trim_end_matches(['\t', '\r']));
    if field == "/dev/null" {
        return None;
    }
    // Strip the `b/` or `a/` prefix git was told to use.
    let stripped = field
        .strip_prefix("b/")
        .or_else(|| field.strip_prefix("a/"))
        .unwrap_or(&field);
    Some(PathBuf::from(stripped))
}

/// A path git put in quotes because it holds a quote, a backslash or a
/// control character. Octal escapes do not occur (`core.quotePath=false`)
/// but for control characters.
fn unquote(s: &str) -> String {
    let Some(body) = s.strip_prefix('"').and_then(|r| r.strip_suffix('"')) else {
        return s.to_string();
    };
    let mut out = String::new();
    let mut it = body.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some(d @ '0'..='7') => {
                let mut v = d.to_digit(8).unwrap_or(0);
                for _ in 0..2 {
                    v = v * 8 + it.next().and_then(|c| c.to_digit(8)).unwrap_or(0);
                }
                out.push(char::from_u32(v).unwrap_or('\u{fffd}'));
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// One side (`-` or `+`) of a hunk header, as `(start, line count)`:
/// `@@ -10,3 +20,5 @@ context` → `(10, 3)` and `(20, 5)`; a missing count
/// is 1.
fn hunk_side(line: &str, sign: char) -> Option<(u32, u32)> {
    let body = line.strip_prefix("@@")?.trim_start();
    let field = body
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix(sign))?;
    let (start, count) = field.split_once(',').unwrap_or((field, "1"));
    // `+10,3@@`: no space before the closing marker.
    let count = count.trim_end_matches('@');
    Some((start.parse().ok()?, count.parse().ok()?))
}

/// A side with no lines (a pure deletion or insertion) has no range.
fn as_range((start, count): (u32, u32)) -> Option<(u32, u32)> {
    (count > 0).then(|| (start, start.saturating_add(count - 1)))
}

/// Does `[s, e]` (callable span) overlap any range in `ranges`?
pub fn overlaps_any(s: u32, e: u32, ranges: &[(u32, u32)]) -> bool {
    ranges.iter().any(|&(rs, re)| s <= re && rs <= e)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        PathBuf::from("/repo")
    }

    #[test]
    fn parses_single_hunk_with_count() {
        let diff = "\
diff --git a/src/a.rs b/src/a.rs
--- a/src/a.rs
+++ b/src/a.rs
@@ -10,3 +12,4 @@ fn ctx
 unchanged
+added
+added
";
        let r = parse_diff(diff, &root());
        assert_eq!(r.changed[&PathBuf::from("/repo/src/a.rs")], vec![(12, 15)]);
    }

    #[test]
    fn parses_single_line_hunk_without_count() {
        // git diff --unified=0 emits `+20` (no comma) for single-line edits.
        let diff = "+++ b/src/a.rs\n@@ -10 +20 @@\n+x\n";
        let r = parse_diff(diff, &root());
        assert_eq!(r.changed[&PathBuf::from("/repo/src/a.rs")], vec![(20, 20)]);
    }

    #[test]
    fn pure_deletion_drops_range() {
        // `+9,0` = zero new lines at this point. Should be skipped.
        let diff = "+++ b/src/a.rs\n@@ -10,5 +9,0 @@\n";
        let r = parse_diff(diff, &root());
        assert!(
            r.changed.is_empty(),
            "deletion-only hunk should not produce a range"
        );
    }

    #[test]
    fn dev_null_new_side_is_ignored() {
        let diff = "+++ /dev/null\n@@ -1,5 +0,0 @@\n";
        let r = parse_diff(diff, &root());
        assert!(r.changed.is_empty());
    }

    #[test]
    fn multiple_files_and_hunks() {
        let diff = "\
+++ b/src/a.rs
@@ -1 +1 @@
-old
+new
@@ -10,2 +10,3 @@
+added
+added
+added
+++ b/src/b.rs
@@ -5,1 +5,2 @@
+x
+y
";
        let r = parse_diff(diff, &root());
        assert_eq!(
            r.changed[&PathBuf::from("/repo/src/a.rs")],
            vec![(1, 1), (10, 12)]
        );
        assert_eq!(r.changed[&PathBuf::from("/repo/src/b.rs")], vec![(5, 6)]);
    }

    #[test]
    fn overlaps_any_inclusive_endpoints() {
        let r = vec![(10, 20), (30, 40)];
        assert!(overlaps_any(15, 16, &r));
        assert!(overlaps_any(20, 25, &r)); // touches at 20
        assert!(overlaps_any(5, 10, &r)); // touches at 10
        assert!(!overlaps_any(21, 29, &r));
    }

    #[test]
    fn rejects_malformed_hunk_header() {
        // Missing `+` field.
        assert_eq!(hunk_side("@@ -10,3 @@", '+'), None);
        // Non-numeric.
        assert_eq!(hunk_side("@@ -10,3 +foo,4 @@", '+'), None);
    }

    #[test]
    fn the_old_side_keeps_deletions_edits_and_renames() {
        let diff = "\
diff --git a/a.py b/a.py
--- a/a.py
+++ b/a.py
@@ -10,2 +9,0 @@
-x
--- y
diff --git a/gone.py b/gone.py
deleted file mode 100644
--- a/gone.py
+++ /dev/null
@@ -1,2 +0,0 @@
-a
-b
diff --git a/old.py b/new.py
similarity index 90%
rename from old.py
rename to new.py
--- a/old.py
+++ b/new.py
@@ -3 +3 @@
-p
+q
diff --git a/moved.py b/sub/moved.py
similarity index 100%
rename from moved.py
rename to sub/moved.py
";
        let r = parse_diff(diff, &root());
        let file = |removed: &[(u32, u32)], now: Option<&str>| OldFile {
            removed: removed.to_vec(),
            now: now.map(PathBuf::from),
        };
        let want: BTreeMap<PathBuf, OldFile> = [
            ("a.py", file(&[(10, 11)], Some("a.py"))),
            ("gone.py", file(&[(1, 2)], None)),
            ("moved.py", file(&[], Some("sub/moved.py"))),
            ("old.py", file(&[(3, 3)], Some("new.py"))),
        ]
        .into_iter()
        .map(|(p, f)| (PathBuf::from(p), f))
        .collect();
        assert_eq!(r.old, want);
        assert_eq!(r.changed.len(), 1, "{:?}", r.changed);
        assert_eq!(r.changed[&PathBuf::from("/repo/new.py")], vec![(3, 3)]);
    }

    #[test]
    fn quoted_paths_and_paths_with_a_space_are_read() {
        assert_eq!(parse_side_path("b/a b.py\t"), Some("a b.py".into()));
        assert_eq!(parse_side_path(r#""b/a\"b.py""#), Some("a\"b.py".into()));
    }

    #[test]
    fn a_tree_entry_that_leaves_the_directory_is_refused() {
        for bad in [
            "../x",
            "/etc/x",
            "a/../../x",
            ".git/config",
            "a/.GIT/hooks/x",
        ] {
            assert!(!is_plain_relative(Path::new(bad)), "{bad}");
        }
        assert!(is_plain_relative(Path::new("a/b.py")));
    }
}
