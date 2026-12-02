//! A HAML view (`cgg_lang::haml`) reaches an application helper through
//! the helper bases `cgg_lang::haml::settle_helpers` gives it: Rails'
//! `include_all_helpers` convention, not something the source writes.
//! Such an edge is `low`, with resolver `rails-view-helper`.

use cgg_core::graph::{Confidence, Graph};
use cgg_core::ids::ResolverId;

/// Cap view → helper edges at `low`. Returns how many were `high` and
/// how many `medium` before.
pub fn cap_helper_edges(graph: &mut Graph) -> (u64, u64) {
    let is_view = |qn: &str| qn.starts_with(cgg_core::HAML_CLASS_PREFIX);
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
