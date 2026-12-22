//! Separately distributed components of the analyzed tree.
//!
//! A directory holding its own license file (`LICENSE`, `COPYING`,
//! `COPYRIGHT`, …) is the root of a component someone ships on its own: a
//! vendored library, or one of several libraries a repository carries side
//! by side. Two components neither of which contains the other are
//! separate programs, so a C-family call that names no declaration its
//! include closure can see is never bound by name from one into the other
//! (`cross_file`'s step 1d). The tree's own root license changes nothing:
//! every file is inside it.

use cgg_core::{FileFacts, FileId};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The directories of a run that hold a license file.
#[derive(Debug, Default)]
pub struct ComponentRoots {
    dirs: HashSet<PathBuf>,
}

impl ComponentRoots {
    /// The component roots among the directories of `paths` (every file
    /// the walk discovered, source or not).
    pub fn from_paths<'p>(paths: impl IntoIterator<Item = &'p Path>) -> Self {
        let dirs = paths
            .into_iter()
            .filter(|p| is_license_file(p))
            .filter_map(|p| p.parent().map(Path::to_path_buf))
            .collect();
        ComponentRoots { dirs }
    }

    /// The innermost component root holding `path`.
    fn root_of<'s>(&'s self, path: &Path) -> Option<&'s Path> {
        path.ancestors()
            .skip(1)
            .find_map(|d| self.dirs.get(d).map(PathBuf::as_path))
    }

    /// Whether `a` and `b` lie in two components neither of which
    /// contains the other (`lib/x` and `lib/y`, each with its own
    /// license). A file in no component, or in one that holds the other
    /// file's, is never apart.
    pub(crate) fn apart(&self, a: &Path, b: &Path) -> bool {
        match (self.root_of(a), self.root_of(b)) {
            (Some(ra), Some(rb)) => !ra.starts_with(rb) && !rb.starts_with(ra),
            _ => false,
        }
    }

    /// The JS/TS files of libraries copied into the tree: a component of
    /// its own (a license file in its directory) beside other JS/TS files,
    /// none of whose files imports anything but the component's own by a
    /// relative path. A licensed directory of the project's own (an
    /// `ee/`, a workspace package) imports the project or its packages.
    pub fn copied_js_libraries(&self, facts: &[FileFacts]) -> HashSet<FileId> {
        let js: Vec<&FileFacts> = facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
            .collect();
        let mut inside: HashMap<&Path, Vec<&FileFacts>> = HashMap::new();
        for f in &js {
            if let Some(root) = self.root_of(&f.path) {
                inside.entry(root).or_default().push(f);
            }
        }
        inside
            .into_iter()
            // The tree's own license holds every file.
            .filter(|(root, _)| js.iter().any(|f| !f.path.starts_with(root)))
            .filter(|(root, files)| {
                files.iter().all(|f| {
                    f.imports
                        .iter()
                        .filter(|i| i.kind != "local-export")
                        .all(|i| stays_inside(root, &f.path, &i.path))
                })
            })
            .flat_map(|(_, files)| files)
            .map(|f| f.file)
            .collect()
    }

    /// Whether `inner` lies inside the innermost component holding
    /// `outer` (false when `outer` is in none).
    pub(crate) fn within(&self, outer: &Path, inner: &Path) -> bool {
        self.root_of(outer).is_some_and(|r| inner.starts_with(r))
    }
}

/// Whether an import of `spec` in `file` names a file under `root`.
fn stays_inside(root: &Path, file: &Path, spec: &str) -> bool {
    if !(spec.starts_with("./") || spec.starts_with("../")) {
        return false;
    }
    let depth = file
        .parent()
        .and_then(|d| d.strip_prefix(root).ok())
        .map_or(0, |d| d.components().count());
    // Counting is enough: a path that leaves the root and names it again
    // on the way back is written by nobody.
    let ups = spec.split('/').take_while(|p| matches!(*p, "." | ".."));
    ups.filter(|p| *p == "..").count() <= depth
}

/// A license file by name: `LICENSE`, `LICENCE`, `COPYING`, `COPYRIGHT`,
/// `UNLICENSE` or `LICENSES`, alone, with a `-…`/`.…` suffix
/// (`LICENSE-MIT`, `COPYING.LIB`) and a text extension or none. A header
/// named `copyright.h` is source, not a license.
fn is_license_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let upper = name.to_ascii_uppercase();
    let ext_ok = match upper.rsplit_once('.') {
        Some((_, ext)) => matches!(ext, "TXT" | "MD" | "RST" | "LIB" | "LGPL" | "GPL"),
        None => true,
    };
    if !ext_ok {
        return false;
    }
    let stem = upper.split(['.', '-', '_']).next().unwrap_or("");
    matches!(
        stem,
        "LICENSE" | "LICENCE" | "LICENSES" | "COPYING" | "COPYRIGHT" | "UNLICENSE"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn license_names() {
        for yes in [
            "a/LICENSE",
            "a/LICENSE.txt",
            "a/LICENSE.TXT",
            "a/LICENSE-MIT",
            "a/COPYING",
            "a/COPYING.LIB",
            "a/COPYRIGHT",
            "a/LICENSES",
            "a/licence.md",
        ] {
            assert!(is_license_file(Path::new(yes)), "{yes}");
        }
        for no in ["a/copyright.h", "a/license.c", "a/licenses.py", "a/README"] {
            assert!(!is_license_file(Path::new(no)), "{no}");
        }
    }

    #[test]
    fn sibling_components_are_apart() {
        let roots = ComponentRoots::from_paths(
            [
                "LICENSE",
                "lib/x/COPYRIGHT",
                "lib/y/COPYING",
                "lib/x/sub/LICENSE",
            ]
            .iter()
            .map(Path::new),
        );
        let apart = |a: &str, b: &str| roots.apart(Path::new(a), Path::new(b));
        assert!(apart("lib/x/src/a.c", "lib/y/src/b.c"));
        assert!(!apart("lib/x/src/a.c", "lib/x/compat/b.c"));
        // A component inside the caller's, and the other way round.
        assert!(!apart("lib/x/src/a.c", "lib/x/sub/b.c"));
        assert!(!apart("lib/x/sub/b.c", "lib/x/src/a.c"));
        // Under the tree's own root license only.
        assert!(!apart("lib/x/src/a.c", "tools/t.c"));
        assert!(!apart("tools/t.c", "lib/y/b.c"));
    }
}
