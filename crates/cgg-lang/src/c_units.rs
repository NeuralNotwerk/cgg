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
    head_words(signature).any(|w| w == "static")
}

/// Whether the signature of `name` writes the scope it belongs to
/// (`int K::f() {…}`); `std::optional<int> opt()` does not.
pub fn names_scope(signature: &str, name: &str) -> bool {
    let word = format!("::{name}");
    signature.match_indices(&word).any(|(i, _)| {
        !signature[i + word.len()..]
            .starts_with(|c: char| c.is_alphanumeric() || c == '_')
    })
}

fn head_words(signature: &str) -> impl Iterator<Item = &str> {
    let head = signature.split('(').next().unwrap_or(signature);
    head.split_whitespace()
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

    /// The functions of source files that a macro makes `static`: file and
    /// definition. The macro is the file's own, else what its includes
    /// bring, and each of its definitions has to say `static`: one empty in
    /// a test build opens the function to other files.
    pub(crate) fn static_by_macro(&mut self) -> Vec<(usize, usize)> {
        let files = self.files.clone();
        let macros = || {
            let numbered = files.iter().enumerate();
            numbered.flat_map(|(i, f)| f.specifier_macros.iter().map(move |m| (i, m)))
        };
        let mut defined: HashMap<&str, Vec<(usize, bool)>> = HashMap::new();
        for (_, (name, is_static)) in macros() {
            if *is_static {
                defined.insert(name, Vec::new());
            }
        }
        if defined.is_empty() {
            return Vec::new();
        }
        for (i, (name, is_static)) in macros() {
            if let Some(at) = defined.get_mut(name.as_str()) {
                at.push((i, *is_static));
            }
        }
        let mut out = Vec::new();
        for (i, f) in files.iter().enumerate() {
            if !cgg_core::same_family(&f.language, "c") || !self.is_unit(i) {
                continue;
            }
            let mut read: HashMap<&str, bool> = HashMap::new();
            for (di, d) in f.definitions.iter().enumerate() {
                let by_macro = head_words(&d.signature_hint)
                    .filter(|w| *w != d.simple_name)
                    .any(|w| {
                        let Some((name, at)) = defined.get_key_value(w) else {
                            return false;
                        };
                        *read.entry(name).or_insert_with(|| {
                            let mut here: Vec<bool> =
                                at.iter().filter(|m| m.0 == i).map(|m| m.1).collect();
                            if here.is_empty() {
                                let brought = at.iter().filter(|m| self.reaches(i, m.0));
                                here = brought.map(|m| m.1).collect();
                            }
                            !here.is_empty() && here.iter().all(|s| *s)
                        })
                    });
                if by_macro {
                    out.push((i, di));
                }
            }
        }
        out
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
