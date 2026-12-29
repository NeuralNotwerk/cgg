//! Jinja and Django templates (`cgg_lang::jinja`) reached by name.
//!
//! - A Python call rendering a template (`render_template('users.html')`,
//!   `render(request, 'app/list.html')`, a `jinja-render` view ref) reaches
//!   the template's `Jinja_<file>` function from the callable holding the
//!   call (`Via::Dispatch("jinja-render")`, `low`);
//! - a template's `{% extends/include/import/from 'x' %}` (`jinja-include`)
//!   reaches template `x` from the including template's function
//!   (`Via::Dispatch("jinja-include")`, `low`).
//!
//! A name is looked up as a path under a `templates/` directory (Flask,
//! Django app and project templates), else as a path suffix; several
//! matches narrow to those sharing the most leading directories with the
//! referring file, and more than [`CAP`] left bind nothing.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::jinja::{INCLUDE_KIND, RENDER_KIND};

const CAP: usize = 5;

pub fn edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let refs: Vec<(&FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| f.language == "python")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| v.kind == RENDER_KIND || v.kind == INCLUDE_KIND)
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    // Below the root: a `templates/` directory the tree sits in is not
    // the tree's.
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path_below_root().replace('\\', "/"))
            .unwrap_or_default()
    };
    // Each template's function, by path; each Python file's spans.
    let mut templates: Vec<(String, CallableId)> = Vec::new();
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    for c in graph.callables.values().filter(|c| c.language == "python") {
        by_file
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
        if c.simple_name.starts_with(cgg_core::JINJA_FUNCTION_PREFIX)
            && c.qualified_name
                .rsplit('.')
                .next()
                .is_some_and(|n| n == c.simple_name)
            && c.start_line == 1
        {
            templates.push((path_of(c.file), c.id));
        }
    }
    templates.sort();
    let shared = |a: &str, b: &str| {
        a.split('/')
            .zip(b.split('/'))
            .take_while(|(x, y)| x == y)
            .count()
    };
    let lookup = |from: &str, name: &str| -> Vec<CallableId> {
        let name = name.trim_start_matches("./").trim_start_matches('/');
        let under: Vec<&(String, CallableId)> = templates
            .iter()
            .filter(|(p, _)| p.ends_with(&format!("templates/{name}")))
            .collect();
        let cands = if under.is_empty() {
            templates
                .iter()
                .filter(|(p, _)| p == name || p.ends_with(&format!("/{name}")))
                .collect()
        } else {
            under
        };
        let best = cands
            .iter()
            .map(|(p, _)| shared(p, from))
            .max()
            .unwrap_or(0);
        let kept: Vec<CallableId> = cands
            .iter()
            .filter(|(p, _)| shared(p, from) == best)
            .map(|(_, id)| *id)
            .collect();
        if kept.len() > CAP { Vec::new() } else { kept }
    };
    let render = ResolverId::new("jinja-render");
    let include = ResolverId::new("jinja-include");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in refs {
        let from = path_of(f.file);
        // The source: the innermost callable holding the call, or for an
        // include, the template's own function.
        let spans = by_file.get(&f.file);
        let src = if v.kind == INCLUDE_KIND {
            templates
                .iter()
                .find(|(p, _)| *p == from)
                .map(|(_, id)| *id)
        } else {
            spans.and_then(|s| {
                s.iter()
                    .filter(|(a, b, _)| *a <= v.site_byte && v.site_byte < *b)
                    .min_by_key(|(a, b, _)| b - a)
                    .map(|(_, _, id)| *id)
            })
        };
        let Some(src) = src else {
            continue;
        };
        let (resolver, via) = if v.kind == INCLUDE_KIND {
            (&include, "jinja-include")
        } else {
            (&render, "jinja-render")
        };
        let targets = lookup(&from, &v.name);
        // Macros the tag imports, called in this template.
        if v.kind == INCLUDE_KIND {
            macro_edges(graph, f, v, &targets, spans, &mut seen, &mut out);
        }
        for dst in targets {
            if dst != src && seen.insert((src, dst, v.site_line)) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: v.site_line,
                    site_byte: v.site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dispatch(via.into()),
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

/// `{% from 'x' import m as n %}` then `n(…)`, or `{% import 'x' as f %}`
/// then `f.m(…)`: the call reaches macro `m` of template `x`
/// (`Via::Dispatch("jinja-macro")`, `medium`).
fn macro_edges(
    graph: &Graph,
    f: &FileFacts,
    v: &cgg_core::ViewRef,
    targets: &[CallableId],
    spans: Option<&Vec<(u32, u32, CallableId)>>,
    seen: &mut BTreeSet<(CallableId, CallableId, u32)>,
    out: &mut Vec<CallEdge>,
) {
    use cgg_lang::angularjs::field;
    let alias = field(&v.detail, "alias");
    // local name -> macro name
    let names: BTreeMap<&str, &str> = field(&v.detail, "names")
        .map(|l| {
            l.split(',')
                .filter(|n| !n.is_empty())
                .map(|n| match n.split_once(':') {
                    Some((m, local)) => (local, m),
                    None => (n, n),
                })
                .collect()
        })
        .unwrap_or_default();
    if alias.is_none() && names.is_empty() {
        return;
    }
    // Macro name -> callables, among the targets' own macros.
    let mut macros: BTreeMap<&str, Vec<CallableId>> = BTreeMap::new();
    for t in targets {
        let Some(tc) = graph.callables.get(t) else {
            continue;
        };
        let prefix = format!("{}.", tc.qualified_name);
        for c in graph.callables.values().filter(|c| c.file == tc.file) {
            if c.qualified_name
                .strip_prefix(&prefix)
                .is_some_and(|rest| !rest.contains('.'))
            {
                macros.entry(c.simple_name.as_str()).or_default().push(c.id);
            }
        }
    }
    let resolver = ResolverId::new("jinja-macro");
    for r in f.references.iter().filter(|r| !r.value_ref) {
        let m = if r.receiver_hint.is_empty() {
            names.get(r.name.as_str()).copied()
        } else if alias == Some(r.receiver_hint.as_str()) {
            Some(r.name.as_str())
        } else {
            None
        };
        let Some(dsts) = m.and_then(|m| macros.get(m)) else {
            continue;
        };
        let Some(src) = spans.and_then(|s| {
            s.iter()
                .filter(|(a, b, _)| *a <= r.site_byte && r.site_byte < *b)
                .min_by_key(|(a, b, _)| b - a)
                .map(|(_, _, id)| *id)
        }) else {
            continue;
        };
        for &dst in dsts {
            if seen.insert((src, dst, r.site_line)) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence: Confidence::Medium,
                    via: Via::Dispatch("jinja-macro".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
}
