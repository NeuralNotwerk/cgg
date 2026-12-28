//! What a JS/TS mixin adds to a class: `class App extends Boot(Rest)` has the
//! methods of the class `Boot` returns, besides those of `Rest`.
//!
//! The class a mixin returns has no name another file can write, so its
//! methods are found by where they stand: inside a function of the mixin's
//! name. That is a guess by name, never better than `medium`.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::CallableNode;
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{CallableKind, FileFacts, Graph};
use cgg_lang::plugins::{CLASS_BASES_KIND, MIXIN_CALL};

#[derive(Debug, Default)]
pub(crate) struct Mixins {
    /// The mixins a class's `extends` calls, by the class's simple name.
    of: HashMap<String, Vec<String>>,
    /// The methods inside the functions of those names, by mixin and name.
    members: HashMap<String, HashMap<String, Vec<CallableId>>>,
}

impl Mixins {
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut out = Mixins::default();
        for v in facts
            .iter()
            .filter(|f| matches!(f.language.as_str(), "javascript" | "typescript"))
            .flat_map(|f| &f.view_refs)
            .filter(|v| v.kind == CLASS_BASES_KIND)
        {
            for m in v.detail.lines().filter_map(|l| l.strip_prefix(MIXIN_CALL)) {
                let class = v.name.rsplit('.').next().unwrap_or(&v.name);
                let slot = out.of.entry(class.to_string()).or_default();
                if !slot.iter().any(|s| s == m) {
                    slot.push(m.to_string());
                }
            }
        }
        if out.of.is_empty() {
            return out;
        }
        let named: HashSet<&str> =
            out.of.values().flatten().map(String::as_str).collect();
        let js = |c: &&CallableNode| {
            matches!(c.language.as_str(), "javascript" | "typescript")
        };
        let files: HashSet<FileId> = graph
            .callables
            .values()
            .filter(js)
            .filter(|c| named.contains(c.simple_name.as_str()))
            .map(|c| c.file)
            .collect();
        let mut inside: Vec<&CallableNode> = graph
            .callables
            .values()
            .filter(|c| files.contains(&c.file))
            .filter(|c| {
                c.kind == CallableKind::Method || named.contains(c.simple_name.as_str())
            })
            .collect();
        inside.sort_by_key(|c| (c.file, c.start_byte, std::cmp::Reverse(c.end_byte)));
        // The mixins around each method, innermost last.
        let mut around: Vec<&CallableNode> = Vec::new();
        for c in inside {
            while around
                .last()
                .is_some_and(|m| m.file != c.file || m.end_byte <= c.start_byte)
            {
                around.pop();
            }
            if named.contains(c.simple_name.as_str()) && c.kind != CallableKind::Method {
                around.push(c);
            } else if let Some(m) = around.last() {
                out.members
                    .entry(m.simple_name.clone())
                    .or_default()
                    .entry(c.simple_name.clone())
                    .or_default()
                    .push(c.id);
            }
        }
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.members.is_empty()
    }

    /// The methods `name` a mixin of one of `classes` declares.
    pub(crate) fn members<'c>(
        &self,
        classes: impl Iterator<Item = &'c String>,
        name: &str,
    ) -> Vec<CallableId> {
        let mut mixins: Vec<&String> =
            classes.filter_map(|c| self.of.get(c)).flatten().collect();
        mixins.sort_unstable();
        mixins.dedup();
        mixins
            .into_iter()
            .filter_map(|m| self.members.get(m)?.get(name))
            .flatten()
            .copied()
            .collect()
    }
}
