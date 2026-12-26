//! Bash and CMake: which of one file's same-named functions a call reaches.
//!
//! A shell function or CMake command is defined when control passes its definition, so a
//! later one replaces an earlier, the arms of an `if` are alternatives, and
//! one written inside a function exists once that function has run. The
//! conditions around each are in [`DefRecord::preproc_branches`].

use cgg_core::{DefRecord, FileFacts, ids::FileId};
use cgg_lang::plugins::bash::IN_FUNCTION;
use std::collections::{HashMap, HashSet};

/// The functions a definition is written in, by their start byte.
fn functions_around(d: &DefRecord) -> impl Iterator<Item = u32> + '_ {
    d.preproc_branches
        .iter()
        .filter(|b| b.1 == IN_FUNCTION)
        .map(|b| b.0)
}

/// Of `defs`, one file's functions of one name, those a call at `site` in
/// `caller` (`None` at top level or from another file; `site` then `None`
/// for another file) may reach.
pub(crate) fn reached(
    defs: &[(u32, &DefRecord)],
    caller: Option<&DefRecord>,
    site: Option<u32>,
) -> Vec<u32> {
    // The innermost scope that holds one: a function's own definitions
    // before the call, then those of the functions around it, then the
    // file's.
    let in_scope = |d: &DefRecord| -> Option<usize> {
        let mut depth = 0;
        for f in functions_around(d) {
            let caller = caller?;
            let own = f == caller.start_byte;
            if !own && !functions_around(caller).any(|g| g == f)
                || own && site.is_some_and(|s| d.start_byte > s)
            {
                return None;
            }
            depth += 1;
        }
        (depth > 0
            || caller.is_some()
            || site.is_none_or(|s| d.start_byte < s)
            || defs
                .iter()
                .all(|(_, o)| site.is_some_and(|s| o.start_byte >= s)))
        .then_some(depth)
    };
    let deepest = defs.iter().filter_map(|(_, d)| in_scope(d)).max();
    let set: Vec<&(u32, &DefRecord)> = defs
        .iter()
        .filter(|(_, d)| deepest.is_none() || in_scope(d) == deepest)
        .collect();
    // One replaced whenever it runs: a later definition runs too.
    let replaced = |d: &DefRecord| {
        set.iter().any(|(_, e)| {
            e.start_byte > d.start_byte
                && e.preproc_branches
                    .iter()
                    // A condition around the caller held if it runs.
                    .all(|b| {
                        d.preproc_branches.contains(b)
                            || caller.is_some_and(|c| c.preproc_branches.contains(b))
                    })
        })
    };
    let live: Vec<&(u32, &DefRecord)> =
        set.iter().filter(|(_, d)| !replaced(d)).copied().collect();
    let apart = |d: &DefRecord| caller.is_some_and(|c| c.preproc_exclusive(d));
    let together: Vec<u32> = live
        .iter()
        .filter(|(_, d)| !apart(d))
        .map(|(i, _)| *i)
        .collect();
    if together.is_empty() {
        live.iter().map(|(i, _)| *i).collect()
    } else {
        together
    }
}

/// The definitions no other file's call reaches: `(file, start byte)`.
pub(crate) fn hidden_from_others(facts: &[FileFacts]) -> HashSet<(FileId, u32)> {
    let mut out = HashSet::new();
    for f in facts
        .iter()
        .filter(|f| matches!(f.language.as_str(), "bash" | "cmake"))
    {
        let mut by_name: HashMap<&str, Vec<(u32, &DefRecord)>> = HashMap::new();
        for (i, d) in f.definitions.iter().enumerate() {
            by_name
                .entry(&d.qualified_name)
                .or_default()
                .push((i as u32, d));
        }
        for defs in by_name.into_values().filter(|d| d.len() > 1) {
            let live = reached(&defs, None, None);
            out.extend(
                defs.iter()
                    .filter(|(i, _)| !live.contains(i))
                    .map(|(_, d)| (f.file, d.start_byte)),
            );
        }
    }
    out
}
