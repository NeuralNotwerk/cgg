//! Edges from a C or C++ macro invocation to the macros its replacement
//! list invokes in its turn (`FileFacts::c_macro_uses`). The preprocessor
//! model names each by its `#define`, so nothing is looked up by name.

use std::collections::HashMap;

use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::{CallableId, FileFacts, FileId, ResolverId};

use crate::cross_file::enclosing_callable_id;

pub(crate) fn link(
    graph: &Graph,
    facts: &[FileFacts],
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    edges: &mut Vec<CallEdge>,
) {
    if facts.iter().all(|f| f.c_macro_uses.is_empty()) {
        return;
    }
    let file_ids: HashMap<&std::path::Path, FileId> =
        facts.iter().map(|f| (f.path.as_path(), f.file)).collect();
    let macros: HashMap<(FileId, u32), CallableId> = graph
        .callables
        .iter()
        .filter(|(_, c)| c.attributes.iter().any(|a| a == "macro"))
        .map(|(id, c)| ((c.file, c.start_byte), *id))
        .collect();
    for f in facts {
        for u in &f.c_macro_uses {
            // The `#define` that names it, or the function calling it.
            let (src, line) = match macros.get(&(f.file, u.site_byte)) {
                Some(id) => (Some(*id), graph.callables.get(id).map(|c| c.start_line)),
                None => (
                    enclosing_callable_id(by_span, f, u.site_byte),
                    Some(u.site_line),
                ),
            };
            let dst = file_ids
                .get(&*u.file)
                .and_then(|f| macros.get(&(*f, u.def_byte)));
            let (Some(src), Some(line), Some(&dst)) = (src, line, dst) else {
                continue;
            };
            if src != dst {
                edges.push(CallEdge {
                    src,
                    dst,
                    site_line: line,
                    site_byte: u.site_byte,
                    confidence: Confidence::Medium,
                    via: Via::Direct,
                    resolver: ResolverId::new("c-macro-body"),
                    weight: 1,
                    uncertain: Some(Uncertainty::Preprocessor),
                    removed: false,
                });
            }
        }
    }
}
