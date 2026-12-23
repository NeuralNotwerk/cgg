//! C# accessors whose property something names.
//!
//! The default graph draws no edge for a property read, so an accessor has
//! no caller whether the whole tree reads its property or nothing does. A
//! run that looks for dead code records the property names each file uses
//! ([`cgg_core::PropertyUses`]); an accessor one of them may run is
//! withheld from the report and keeps what it calls alive. Matched by name
//! across the tree's C#, the receiver's type unread: a namesake's use
//! withholds a finding, never makes one.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::Graph;
use cgg_core::{AccessorUse, FileFacts};

/// The callables (by graph index, ascending) that are such accessors.
pub(crate) fn used_accessors(graph: &Graph, facts: &[FileFacts]) -> Vec<u32> {
    let mut read: HashSet<&str> = HashSet::new();
    let mut written: HashSet<&str> = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "csharp") {
        read.extend(f.property_uses.read.iter().map(String::as_str));
        written.extend(f.property_uses.written.iter().map(String::as_str));
        // `GetProperty("Size")`: the value it finds is read or set.
        for d in &f.dyn_uses {
            read.insert(&d.name);
            written.insert(&d.name);
        }
    }
    let used: HashMap<(cgg_core::FileId, u32), bool> = facts
        .iter()
        .flat_map(|f| {
            f.property_uses
                .accessors
                .iter()
                .map(|a| ((f.file, a.start_byte), a))
        })
        .map(|(at, a)| {
            let p = a.property.as_str();
            let runs = match a.runs_on {
                AccessorUse::Read => read.contains(p),
                AccessorUse::Write => written.contains(p),
                AccessorUse::Any => read.contains(p) || written.contains(p),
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
