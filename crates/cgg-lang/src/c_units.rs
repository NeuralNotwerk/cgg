//! Which C-family files are compiled together, by their `#include` lines.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use cgg_core::FileFacts;

/// A file compiled by itself, by its extension.
pub fn is_source_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "c" | "cc" | "cpp" | "cxx" | "c++" | "cu" | "hip" | "m" | "mm"
        )
    })
}

/// Whether the head of a function's signature says `static`.
pub fn says_static(signature: &str) -> bool {
    let head = signature.split('(').next().unwrap_or(signature);
    head.split_whitespace().any(|w| w == "static")
}

fn last(path: &str) -> &str {
    path.trim().rsplit(['/', '\\']).next().unwrap_or(path)
}

/// Whether a function private to one file is seen from another, before the
/// files have ids. Read only for the functions asked about.
pub(crate) struct Units<'a> {
    files: Vec<&'a FileFacts>,
    by_last: HashMap<&'a str, Vec<usize>>,
    /// The last segments of every include.
    included: HashSet<&'a str>,
    /// File -> the files its includes reach.
    closures: HashMap<usize, HashSet<usize>>,
}

fn includes(f: &FileFacts) -> impl Iterator<Item = &str> {
    f.imports
        .iter()
        .filter(|i| matches!(i.kind.as_str(), "include" | "system-include"))
        .map(|i| i.path.trim())
}

impl<'a> Units<'a> {
    pub(crate) fn of(files: Vec<&'a FileFacts>) -> Self {
        let mut by_last: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut included = HashSet::new();
        for (i, f) in files.iter().enumerate() {
            if !cgg_core::same_family(&f.language, "c") {
                continue;
            }
            if let Some(name) = f.path.file_name().and_then(|n| n.to_str()) {
                by_last.entry(name).or_default().push(i);
            }
            included.extend(includes(f).map(last));
        }
        Self {
            files,
            by_last,
            included,
            closures: HashMap::new(),
        }
    }

    /// Whether the file `i` is a source file that no file of the tree
    /// includes: a translation unit's own.
    pub(crate) fn is_unit(&self, i: usize) -> bool {
        let path = &self.files[i].path;
        is_source_file(path)
            && path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| !self.included.contains(n))
    }

    /// The files an include of the file `from` may name: the one at that
    /// path beside it, else every one whose path ends so.
    fn named(&self, from: usize, path: &str) -> Vec<usize> {
        let Some(all) = self.by_last.get(last(path)) else {
            return Vec::new();
        };
        let path = path.replace('\\', "/");
        let mut beside = PathBuf::new();
        let dir = self.files[from].path.parent().unwrap_or(Path::new(""));
        for c in dir.join(&path).components() {
            match c {
                Component::ParentDir => {
                    beside.pop();
                }
                Component::CurDir => {}
                c => beside.push(c),
            }
        }
        if let Some(one) = all.iter().find(|i| self.files[**i].path == beside) {
            return vec![*one];
        }
        let tail: PathBuf = Path::new(&path)
            .components()
            .filter(|c| matches!(c, Component::Normal(_)))
            .collect();
        all.iter()
            .copied()
            .filter(|i| self.files[*i].path.ends_with(&tail))
            .collect()
    }

    /// Whether the includes of the file `from` reach the file `to`.
    pub(crate) fn reaches(&mut self, from: usize, to: usize) -> bool {
        if let Some(seen) = self.closures.get(&from) {
            return seen.contains(&to);
        }
        let mut seen = HashSet::from([from]);
        let mut open = vec![from];
        while let Some(f) = open.pop() {
            for path in includes(self.files[f]) {
                open.extend(self.named(f, path).into_iter().filter(|i| seen.insert(*i)));
            }
        }
        let found = seen.contains(&to);
        self.closures.insert(from, seen);
        found
    }
}
