//! CMake: the files `include()`, `find_package()` and `add_subdirectory()`
//! run, and the files loaded together with one.
//!
//! A CMake command is global once the file defining it has run, so a call
//! reaches the commands of the files its own file runs, and those of the
//! files run before it by whichever file runs it.

use cgg_core::{FileFacts, ImportRecord, ids::FileId};
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// The most files one statement or call may be bound to by guess.
const MAX_COPIES: usize = 3;
/// How many files the search for what is loaded with a file visits.
const MAX_LOADED: usize = 4096;

/// A file a statement runs, and whether it is a guess among copies.
type Target<'a> = (&'a FileFacts, bool);

#[derive(Default)]
pub(crate) struct CmakeFiles<'a> {
    /// The statement's file and byte → what it runs.
    targets: HashMap<(FileId, u32), Vec<Target<'a>>>,
    /// File → the files it runs, and the files that run it.
    runs: HashMap<FileId, Vec<FileId>>,
    run_by: HashMap<FileId, Vec<FileId>>,
}

impl<'a> CmakeFiles<'a> {
    pub(crate) fn build(facts: &'a [FileFacts]) -> Self {
        let files: Vec<&FileFacts> =
            facts.iter().filter(|f| f.language == "cmake").collect();
        let mut out = CmakeFiles::default();
        if files.is_empty() {
            return out;
        }
        let by_path: HashMap<&Path, &FileFacts> =
            files.iter().map(|f| (f.path.as_path(), *f)).collect();
        let mut by_last: HashMap<&std::ffi::OsStr, Vec<&FileFacts>> = HashMap::new();
        for f in &files {
            if let Some(n) = f.path.file_name() {
                by_last.entry(n).or_default().push(f);
            }
        }
        let found: Vec<Vec<(u32, Vec<Target<'a>>)>> = files
            .par_iter()
            .map(|f| {
                f.imports
                    .iter()
                    .map(|i| (i.site_byte, targets(f, i, &by_path, &by_last)))
                    .filter(|(_, t)| !t.is_empty())
                    .collect()
            })
            .collect();
        for (f, statements) in files.iter().zip(found) {
            for (byte, targets) in statements {
                for (t, _) in &targets {
                    let runs = out.runs.entry(f.file).or_default();
                    if !runs.contains(&t.file) {
                        runs.push(t.file);
                        out.run_by.entry(t.file).or_default().push(f.file);
                    }
                }
                out.targets
                    .entry((f.file, byte))
                    .or_default()
                    .extend(targets);
            }
        }
        out
    }

    /// The files the statement `imp` of `file` runs.
    pub(crate) fn targets(&self, file: FileId, imp: &ImportRecord) -> &[Target<'a>] {
        self.targets
            .get(&(file, imp.site_byte))
            .map_or(&[], Vec::as_slice)
    }

    /// Of `candidates` (each with its file), those in the files loaded with
    /// `file`: run by the nearest file that runs it, directly or not. Empty
    /// when none is, or the search grows too large to say.
    pub(crate) fn loaded_with<T: Copy>(
        &self,
        file: FileId,
        candidates: &[(T, FileId)],
    ) -> Vec<T> {
        let mut loaded: HashSet<FileId> = HashSet::from([file]);
        let mut climbed: HashSet<FileId> = HashSet::from([file]);
        let mut level = vec![file];
        while !level.is_empty() {
            let mut above: Vec<FileId> = Vec::new();
            for f in level.iter().filter_map(|f| self.run_by.get(f)).flatten() {
                if climbed.insert(*f) {
                    above.push(*f);
                }
            }
            let mut stack = above.clone();
            while let Some(f) = stack.pop() {
                if !loaded.insert(f) {
                    continue;
                }
                if loaded.len() > MAX_LOADED {
                    return Vec::new();
                }
                stack.extend(self.runs.get(&f).into_iter().flatten());
            }
            let hits: Vec<T> = candidates
                .iter()
                .filter(|(_, f)| loaded.contains(f))
                .map(|(c, _)| *c)
                .collect();
            if !hits.is_empty() {
                return if hits.len() <= MAX_COPIES {
                    hits
                } else {
                    Vec::new()
                };
            }
            level = above;
        }
        Vec::new()
    }
}

/// What follows the variable a path starts with (`${PROJECT_SOURCE_DIR}/x`).
fn after_variable(path: &str) -> Option<&str> {
    path.strip_prefix("${")?.split_once("}/").map(|(_, r)| r)
}

/// The files the statement `imp` of `from` runs. A path is looked for in the
/// directory of `from`, then in those above it; a module (`include(M)`,
/// `find_package(P)`) and a path under a variable anywhere in the tree: the
/// one file, or of several copies, as a guess, those nearest `from`.
fn targets<'a>(
    from: &FileFacts,
    imp: &ImportRecord,
    by_path: &HashMap<&Path, &'a FileFacts>,
    by_last: &HashMap<&std::ffi::OsStr, Vec<&'a FileFacts>>,
) -> Vec<Target<'a>> {
    let written = imp.path.trim();
    let variable = after_variable(written);
    let path = variable.unwrap_or(written).trim_end_matches('/');
    if path.is_empty() || path.contains('$') {
        return Vec::new();
    }
    let subdirectory = imp.kind == "add_subdirectory";
    let names = match imp.kind.as_str() {
        "add_subdirectory" => vec![format!("{path}/CMakeLists.txt")],
        "find_package" => vec![
            format!("Find{path}.cmake"),
            format!("{path}Config.cmake"),
            format!("{}-config.cmake", path.to_ascii_lowercase()),
        ],
        _ if path.ends_with(".cmake") => vec![path.to_string()],
        _ => vec![path.to_string(), format!("{path}.cmake")],
    };
    let dir = from.path.parent().unwrap_or(Path::new(""));
    // `add_subdirectory(src)` is relative to the directory of the
    // `CMakeLists.txt` it is written in.
    let own_dir_only = subdirectory
        && variable.is_none()
        && from.path.file_name().is_some_and(|n| n == "CMakeLists.txt");
    let mut out: Vec<Target<'a>> = Vec::new();
    for name in names {
        let name = Path::new(&name);
        let dotted = name.components().any(|c| {
            matches!(
                c,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        });
        let above = if own_dir_only || dotted {
            1
        } else {
            usize::MAX
        };
        let near = dir.ancestors().take(above).find_map(|d| {
            let mut p = d.join(name);
            if dotted {
                p = crate::cross_file::normalize_lexically(&p);
            }
            by_path.get(p.as_path()).filter(|f| f.file != from.file)
        });
        if let Some(f) = near {
            out.push((f, false));
            continue;
        }
        if own_dir_only {
            continue;
        }
        let suffix: std::path::PathBuf = name
            .components()
            .skip_while(|c| {
                matches!(
                    c,
                    std::path::Component::CurDir | std::path::Component::ParentDir
                )
            })
            .collect();
        let copies: Vec<&'a FileFacts> = suffix
            .file_name()
            .and_then(|n| by_last.get(n))
            .into_iter()
            .flatten()
            .filter(|f| f.file != from.file && f.path.ends_with(&suffix))
            .copied()
            .collect();
        if let [one] = copies.as_slice() {
            out.push((one, false));
            continue;
        }
        let shared = |f: &FileFacts| {
            f.path
                .components()
                .zip(dir.components())
                .take_while(|(a, b)| a == b)
                .count()
        };
        let Some(best) = copies.iter().map(|f| shared(f)).max() else {
            continue;
        };
        let nearest: Vec<&'a FileFacts> =
            copies.into_iter().filter(|f| shared(f) == best).collect();
        if nearest.len() <= MAX_COPIES {
            out.extend(nearest.into_iter().map(|f| (f, true)));
        }
    }
    out
}
