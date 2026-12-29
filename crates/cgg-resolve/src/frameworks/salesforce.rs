//! Visualforce and Aura (`cgg_lang::salesforce`): a page's controller and
//! the methods its expressions call are entries, and an Aura bundle's
//! `component.get("c.method")` calls the controller's Apex method.
//!
//! Apex is case-insensitive, so class and method names are compared
//! ignoring case. A Visualforce `{!name}` reads a property or calls an
//! action; it is matched to a method `name`, an accessor `getName` or the
//! `get` of a property `name` (its `set` too where an input writes it). A
//! property without code of its own (`get; set;`) matches nothing.

use std::collections::BTreeMap;

use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, CallableKind, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, ResolverId};
use cgg_lang::salesforce::SfMarkup;

/// One markup file, by its path as the graph writes paths.
#[derive(Clone, Debug)]
pub struct MarkupDoc {
    pub path: String,
    pub markup: SfMarkup,
}

/// Apex callables by lowercased (owner, name).
fn apex_index(graph: &Graph) -> BTreeMap<(String, String), Vec<CallableId>> {
    let mut by: BTreeMap<(String, String), Vec<CallableId>> = BTreeMap::new();
    for c in graph.callables.values().filter(|c| c.language == "apex") {
        let (owner, name) = c
            .qualified_name
            .rsplit_once('.')
            .unwrap_or(("", c.qualified_name.as_str()));
        by.entry((owner.to_lowercase(), name.to_lowercase()))
            .or_default()
            .push(c.id);
    }
    by
}

fn stem(path: &str) -> &str {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.split('.').next().unwrap_or(file)
}

/// Visualforce controllers and actions, and Aura `{!c.handler}`s.
pub fn entries(graph: &Graph, docs: &[MarkupDoc]) -> Vec<FrameworkEntry> {
    let apex = apex_index(graph);
    let mut out = Vec::new();
    let mut push = |id: CallableId,
                    framework: &str,
                    kind: TrustKind,
                    route: String,
                    doc: &MarkupDoc,
                    what: &str| {
        let Some(c) = graph.callables.get(&id) else {
            return;
        };
        out.push(FrameworkEntry {
            framework: framework.to_string(),
            kind,
            shape: EntryShape::StringTarget,
            route,
            target: id,
            target_name: c.qualified_name.clone(),
            evidence: format!("{} {what}", doc.path),
            file: c.file,
            site_line: c.start_line,
            node: true,
        });
    };
    for doc in docs {
        let m = &doc.markup;
        if m.kind == "visualforce" {
            let route = format!("/apex/{}", stem(&doc.path));
            let classes: Vec<&String> =
                m.controller.iter().chain(&m.extensions).collect();
            for class in classes {
                let owner = class.to_lowercase();
                // The controller's constructor runs for the page.
                if let Some(ids) = apex.get(&(owner.clone(), owner.clone())) {
                    for id in ids {
                        push(
                            *id,
                            "visualforce",
                            TrustKind::Network,
                            route.clone(),
                            doc,
                            "controller",
                        );
                    }
                }
                for name in &m.expressions {
                    let lower = name.to_lowercase();
                    let property = format!("{owner}.{lower}");
                    let mut wanted = vec![
                        (owner.clone(), lower.clone()),
                        (owner.clone(), format!("get{lower}")),
                        (property.clone(), "get".to_string()),
                    ];
                    if m.assigned.contains(name) {
                        wanted.push((property, "set".to_string()));
                    }
                    for key in wanted {
                        if let Some(ids) = apex.get(&key) {
                            for id in ids {
                                let is_ctor = graph
                                    .callables
                                    .get(id)
                                    .is_some_and(|c| c.kind == CallableKind::Constructor);
                                if !is_ctor {
                                    push(
                                        *id,
                                        "visualforce",
                                        TrustKind::Network,
                                        route.clone(),
                                        doc,
                                        &format!("{{!{name}}}"),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        } else if m.kind == "lwc" {
            // The component class's methods, in the bundle's main module.
            let methods: Vec<&cgg_core::graph::CallableNode> = graph
                .callables
                .values()
                .filter(|c| matches!(c.language.as_str(), "javascript" | "typescript"))
                .filter(|c| {
                    graph.files.get(&c.file).is_some_and(|f| {
                        f.path.to_string_lossy().replace('\\', "/") == doc.path
                    })
                })
                .collect();
            let component = stem(&doc.path).to_string();
            for name in &m.expressions {
                for c in methods.iter().filter(|c| c.simple_name == *name) {
                    push(
                        c.id,
                        "lwc",
                        TrustKind::Ui,
                        format!("{component}:{name}"),
                        doc,
                        "template handler",
                    );
                }
            }
            // `@wire(apexMethod) member`: the wire service calls the Apex
            // method and hands the result to the member (a method is
            // called with it).
            for (line, qn, member) in &m.wires {
                let Some((class, method)) = qn.split_once('.') else {
                    continue;
                };
                let route = format!("{component}.{member}");
                let what = format!("line {line} @wire");
                if let Some(ids) =
                    apex.get(&(class.to_lowercase(), method.to_lowercase()))
                {
                    for id in ids {
                        push(
                            *id,
                            "lwc-wire",
                            TrustKind::Lifecycle,
                            route.clone(),
                            doc,
                            &what,
                        );
                    }
                }
                for c in methods.iter().filter(|c| c.simple_name == *member) {
                    push(
                        c.id,
                        "lwc-wire",
                        TrustKind::Lifecycle,
                        route.clone(),
                        doc,
                        &what,
                    );
                }
            }
        } else if m.kind == "aura" {
            // `{!c.handler}`: a function of the bundle's `*Controller.js`.
            let dir = doc.path.rsplit_once('/').map_or("", |(d, _)| d);
            for c in graph.callables.values() {
                if !matches!(c.language.as_str(), "javascript" | "typescript")
                    || !m.expressions.contains(&c.simple_name)
                {
                    continue;
                }
                let Some(f) = graph.files.get(&c.file) else {
                    continue;
                };
                let p = f.path.to_string_lossy().replace('\\', "/");
                let Some((d, file)) = p.rsplit_once('/') else {
                    continue;
                };
                if d == dir && file.ends_with("Controller.js") {
                    push(
                        c.id,
                        "aura",
                        TrustKind::Ui,
                        format!("{}:{}", stem(&doc.path), c.simple_name),
                        doc,
                        "handler",
                    );
                }
            }
        }
    }
    // A `@wire` is a decorator: an attribute match, so it stands beside the
    // Apex method's own `@AuraEnabled` entry rather than losing to it.
    for e in out.iter_mut().filter(|e| e.framework == "lwc-wire") {
        e.shape = EntryShape::Attribute;
    }
    out
}

/// Aura bundle JavaScript → its controller's Apex method, for every
/// `component.get("c.method")` site: `high` for one method of that name.
pub fn aura_edges(graph: &Graph, docs: &[MarkupDoc]) -> Vec<CallEdge> {
    let apex = apex_index(graph);
    let resolver = ResolverId::new("ffi-linker");
    let mut out = Vec::new();
    for doc in docs.iter().filter(|d| d.markup.kind == "aura") {
        let Some(controller) = &doc.markup.controller else {
            continue;
        };
        let owner = controller.to_lowercase();
        for (js, byte, method) in &doc.markup.apex_calls {
            let Some(dsts) = apex.get(&(owner.clone(), method.to_lowercase())) else {
                continue;
            };
            let js = js.to_string_lossy().replace('\\', "/");
            // The enclosing JS function: the innermost callable of that
            // file spanning the site.
            let src = graph
                .callables
                .values()
                .filter(|c| {
                    c.start_byte <= *byte
                        && *byte < c.end_byte
                        && graph.files.get(&c.file).is_some_and(|f| {
                            f.path.to_string_lossy().replace('\\', "/") == js
                        })
                })
                .min_by_key(|c| c.end_byte - c.start_byte);
            let Some(src) = src else { continue };
            let line = src.start_line;
            for dst in dsts {
                out.push(CallEdge {
                    src: src.id,
                    dst: *dst,
                    site_line: line,
                    site_byte: *byte,
                    confidence: if dsts.len() == 1 {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    },
                    via: Via::Ffi("aura-apex".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: (dsts.len() > 1)
                        .then_some(cgg_core::graph::Uncertainty::Candidates),
                    removed: false,
                });
            }
        }
    }
    out
}
