//! C#, Apex, JavaScript, TypeScript and Dart accessors whose property
//! something names.
//!
//! The default graph draws no edge for a property read, so an accessor has
//! no caller whether the whole tree reads its property or nothing does. A
//! run that looks for dead code records the property names each file uses
//! ([`cgg_core::PropertyUses`]); an accessor one of them may run is
//! withheld from the report and keeps what it calls alive. Matched by name
//! across the tree's files of the language, the receiver's type unread: a namesake's use
//! withholds a finding, never makes one.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::Graph;
use cgg_core::{AccessorUse, FileFacts};

fn reads_properties(lang: &str) -> bool {
    matches!(
        lang,
        "csharp" | "apex" | "javascript" | "typescript" | "dart"
    )
}

/// Whose uses run whose accessors: JavaScript and TypeScript share theirs.
fn family(lang: &str) -> &str {
    match lang {
        "typescript" => "javascript",
        l => l,
    }
}

/// The callables (by graph index, ascending) that are such accessors.
pub(crate) fn used_accessors(graph: &Graph, facts: &[FileFacts]) -> Vec<u32> {
    let mut read: HashSet<(&str, &str)> = HashSet::new();
    let mut written: HashSet<(&str, &str)> = HashSet::new();
    for f in facts.iter().filter(|f| reads_properties(&f.language)) {
        let l = family(&f.language);
        read.extend(f.property_uses.read.iter().map(|n| (l, n.as_str())));
        written.extend(f.property_uses.written.iter().map(|n| (l, n.as_str())));
        // `GetProperty("Size")`: the value it finds is read or set.
        for d in &f.dyn_uses {
            read.insert((l, &d.name));
            written.insert((l, &d.name));
        }
    }
    let used: HashMap<(cgg_core::FileId, u32), bool> = facts
        .iter()
        .flat_map(|f| {
            f.property_uses
                .accessors
                .iter()
                .map(|a| ((f.file, a.start_byte), (family(&f.language), a)))
        })
        .map(|(at, (l, a))| {
            let p = (l, a.property.as_str());
            let runs = match a.runs_on {
                AccessorUse::Read => read.contains(&p),
                AccessorUse::Write => written.contains(&p),
                AccessorUse::Any => read.contains(&p) || written.contains(&p),
            };
            (at, runs)
        })
        .collect();
    if used.is_empty() {
        return Vec::new();
    }
    graph
        .callables
        .values()
        .enumerate()
        .filter(|(_, c)| used.get(&(c.file, c.start_byte)) == Some(&true))
        .map(|(i, _)| i as u32)
        .collect()
}
