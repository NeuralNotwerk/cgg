//! A HAML or ERB view (`cgg_lang::haml`, `erb`) reaches an application helper through
//! the helper bases `cgg_lang::haml::settle_helpers` gives it: Rails'
//! `include_all_helpers` convention, not something the source writes.
//! Such an edge is `low`, with resolver `rails-view-helper`.

use cgg_core::graph::{Confidence, Graph, Uncertainty};
use cgg_core::ids::ResolverId;

/// Cap an EEx/HEEx template's edges to other modules at `medium`: the
/// template reaches them through the scope `cgg_lang::eex::settle_views`
/// infers from Phoenix's file conventions (and one hop of `use`), never
/// through an import the template writes. Returns how many were `high`.
pub fn cap_template_edges(graph: &mut Graph) -> u64 {
    let module = |qn: &str| qn.rsplit_once("::").map_or("", |(m, _)| m).to_string();
    let mut capped = 0;
    let ids: Vec<usize> = graph
        .edges
        .iter()
        .enumerate()
        .filter(|(_, e)| e.confidence == Confidence::High)
        .filter_map(|(i, e)| {
            let s = graph.callables.get(&e.src)?;
            let d = graph.callables.get(&e.dst)?;
            (s.language == "elixir"
                && s.qualified_name.starts_with(cgg_core::EEX_CLASS_PREFIX)
                && module(&s.qualified_name) != module(&d.qualified_name))
            .then_some(i)
        })
        .collect();
    for i in ids {
        graph.edges[i].confidence = Confidence::Medium;
        graph.edges[i].uncertain = Some(Uncertainty::NameOnly);
        capped += 1;
    }
    capped
}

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
        e.uncertain = Some(Uncertainty::NameOnly);
        e.resolver = resolver.clone();
    }
    (high, medium)
}

/// A Phoenix template's `render "x.html"` (`cgg_lang::eex::render_refs`) links
/// the same way to `x.html.*` in its own directory
/// (`Via::Dispatch("phoenix-render")` at `low`).
///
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
        .filter(|f| matches!(f.language.as_str(), "ruby" | "elixir"))
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| {
            v.kind == cgg_lang::erb::RENDER_KIND || v.kind == cgg_lang::eex::RENDER_KIND
        })
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    // Below the root: a `views/` directory the tree sits in is not the
    // views root, and a partial named with a `/` is looked up from the
    // root when the tree has none.
    let path_of = |file: cgg_core::ids::FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path_below_root().replace('\\', "/"))
            .unwrap_or_default()
    };
    // Each view's body, by (directory, file name), and each file's spans.
    let mut bodies: BTreeMap<(String, String), Vec<cgg_core::ids::CallableId>> =
        BTreeMap::new();
    let mut spans: BTreeMap<
        cgg_core::ids::FileId,
        Vec<(u32, u32, cgg_core::ids::CallableId)>,
    > = BTreeMap::new();
    for c in graph
        .callables
        .values()
        .filter(|c| matches!(c.language.as_str(), "ruby" | "elixir"))
    {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
        if c.simple_name == cgg_core::HAML_VIEW_METHOD
            && (cgg_core::is_ruby_view_class(&c.qualified_name)
                || c.qualified_name.starts_with(cgg_core::EEX_CLASS_PREFIX))
        {
            let p = path_of(c.file);
            let (dir, name) = p.rsplit_once('/').unwrap_or(("", p.as_str()));
            bodies
                .entry((dir.to_string(), name.to_string()))
                .or_default()
                .push(c.id);
        }
    }
    let rails = ResolverId::new("rails-partial");
    let phoenix = ResolverId::new("phoenix-render");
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
        // Rails: `_x.*`; Phoenix: the template named in full, `x.html.*`.
        let prefix = if v.kind == cgg_lang::eex::RENDER_KIND {
            format!("{last}.")
        } else {
            format!("_{last}.")
        };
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
        let family = if v.kind == cgg_lang::eex::RENDER_KIND {
            "phoenix-render"
        } else {
            "rails-partial"
        };
        for dst in targets {
            if dst != src && seen.insert((src, dst, v.site_byte)) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: v.site_line,
                    site_byte: v.site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dispatch(family.into()),
                    resolver: if family == "phoenix-render" {
                        phoenix.clone()
                    } else {
                        rails.clone()
                    },
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    out
}
