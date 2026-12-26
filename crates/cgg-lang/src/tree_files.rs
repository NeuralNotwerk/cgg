//! What extraction may read besides the file it extracts.
//!
//! cgg is run on trees nobody has vetted, so a file named by the tree (an
//! Angular `templateUrl`, the markup beside a code-behind, the manifest up
//! the directory chain) is read only through [`TreeFiles`]. A walked file
//! has passed the walker's deny list, ignore files, symlink and size
//! rules; nothing else inside a root is read. Above the roots only the
//! manifests of [`ANCESTOR_MANIFESTS`] are, and the configs a tsconfig
//! `extends`, and only inside the repository the run's root sits in.
//!
//! Every question about which files exist is answered from memory: the
//! walk is the list of the tree's files, and the few directories above a
//! root are looked at once, when the gate is built.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

/// The files looked up above an input root: they name the package a scan of
/// a subdirectory (`cgg repo/packages/a`) belongs to and the aliases its
/// files import through. Besides them only a tsconfig's relative `extends`
/// target is read there ([`TreeFiles::extended_config`]).
pub const ANCESTOR_MANIFESTS: [&str; 9] = [
    "package.json",
    "go.mod",
    "Cargo.toml",
    "tsconfig.json",
    "jsconfig.json",
    "deno.json",
    "deno.jsonc",
    "jsr.json",
    "pubspec.yaml",
];

/// Manifests larger than this are not read. Real ones are a few KiB; the
/// chain lookup reads one per file extracted.
pub const MAX_MANIFEST_BYTES: u64 = 2 * 1024 * 1024;

/// The files of one run's walk and the manifests above its roots.
#[derive(Debug, Default)]
pub struct TreeFiles {
    /// The working directory, for keys of relative paths.
    cwd: PathBuf,
    /// Each walked file as the walker spelled it, by [`Self::key`].
    files: HashMap<PathBuf, PathBuf>,
    /// The input roots, canonical.
    roots: Vec<PathBuf>,
    /// The roots that are directories, by key.
    dir_roots: Vec<PathBuf>,
    /// The repository each root lies in, by key and canonical.
    repositories: Vec<(PathBuf, PathBuf)>,
    /// The [`ANCESTOR_MANIFESTS`] above a root, by key.
    above: HashSet<PathBuf>,
    /// The directories above a root holding an `__init__.py`, by key.
    packages_above: HashSet<PathBuf>,
}

impl TreeFiles {
    /// The walked `files` under the input `roots`.
    pub fn new(files: impl IntoIterator<Item = PathBuf>, roots: &[PathBuf]) -> Self {
        let mut out = Self {
            cwd: std::env::current_dir().unwrap_or_default(),
            ..Self::default()
        };
        out.files = files.into_iter().map(|p| (out.key(&p), p)).collect();
        out.roots = roots
            .iter()
            .filter_map(|r| std::fs::canonicalize(r).ok())
            .collect();
        // What lies under a directory root is the walk's to admit, also
        // when it is above another root (`cgg repo repo/packages/a`).
        out.dir_roots = roots
            .iter()
            .filter(|r| r.is_dir())
            .map(|r| out.key(&crate::plugins::manifest::absolute(r)))
            .collect();
        for root in roots {
            let Some((repo, repo_canon, dirs)) = above(root) else {
                continue;
            };
            let repo = (out.key(&repo), repo_canon);
            if !out.repositories.contains(&repo) {
                out.repositories.push(repo);
            }
            for dir in dirs {
                let dir = out.key(&dir);
                if out.under_a_root(&dir) {
                    continue;
                }
                for name in ANCESTOR_MANIFESTS {
                    let p = dir.join(name);
                    if is_regular_file(&p) {
                        out.above.insert(p);
                    }
                }
                if is_regular_file(&dir.join("__init__.py")) {
                    out.packages_above.insert(dir);
                }
            }
        }
        out
    }

    /// One spelling per file: absolute, `.` dropped and `..` folded.
    fn key(&self, path: &Path) -> PathBuf {
        if path.is_absolute() {
            lexical_normalize(path)
        } else {
            lexical_normalize(&self.cwd.join(path))
        }
    }

    /// Whether the walk admitted `path`. Touches no file.
    pub fn contains(&self, path: &Path) -> bool {
        self.files.contains_key(&self.key(path))
    }

    /// The canonical path to read for `path` when it names a walked file
    /// whose canonical path lies under a root; `None` otherwise.
    pub fn admit(&self, path: &Path) -> Option<PathBuf> {
        // The walked spelling, not the caller's: `link/../x` folds to the
        // key of `x` and may name another file.
        let canon = std::fs::canonicalize(self.files.get(&self.key(path))?).ok()?;
        self.roots
            .iter()
            .any(|r| canon.starts_with(r))
            .then_some(canon)
    }

    /// The text of the walked file `path`, when it holds at most
    /// `max_bytes` bytes of UTF-8.
    pub fn read_text(&self, path: &Path, max_bytes: u64) -> Option<String> {
        read_capped(&self.admit(path)?, max_bytes)
    }

    /// Whether `path` is a manifest [`Self::manifest`] may read: a walked
    /// file, or one of [`ANCESTOR_MANIFESTS`] above a root. Touches no file.
    pub fn has_manifest(&self, path: &Path) -> bool {
        let key = self.key(path);
        self.files.contains_key(&key) || self.above.contains(&key)
    }

    /// The text of the manifest `path` (see [`Self::has_manifest`]), at
    /// most [`MAX_MANIFEST_BYTES`] of it.
    pub fn manifest(&self, path: &Path) -> Option<String> {
        let key = self.key(path);
        if self.above.contains(&key) {
            return is_regular_file(&key)
                .then(|| read_capped(&key, MAX_MANIFEST_BYTES))
                .flatten();
        }
        self.read_text(path, MAX_MANIFEST_BYTES)
    }

    /// The text of a config that a tsconfig's relative `extends` names: a
    /// walked file, or, outside every root, a `.json` file of a root's
    /// repository, with no symlink on its path below the repository's root
    /// and at most [`MAX_MANIFEST_BYTES`] long.
    pub fn extended_config(&self, path: &Path) -> Option<String> {
        if let Some(text) = self.manifest(path) {
            return Some(text);
        }
        let key = self.key(path);
        if self.under_a_root(&key)
            || key.extension().is_none_or(|e| e != "json")
            || key.components().any(|c| c.as_os_str() == ".git")
        {
            return None;
        }
        self.repositories
            .iter()
            .any(|(repo, canon)| unlinked_below(&key, repo, canon))
            .then(|| read_capped(&key, MAX_MANIFEST_BYTES))
            .flatten()
    }

    /// Whether `key` lies under a directory root, where only the walk
    /// admits files.
    fn under_a_root(&self, key: &Path) -> bool {
        self.dir_roots.iter().any(|r| key.starts_with(r))
    }

    /// The crate directory above a root in no repository whose `Cargo.toml`
    /// names the crate of the Rust file `path` and is not read for want of
    /// one. The manifest is looked for, never opened.
    pub fn crate_not_read(&self, path: &Path) -> Option<PathBuf> {
        let path = self.key(path);
        let parent = path.parent()?;
        if parent
            .ancestors()
            .any(|d| self.has_manifest(&d.join("Cargo.toml")))
            || repository_root(parent).is_some()
        {
            return None;
        }
        let dir = parent
            .ancestors()
            .find(|d| is_regular_file(&d.join("Cargo.toml")))?;
        // Under a root the walk refused it. Elsewhere it is this crate's
        // where cargo keeps a crate's sources, and not a stray one.
        let first = path.strip_prefix(dir).ok()?.components().next()?;
        (!self.under_a_root(dir)
            && ["src", "tests", "examples", "benches"]
                .iter()
                .any(|s| first.as_os_str() == *s))
        .then(|| dir.to_path_buf())
    }

    /// Whether `dir` is a Python package: it holds a walked `__init__.py`,
    /// or lies above a root and holds one. The file is never opened.
    pub fn is_python_package(&self, dir: &Path) -> bool {
        self.contains(&dir.join("__init__.py"))
            || self.packages_above.contains(&self.key(dir))
    }
}

/// The root of the repository `dir` lies in: the nearest directory, `dir`
/// itself included, holding a `.git` (a directory, or the file a worktree
/// or submodule has). `dir` must be absolute.
pub fn repository_root(dir: &Path) -> Option<&Path> {
    dir.ancestors()
        .find(|d| std::fs::symlink_metadata(d.join(".git")).is_ok())
}

/// The repository `root` lies in, as spelled and canonical, and the
/// directories above `root` up to and including that repository's root,
/// nearest first. `None` for a root in no repository; the list ends before
/// a directory reached through a symlink.
fn above(root: &Path) -> Option<(PathBuf, PathBuf, Vec<PathBuf>)> {
    let canon = std::fs::canonicalize(root).ok()?;
    let abs = crate::plugins::manifest::absolute(root);
    let repo = repository_root(&abs)?;
    let repo_canon = std::fs::canonicalize(repo).ok()?;
    // Reached through a symlink out of it: not this repository's.
    if !canon.starts_with(&repo_canon) {
        return None;
    }
    let dirs = abs
        .ancestors()
        .skip(1)
        .take_while(|d| d.starts_with(repo) && unlinked_below(d, repo, &repo_canon))
        .map(Path::to_path_buf)
        .collect();
    Some((repo.to_path_buf(), repo_canon, dirs))
}

/// Whether `path` exists below (or is) `repo`, whose canonical path is
/// `repo_canon`, with no symlink among the components below it.
fn unlinked_below(path: &Path, repo: &Path, repo_canon: &Path) -> bool {
    path.strip_prefix(repo).is_ok_and(|rel| {
        let want = repo_canon.components().chain(rel.components());
        std::fs::canonicalize(path).is_ok_and(|c| c.components().eq(want))
    })
}

/// Whether `path` itself is a regular file: a symlink to one is not.
fn is_regular_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file())
}

/// The UTF-8 text of the regular file `path`, `None` past `max_bytes`.
fn read_capped(path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::Read;
    // Asked before opening: opening a FIFO would block.
    let len = std::fs::metadata(path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= max_bytes)?
        .len();
    let mut text = String::with_capacity(len as usize);
    std::fs::File::open(path)
        .ok()?
        .take(max_bytes)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

/// `path` with `.` dropped and `..` folded into the segment before it,
/// without touching the file system (the walker's paths are not
/// canonical: symlinks stay as written).
pub(crate) fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out: Vec<Component<'_>> = Vec::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => match out.last() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(c),
            },
            _ => out.push(c),
        }
    }
    out.iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// Above a root: the three manifest names and nothing else, up to the
    /// directory holding `.git`.
    #[test]
    fn above_a_root_only_named_manifests_up_to_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        write(&base, "package.json", "{\"name\":\"outside\"}");
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        for f in [
            "package.json",
            "go.mod",
            "Cargo.toml",
            "tsconfig.base.json",
            "secret.txt",
        ]
        .iter()
        .chain(&ANCESTOR_MANIFESTS)
        {
            write(&base, &format!("repo/{f}"), "text");
        }
        let a = write(&base, "repo/packages/a/a.ts", "");
        let root = base.join("repo/packages/a");
        let files = TreeFiles::new([a.clone()], std::slice::from_ref(&root));
        for f in ANCESTOR_MANIFESTS {
            assert_eq!(
                files.manifest(&base.join("repo").join(f)).as_deref(),
                Some("text"),
                "{f}"
            );
        }
        for f in ["repo/tsconfig.base.json", "repo/secret.txt", "package.json"] {
            assert_eq!(files.manifest(&base.join(f)), None, "{f}");
            assert!(!files.has_manifest(&base.join(f)), "{f}");
        }
        // A manifest above the root is not a walked file.
        assert_eq!(files.read_text(&base.join("repo/go.mod"), 100), None);
        // One inside the root that the walk skipped stays unread.
        write(&base, "repo/packages/a/package.json", "ignored");
        assert_eq!(files.manifest(&root.join("package.json")), None);
        // The repository's own root has nothing above it; nor does a tree
        // in no repository.
        let whole = TreeFiles::new([a], &[base.join("repo")]);
        assert_eq!(whole.manifest(&base.join("package.json")), None);
        std::fs::remove_dir_all(base.join("repo/.git")).unwrap();
        let bare = TreeFiles::new([], &[root]);
        assert_eq!(bare.manifest(&base.join("repo/go.mod")), None);
    }

    /// A tsconfig `extends` target above the root: a `.json` file of the
    /// same repository, reached through no symlink.
    #[test]
    fn extended_configs_stay_in_the_repository() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        let root = base.join("repo/packages/a");
        write(&base, "repo/packages/a/a.ts", "");
        write(&base, "out.json", "secret");
        write(&base, "repo/config/base.json", "ok");
        write(&base, "repo/config/base.txt", "no");
        write(&base, "repo/.git/x.json", "no");
        write(&base, "repo/packages/a/ignored.json", "no");
        let gate = || TreeFiles::new([], std::slice::from_ref(&root));
        let files = gate();
        let read = |rel: &str| files.extended_config(&root.join(rel));
        assert_eq!(read("../../config/base.json").as_deref(), Some("ok"));
        for rel in [
            "../../../out.json",
            "../../config/base.txt",
            "../../.git/x.json",
            "ignored.json",
        ] {
            assert_eq!(read(rel), None, "{rel}");
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(base.join("out.json"), base.join("repo/linked.json")).unwrap();
            symlink(&base, base.join("repo/up")).unwrap();
            symlink(base.join("repo/config"), base.join("repo/conf")).unwrap();
            for rel in [
                "../../linked.json",
                "../../up/out.json",
                "../../conf/base.json",
            ] {
                assert_eq!(read(rel), None, "{rel}");
            }
        }
        std::fs::remove_dir_all(base.join("repo/.git")).unwrap();
        let bare = gate();
        assert_eq!(
            bare.extended_config(&root.join("../../config/base.json")),
            None
        );
    }

    /// A manifest above one root and inside another is the walk's to admit.
    #[test]
    fn a_directory_root_decides_for_the_files_under_it() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(base.join(".git")).unwrap();
        write(&base, "r/go.mod", "ignored");
        write(&base, "go.mod", "module top");
        std::fs::create_dir_all(base.join("r/sub")).unwrap();
        let files = TreeFiles::new([], &[base.join("r"), base.join("r/sub")]);
        assert!(!files.has_manifest(&base.join("r/go.mod")));
        assert!(files.has_manifest(&base.join("go.mod")));
    }

    #[test]
    fn oversized_text_is_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let p = write(&base, "x.xaml", "12345");
        let files = TreeFiles::new([p.clone()], &[base]);
        assert_eq!(files.read_text(&p, 5).as_deref(), Some("12345"));
        assert_eq!(files.read_text(&p, 4), None);
        assert!(files.contains(&p));
    }

    /// The walked file is read, whatever `..` the caller's spelling holds.
    #[cfg(unix)]
    #[test]
    fn a_link_in_the_asked_path_cannot_redirect_the_read() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let ok = write(&base, "t/ok.html", "walked");
        write(&base, "t/hidden/ok.html", "ignored");
        std::fs::create_dir_all(base.join("t/hidden/deep")).unwrap();
        std::os::unix::fs::symlink(base.join("t/hidden/deep"), base.join("t/link"))
            .unwrap();
        let files = TreeFiles::new([ok], &[base.join("t")]);
        assert_eq!(
            files
                .read_text(&base.join("t/link/../ok.html"), 100)
                .as_deref(),
            Some("walked")
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_manifests_above_a_root_are_not_read() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        write(&base, "outside.toml", "secret");
        std::fs::create_dir_all(base.join("repo/.git")).unwrap();
        std::fs::create_dir_all(base.join("repo/a")).unwrap();
        std::os::unix::fs::symlink(
            base.join("outside.toml"),
            base.join("repo/Cargo.toml"),
        )
        .unwrap();
        let files = TreeFiles::new([], &[base.join("repo/a")]);
        assert!(!files.has_manifest(&base.join("repo/Cargo.toml")));
        // A root reached through a symlink: its spelled parents do not
        // hold it.
        write(&base, "repo/go.mod", "module m");
        std::fs::create_dir_all(base.join("real")).unwrap();
        std::os::unix::fs::symlink(base.join("real"), base.join("repo/link")).unwrap();
        let files = TreeFiles::new([], &[base.join("repo/link")]);
        assert!(!files.has_manifest(&base.join("repo/go.mod")));
    }
}
