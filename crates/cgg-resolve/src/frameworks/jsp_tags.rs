//! A JSP page's custom tag of a `uri` taglib (`cgg_lang::jsp::tag_refs`)
//! runs the handler class the library's descriptor names for it
//! (`<tag-class>`): the container constructs it, calls a setter per
//! attribute written, then the tag lifecycle (`doStartTag`, `doInitBody`,
//! `doAfterBody`, `doEndTag`; `doTag` for a simple tag). The page method
//! holding the tag gets a `Via::Dispatch("jsp-tag")` edge to each of those
//! the class declares or inherits in the tree, at `medium`: the descriptor
//! is declarative, but which lifecycle methods run depends on what they
//! return.

use std::collections::BTreeSet;

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, ResolverId};
use cgg_lang::jsp::TagLibraries;

/// The tag handler methods the container calls.
const LIFECYCLE: &[&str] = &[
    "<init>",
    "doStartTag",
    "doInitBody",
    "doAfterBody",
    "doEndTag",
    "doTag",
];

pub fn tag_edges(
    graph: &Graph,
    facts: &[FileFacts],
    libs: &TagLibraries,
) -> Vec<CallEdge> {
    if libs.is_empty() {
        return Vec::new();
    }
    let refs: Vec<(&FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| f.language == "java")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| v.kind == cgg_lang::jsp::TAG_KIND)
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    let members = super::spring::JavaMembers::new(graph, facts);
    let field = |detail: &str, key: &str| -> String {
        detail
            .lines()
            .find_map(|l| l.strip_prefix(key).and_then(|r| r.strip_prefix('=')))
            .unwrap_or("")
            .to_string()
    };
    let resolver = ResolverId::new("jsp-tag");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in refs {
        // The innermost page method holding the tag's line.
        let Some((src, src_byte)) = graph
            .callables
            .values()
            .filter(|c| {
                c.file == f.file
                    && c.start_line <= v.site_line
                    && v.site_line <= c.end_line
            })
            .min_by_key(|c| (c.end_line - c.start_line, c.id))
            .map(|c| (c.id, c.start_byte))
        else {
            continue;
        };
        let uri = field(&v.detail, "uri");
        let setters: Vec<String> = field(&v.detail, "attrs")
            .split(',')
            .filter(|a| !a.is_empty())
            .map(|a| {
                let mut c = a.chars();
                let first = c.next().map(|x| x.to_uppercase().collect::<String>());
                format!("set{}{}", first.unwrap_or_default(), c.as_str())
            })
            .collect();
        for class in libs.classes(&uri, &v.name) {
            for m in LIFECYCLE
                .iter()
                .map(|s| s.to_string())
                .chain(setters.iter().cloned())
            {
                for dst in members.find(class, &m) {
                    if dst != src && seen.insert((src, dst, v.site_line)) {
                        out.push(CallEdge {
                            src,
                            dst,
                            site_line: v.site_line,
                            // The tag's byte is the page's, not the
                            // converted Java's: anchor at the method.
                            site_byte: src_byte,
                            confidence: Confidence::Medium,
                            via: Via::Dispatch("jsp-tag".into()),
                            resolver: resolver.clone(),
                            weight: 1,
                            uncertain: None,
                            removed: false,
                        });
                    }
                }
            }
        }
    }
    out
}
