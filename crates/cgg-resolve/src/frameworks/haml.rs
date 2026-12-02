//! A HAML or ERB view (`cgg_lang::haml`, `erb`) reaches an application helper through
//! the helper bases `cgg_lang::haml::settle_helpers` gives it: Rails'
//! `include_all_helpers` convention, not something the source writes.
//! Such an edge is `low`, with resolver `rails-view-helper`.

use cgg_core::graph::{Confidence, Graph};
use cgg_core::ids::ResolverId;

/// Cap view → helper edges at `low`. Returns how many were `high` and
/// how many `medium` before.
pub fn cap_helper_edges(graph: &mut Graph) -> (u64, u64) {
    let is_view = cgg_core::is_ruby_view_class;
    let helper_owner = |qn: &str| {
        crate::names::owner_from_qn(qn)
            .and_then(|o| o.rsplit("::").next())
            .is_some_and(|o| o.ends_with("Helper"))
    };
    let mut targets = Vec::new();
    for (i, e) in graph.edges.iter().enumerate() {
        let (Some(s), Some(d)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        else {
            continue;
        };
        if s.language == "ruby"
            && d.language == "ruby"
            && is_view(&s.qualified_name)
            && !is_view(&d.qualified_name)
            && helper_owner(&d.qualified_name)
            && e.confidence != Confidence::Low
        {
            targets.push(i);
        }
    }
    let (mut high, mut medium) = (0, 0);
    let resolver = ResolverId::new("rails-view-helper");
    for i in targets {
        let e = &mut graph.edges[i];
        match e.confidence {
            Confidence::High => high += 1,
            Confidence::Medium => medium += 1,
            Confidence::Low => {}
        }
        e.confidence = Confidence::Low;
        e.resolver = resolver.clone();
    }
    (high, medium)
}

/// A view's `render 'x'` / `render partial: 'x'` (`cgg_lang::erb::render_refs`)
/// to the partial it names, by Rails' lookup: a name holding `/` is under
/// the views root (the path up to its last `views/`), a bare one in the
/// rendering view's own directory; either way the file is `_<last>.*`
/// (`_nav.html.erb`, `_nav.haml`). `Via::Dispatch("rails-partial")` at
/// `low`: the lookup also tries the controller's inherited view paths and
/// formats, which are not read.
pub fn partial_edges(
    graph: &Graph,
    facts: &[cgg_core::FileFacts],
) -> Vec<cgg_core::graph::CallEdge> {
    use cgg_core::graph::{CallEdge, Via};
    use std::collections::{BTreeMap, BTreeSet};
    let refs: Vec<(&cgg_core::FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| f.language == "ruby")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| v.kind == cgg_lang::erb::RENDER_KIND)
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    let path_of = |file: cgg_core::ids::FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    // Each view's body, by (directory, file name), and each file's spans.
    let mut bodies: BTreeMap<(String, String), Vec<cgg_core::ids::CallableId>> =
        BTreeMap::new();
    let mut spans: BTreeMap<
        cgg_core::ids::FileId,
        Vec<(u32, u32, cgg_core::ids::CallableId)>,
    > = BTreeMap::new();
    for c in graph.callables.values().filter(|c| c.language == "ruby") {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
        if c.simple_name == cgg_core::HAML_VIEW_METHOD
            && cgg_core::is_ruby_view_class(&c.qualified_name)
        {
            let p = path_of(c.file);
            let (dir, name) = p.rsplit_once('/').unwrap_or(("", p.as_str()));
            bodies
                .entry((dir.to_string(), name.to_string()))
                .or_default()
                .push(c.id);
        }
    }
    let resolver = ResolverId::new("rails-partial");
    let mut seen: BTreeSet<(cgg_core::ids::CallableId, cgg_core::ids::CallableId, u32)> =
        BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in refs {
        let p = path_of(f.file);
        let dir = p.rsplit_once('/').map_or("", |(d, _)| d);
        let partial = v.name.trim_start_matches('/');
        let (sub, last) = partial.rsplit_once('/').unwrap_or(("", partial));
        let target_dir = if sub.is_empty() {
            dir.to_string()
        } else {
            let root = p
                .rfind("views/")
                .map_or(String::new(), |at| p[..at + "views".len()].to_string());
            if root.is_empty() {
                sub.to_string()
            } else {
                format!("{root}/{sub}")
            }
        };
        let prefix = format!("_{last}.");
        let targets: Vec<cgg_core::ids::CallableId> = bodies
            .range((target_dir.clone(), String::new())..)
            .take_while(|((d, _), _)| *d == target_dir)
            .filter(|((_, n), _)| n.starts_with(&prefix))
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        if targets.is_empty() {
            continue;
        }
        let Some(src) = spans.get(&f.file).and_then(|s| {
            s.iter()
                .filter(|(a, b, _)| *a <= v.site_byte && v.site_byte < *b)
                .min_by_key(|(a, b, _)| b - a)
                .map(|(_, _, id)| *id)
        }) else {
            continue;
        };
        for dst in targets {
            if dst != src && seen.insert((src, dst, v.site_byte)) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: v.site_line,
                    site_byte: v.site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dispatch("rails-partial".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                });
            }
        }
    }
    out
}
