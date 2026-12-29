//! AngularJS 1.x wiring written as strings (`cgg_lang::angularjs`):
//!
//! - **dependency injection**: a registered function's injected names (its
//!   DI array, `$inject`, else its parameter names) to the functions that
//!   register those services (`factory`/`service`/`provider`, and
//!   `XProvider` to `provider('X')`) — `Via::Dispatch("angularjs-di")` at
//!   `low`;
//! - **routes**: `$routeProvider.when` / `$stateProvider.state` — a
//!   `network` entry (`angularjs-route`, routed by the path) on the
//!   component or controller the route renders;
//! - **templates**: `ng-click`, `ng-submit`, … in an HTML template a
//!   component, directive or route names by `templateUrl` (or that names
//!   its controller with `ng-controller`) — a `ui` entry
//!   (`angularjs-template`) on each controller method the expression calls.
//!
//! Everything is matched by name, so the edges are `low` and the entries
//! carry their evidence.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::{Template, called_methods, camel, field};

/// Service registrars a DI name reaches.
const SERVICE_KINDS: &[&str] = &["factory", "service", "provider"];

struct Reg {
    kind: String,
    name: String,
    handler: Vec<CallableId>,
    detail: String,
}

fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

/// The registrations of the run, with their handler functions found.
fn registry(graph: &Graph, facts: &[FileFacts]) -> Vec<Reg> {
    if facts
        .iter()
        .all(|f| !f.view_refs.iter().any(|v| v.kind == "ng-register"))
    {
        return Vec::new();
    }
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, &str, CallableId)>> =
        BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<CallableId>> = BTreeMap::new();
    for c in graph
        .callables
        .values()
        // Minted closures (`handler_at_6`) are synthetic but real code.
        .filter(|c| js(&c.language) && !c.qualified_name.starts_with('<'))
    {
        by_file.entry(c.file).or_default().push((
            c.start_byte,
            c.end_byte,
            c.simple_name.as_str(),
            c.id,
        ));
        by_name
            .entry(c.simple_name.as_str())
            .or_default()
            .push(c.id);
    }
    let mut out = Vec::new();
    for f in facts.iter().filter(|f| js(&f.language)) {
        for v in f.view_refs.iter().filter(|v| v.kind == "ng-register") {
            let defs = by_file.get(&f.file).map(Vec::as_slice).unwrap_or(&[]);
            let handler: Vec<CallableId> = if v.site_byte != 0 {
                // The function starting at the handler's first byte.
                let b = v.site_byte;
                defs.iter()
                    .filter(|(s, e, _, _)| *s >= b && *s < b + 64 && *e > *s)
                    .min_by_key(|(s, _, _, _)| *s)
                    .map(|(_, _, _, id)| *id)
                    .into_iter()
                    .collect()
            } else if let Some(name) = field(&v.detail, "fn") {
                let here: Vec<CallableId> = defs
                    .iter()
                    .filter(|(_, _, n, _)| *n == name)
                    .map(|(_, _, _, id)| *id)
                    .collect();
                if here.is_empty() {
                    by_name.get(name).cloned().unwrap_or_default()
                } else {
                    here
                }
            } else {
                Vec::new()
            };
            out.push(Reg {
                kind: field(&v.detail, "kind").unwrap_or("").to_string(),
                name: v.name.clone(),
                handler,
                detail: v.detail.clone(),
            });
        }
    }
    // A component naming its controller by string takes that controller.
    let controllers: BTreeMap<String, Vec<CallableId>> = out
        .iter()
        .filter(|r| r.kind == "controller")
        .map(|r| (r.name.clone(), r.handler.clone()))
        .collect();
    for r in &mut out {
        if r.handler.is_empty()
            && let Some(c) = field(&r.detail, "controller")
        {
            r.handler = controllers.get(c).cloned().unwrap_or_default();
        }
    }
    out
}

/// Parameter names of a callable, from its signature (`(a, b = 1)`).
fn params(sig: &str) -> Vec<String> {
    let Some(open) = sig.find('(') else {
        return Vec::new();
    };
    let close = sig[open..].find(')').map_or(sig.len(), |c| open + c);
    sig[open + 1..close]
        .split(',')
        .map(|p| {
            p.split(['=', ':'])
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches("...")
                .to_string()
        })
        .filter(|p| !p.is_empty())
        .collect()
}

pub fn di_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let regs = registry(graph, facts);
    if regs.is_empty() {
        return Vec::new();
    }
    let mut services: BTreeMap<String, Vec<CallableId>> = BTreeMap::new();
    for r in regs
        .iter()
        .filter(|r| SERVICE_KINDS.contains(&r.kind.as_str()))
    {
        let key = if r.kind == "provider" {
            format!("{}Provider", r.name)
        } else {
            r.name.clone()
        };
        services.entry(key).or_default().extend(&r.handler);
        if r.kind == "provider" {
            services
                .entry(r.name.clone())
                .or_default()
                .extend(&r.handler);
        }
    }
    let injected: BTreeMap<&str, &str> = facts
        .iter()
        .flat_map(|f| f.view_refs.iter())
        .filter(|v| v.kind == "ng-inject")
        .filter_map(|v| Some((v.name.as_str(), field(&v.detail, "inject")?)))
        .collect();
    let resolver = ResolverId::new("angularjs");
    let mut seen: BTreeSet<(CallableId, CallableId)> = BTreeSet::new();
    let mut out = Vec::new();
    for r in &regs {
        for &h in &r.handler {
            let Some(c) = graph.callables.get(&h) else {
                continue;
            };
            let names: Vec<String> = match field(&r.detail, "inject")
                .or_else(|| injected.get(c.simple_name.as_str()).copied())
            {
                Some(list) => list.split(',').map(str::to_string).collect(),
                None => params(&c.signature_hint),
            };
            for n in names.iter().filter(|n| !n.starts_with('$')) {
                for &dst in services.get(n.as_str()).into_iter().flatten() {
                    if dst != h && seen.insert((h, dst)) {
                        out.push(CallEdge {
                            src: h,
                            dst,
                            site_line: c.start_line,
                            site_byte: c.start_byte,
                            confidence: Confidence::Low,
                            via: Via::Dispatch("angularjs-di".into()),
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

pub fn entries(
    graph: &Graph,
    facts: &[FileFacts],
    templates: &[Template],
) -> Vec<FrameworkEntry> {
    let regs = registry(graph, facts);
    if regs.is_empty() {
        return Vec::new();
    }
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    let named = |kinds: &[&str], name: &str| -> Vec<CallableId> {
        regs.iter()
            .filter(|r| kinds.contains(&r.kind.as_str()) && r.name == name)
            .flat_map(|r| r.handler.iter().copied())
            .collect()
    };
    let mut out = Vec::new();
    let mut push = |id: CallableId,
                    kind: TrustKind,
                    framework: &str,
                    route: String,
                    evidence: String| {
        let Some(c) = graph.callables.get(&id) else {
            return;
        };
        out.push(FrameworkEntry {
            framework: framework.to_string(),
            kind,
            // A route is declared through a registrar
            // (`$routeProvider.when`); a template binding names its
            // handler by string.
            // The registration's own entry on a minted closure
            // (`handler_at_3`) has the closure shape; the route takes the
            // same rank so dedup keeps both.
            shape: match (kind, c.synthetic) {
                (TrustKind::Network, true) => EntryShape::Closure,
                (TrustKind::Network, false) => EntryShape::Registrar,
                _ => EntryShape::StringTarget,
            },
            route,
            target: id,
            target_name: c.qualified_name.clone(),
            evidence,
            file: c.file,
            site_line: c.start_line,
            node: true,
        });
    };
    // Templates by the controllers that render them: (template url as
    // written, controller handlers).
    let mut rendered_by: Vec<(String, Vec<CallableId>)> = Vec::new();
    for r in regs
        .iter()
        .filter(|r| matches!(r.kind.as_str(), "component" | "directive"))
    {
        if let Some(url) = field(&r.detail, "templateUrl") {
            rendered_by.push((url.to_string(), r.handler.clone()));
        }
    }
    for f in facts.iter().filter(|f| js(&f.language)) {
        for v in f.view_refs.iter().filter(|v| v.kind == "ng-route") {
            let d = &v.detail;
            let mut targets: Vec<CallableId> = Vec::new();
            if let Some(c) = field(d, "component") {
                targets.extend(named(&["component"], c));
            }
            if let Some(t) = field(d, "tag") {
                targets.extend(named(&["component", "directive"], &camel(t)));
            }
            if let Some(c) = field(d, "controller") {
                targets.extend(named(&["controller"], c));
            }
            if let Some(b) = field(d, "fnbyte").and_then(|b| b.parse::<u32>().ok()) {
                targets.extend(
                    graph
                        .callables
                        .values()
                        .filter(|c| {
                            c.file == f.file && c.start_byte >= b && c.start_byte < b + 64
                        })
                        .min_by_key(|c| c.start_byte)
                        .map(|c| c.id),
                );
            }
            if let Some(url) = field(d, "templateUrl") {
                let ctrl: Vec<CallableId> = field(d, "controller")
                    .map(|c| named(&["controller"], c))
                    .unwrap_or_default();
                rendered_by.push((url.to_string(), ctrl));
            }
            targets.sort();
            targets.dedup();
            for t in targets {
                push(
                    t,
                    TrustKind::Network,
                    "angularjs-route",
                    v.name.clone(),
                    format!("{}:{} route {}", path_of(f.file), v.site_line, v.name),
                );
            }
        }
    }
    for t in templates {
        let mut ctrls: Vec<CallableId> = Vec::new();
        // A Pug template is served compiled: `x.pug` answers `x.html`
        // (and the extension-less `x` a server renders).
        let pug_stem = t
            .path
            .strip_suffix(".pug")
            .or_else(|| t.path.strip_suffix(".jade"));
        let names_template = |url: &str| {
            let hit = |p: &str| p == url || p.ends_with(&format!("/{url}"));
            hit(&t.path)
                || pug_stem.is_some_and(|s| {
                    hit(s)
                        || url
                            .strip_suffix(".html")
                            .is_some_and(|u| s == u || s.ends_with(&format!("/{u}")))
                })
        };
        for (url, hs) in &rendered_by {
            let url = url.trim_start_matches("./").trim_start_matches('/');
            if !url.is_empty() && names_template(url) {
                ctrls.extend(hs);
            }
        }
        for (name, _) in &t.controllers {
            ctrls.extend(named(&["controller"], name));
        }
        ctrls.sort();
        ctrls.dedup();
        for b in t.bindings.iter().filter(|b| b.directive != "ng-bind-html") {
            for m in called_methods(&b.expression) {
                for &ctrl in &ctrls {
                    let Some(cc) = graph.callables.get(&ctrl) else {
                        continue;
                    };
                    let hits: Vec<CallableId> = graph
                        .callables
                        .values()
                        .filter(|c| {
                            c.file == cc.file
                                && c.start_byte >= cc.start_byte
                                && c.end_byte <= cc.end_byte
                                && c.id != ctrl
                                && c.simple_name == m
                        })
                        .map(|c| c.id)
                        .collect();
                    let label = if t.label.is_empty() {
                        &t.path
                    } else {
                        &t.label
                    };
                    for h in hits {
                        push(
                            h,
                            TrustKind::Ui,
                            "angularjs-template",
                            format!("{}:{} {}", label, b.line, b.directive),
                            format!(
                                "{}:{} {}=\"{}\"",
                                label, b.line, b.directive, b.expression
                            ),
                        );
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::params;

    #[test]
    fn parameter_names() {
        assert_eq!(
            params("function C($http, Phone, x = 1)"),
            ["$http", "Phone", "x"]
        );
        assert_eq!(params("(a: Svc, ...rest)"), ["a", "rest"]);
    }
}
