//! ASP.NET MVC view dispatch (`FileFacts::view_refs` of kind
//! `mvc-view`): `return View()` / `View("Name")` / `PartialView(…)` in
//! `XController` renders the Razor view the convention names —
//! `Views/X/<Name>.cshtml`, else `Views/Shared/<Name>.cshtml`, `Name`
//! being the action's own (its `Async` suffix dropped when that is what
//! exists) unless one is written; a `~/…`/`/…` path names the file.
//! The view is the `Razor_<stem>.Execute` callable `cgg_lang::razor`
//! makes of it. Every edge is `Via::Dispatch("aspnet-view")` at `low`.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};

pub fn view_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let refs: Vec<(&FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| f.language == "csharp")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| v.kind == "mvc-view")
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    // Below the root, so a view directory (`Views/`, `WEB-INF/`) the tree
    // sits in cannot complete a view's path.
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path_below_root().replace('\\', "/"))
            .unwrap_or_default()
    };
    let pages: Vec<(String, CallableId)> = graph
        .callables
        .values()
        .filter(|c| {
            c.language == "csharp"
                && c.simple_name == cgg_core::RAZOR_PAGE_METHOD
                && c.qualified_name.starts_with("Razor_")
        })
        .map(|c| (path_of(c.file), c.id))
        .collect();
    let ending = |suffix: &str| -> Vec<CallableId> {
        let suffix = suffix.trim_start_matches('/');
        pages
            .iter()
            .filter(|(p, _)| p == suffix || p.ends_with(&format!("/{suffix}")))
            .map(|(_, id)| *id)
            .collect()
    };
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, CallableId, &str)>> =
        BTreeMap::new();
    for c in graph
        .callables
        .values()
        .filter(|c| c.language == "csharp" && !c.synthetic)
    {
        by_file.entry(c.file).or_default().push((
            c.start_byte,
            c.end_byte,
            c.id,
            c.simple_name.as_str(),
        ));
    }
    let resolver = ResolverId::new("aspnet-dispatch");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in refs {
        let Some((_, _, src, action)) = by_file.get(&f.file).and_then(|cs| {
            cs.iter()
                .filter(|(s, e, _, _)| *s <= v.site_byte && v.site_byte < *e)
                .min_by_key(|(s, e, _, _)| e - s)
        }) else {
            continue;
        };
        let (ctrl, name) = v.name.split_once('/').unwrap_or(("", v.name.as_str()));
        let targets = if name.starts_with("~/")
            || name.starts_with('/')
            || name.ends_with(".cshtml")
        {
            ending(name.trim_start_matches('~'))
        } else {
            let names: Vec<String> = if name.is_empty() {
                let mut n = vec![action.to_string()];
                if let Some(s) = action.strip_suffix("Async") {
                    n.push(s.to_string());
                }
                n
            } else {
                vec![name.to_string()]
            };
            let mut hit = Vec::new();
            for n in &names {
                hit = ending(&format!("Views/{ctrl}/{n}.cshtml"));
                if hit.is_empty() {
                    hit = ending(&format!("Views/Shared/{n}.cshtml"));
                }
                if !hit.is_empty() {
                    break;
                }
            }
            hit
        };
        for dst in targets {
            if seen.insert((*src, dst, v.site_byte)) {
                out.push(CallEdge {
                    src: *src,
                    dst,
                    site_line: v.site_line,
                    site_byte: v.site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dispatch("aspnet-view".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    out
}
