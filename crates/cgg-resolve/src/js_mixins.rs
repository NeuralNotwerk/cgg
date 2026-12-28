//! What a JS/TS mixin adds to a class: `class App extends Boot(Rest)` has the
//! methods of the class `Boot` returns, besides those of `Rest`.
//!
//! The class a mixin returns has no name another file can write, so its
//! methods are found by where they stand: inside a function of the mixin's
//! name. That is a guess by name, never better than `medium`.

use std::collections::{HashMap, HashSet};

use cgg_core::ids::{CallableId, FileId};
use cgg_core::{CallableKind, FileFacts, Graph};
use cgg_lang::plugins::{CLASS_BASES_KIND, MIXIN_CALL};

#[derive(Debug, Default)]
pub(crate) struct Mixins {
    /// The mixins a class's `extends` calls, by the class's simple name.
    of: HashMap<String, Vec<String>>,
    /// Where the functions of those names stand.
    spans: HashMap<String, Vec<(FileId, u32, u32)>>,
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
        for c in graph.callables.values() {
            if matches!(c.language.as_str(), "javascript" | "typescript")
                && named.contains(c.simple_name.as_str())
            {
                out.spans.entry(c.simple_name.clone()).or_default().push((
                    c.file,
                    c.start_byte,
                    c.end_byte,
                ));
            }
        }
        out
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// Those of `named` a mixin of one of `classes` declares.
    pub(crate) fn members<'c>(
        &self,
        graph: &Graph,
        classes: impl Iterator<Item = &'c String>,
        named: &[CallableId],
    ) -> Vec<CallableId> {
        let spans: Vec<&(FileId, u32, u32)> = classes
            .filter_map(|c| self.of.get(c))
            .flatten()
            .filter_map(|m| self.spans.get(m))
            .flatten()
            .collect();
        named
            .iter()
            .copied()
            .filter(|c| {
                graph.callables.get(c).is_some_and(|n| {
                    n.kind == CallableKind::Method
                        && spans.iter().any(|(file, start, end)| {
                            *file == n.file && *start < n.start_byte && n.end_byte <= *end
                        })
                })
            })
            .collect()
    }
}
