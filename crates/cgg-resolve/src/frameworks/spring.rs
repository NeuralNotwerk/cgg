//! Spring MVC dispatch with no call expression (`FileFacts::view_refs`,
//! `cgg_lang::spring::SpringConfig`):
//!
//! - a view name a `@Controller` returns or sets (`return "vets/vetList"`,
//!   `new ModelAndView("x")`, `setViewName("x")`) to the JSP the view
//!   resolver makes of it (`/WEB-INF/jsp/` + name + `.jsp`; with no
//!   configured resolver, a page whose path ends in `/name.jsp`);
//! - a `throw new X(…)` in a web controller to the `@ExceptionHandler`
//!   methods that take `X` (or declare no type, or `Exception`), in the
//!   controller itself or a `@ControllerAdvice`, and to the error view
//!   or `web.xml` error page that renders it.
//!
//! Every edge is `Via::Dispatch` at `low`: configuration and convention,
//! not a call the source writes.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::spring::SpringConfig;

/// Exception types a handler of them receives every throw of.
const CATCH_ALL: &[&str] = &["Exception", "Throwable", "RuntimeException"];

pub fn dispatch_edges(
    graph: &Graph,
    facts: &[FileFacts],
    cfg: &SpringConfig,
) -> Vec<CallEdge> {
    if facts.iter().all(|f| f.view_refs.is_empty()) {
        return Vec::new();
    }
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    // JSP pages, by path.
    let pages: Vec<(String, CallableId)> = graph
        .callables
        .values()
        .filter(|c| {
            c.language == "java"
                && c.simple_name == cgg_core::JSP_SERVICE_METHOD
                && c.qualified_name.starts_with("Jsp_")
        })
        .map(|c| (path_of(c.file), c.id))
        .collect();
    let page_at = |rel: &str| -> Vec<CallableId> {
        let rel = rel.trim_start_matches('/');
        pages
            .iter()
            .filter(|(p, _)| p == rel || p.ends_with(&format!("/{rel}")))
            .map(|(_, id)| *id)
            .collect()
    };
    let view_pages = |name: &str| -> Vec<CallableId> {
        for (prefix, suffix) in &cfg.view_resolvers {
            let hit = page_at(&format!("{prefix}{name}{suffix}"));
            if !hit.is_empty() {
                return hit;
            }
        }
        if cfg.view_resolvers.is_empty() {
            for suffix in [".jsp", ".jspx"] {
                let hit = page_at(&format!("{name}{suffix}"));
                if !hit.is_empty() {
                    return hit;
                }
            }
        }
        Vec::new()
    };
    // `@ExceptionHandler` methods: (owner, handled types).
    let mut handlers: Vec<(CallableId, String, Vec<String>)> = Vec::new();
    for c in graph.callables.values().filter(|c| c.language == "java") {
        let Some(a) = c.attributes.iter().find(|a| {
            // Bare or qualified: `@ExceptionHandler(…)`,
            // `@org.springframework…ExceptionHandler(…)`.
            let head = a.trim_start_matches('@').split('(').next().unwrap_or("");
            head.rsplit('.').next() == Some("ExceptionHandler")
        }) else {
            continue;
        };
        let types: Vec<String> = a
            .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'))
            .filter_map(|w| w.strip_suffix(".class"))
            .map(|w| w.rsplit('.').next().unwrap_or(w).to_string())
            .collect();
        let owner = crate::names::owner_from_qn(&c.qualified_name)
            .unwrap_or("")
            .to_string();
        handlers.push((c.id, owner, types));
    }
    let advices: BTreeSet<&str> = facts
        .iter()
        .flat_map(|f| f.view_refs.iter())
        .filter(|v| v.kind == "advice")
        .map(|v| v.name.as_str())
        .collect();
    let resolver = ResolverId::new("spring-dispatch");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    let mut push = |src: CallableId,
                    dst: CallableId,
                    line: u32,
                    byte: u32,
                    family: &str,
                    out: &mut Vec<CallEdge>| {
        if src != dst && seen.insert((src, dst, byte)) {
            out.push(CallEdge {
                src,
                dst,
                site_line: line,
                site_byte: byte,
                confidence: Confidence::Low,
                via: Via::Dispatch(family.to_string()),
                resolver: resolver.clone(),
                weight: 1,
            });
        }
    };
    // Callables of each file, for the one enclosing a site.
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    for c in graph
        .callables
        .values()
        .filter(|c| c.language == "java" && !c.synthetic)
    {
        by_file
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
    }
    let enclosing = |file: FileId, byte: u32| {
        by_file.get(&file).and_then(|v| {
            v.iter()
                .filter(|(s, e, _)| *s <= byte && byte < *e)
                .min_by_key(|(s, e, _)| e - s)
                .map(|(_, _, id)| *id)
        })
    };
    for f in facts.iter().filter(|f| f.language == "java") {
        for v in &f.view_refs {
            let Some(src) = enclosing(f.file, v.site_byte) else {
                continue;
            };
            match v.kind.as_str() {
                "view" => {
                    for page in view_pages(&v.name) {
                        push(
                            src,
                            page,
                            v.site_line,
                            v.site_byte,
                            "spring-view",
                            &mut out,
                        );
                    }
                }
                "throw" => {
                    let owner = graph
                        .callables
                        .get(&src)
                        .and_then(|c| crate::names::owner_from_qn(&c.qualified_name))
                        .unwrap_or("")
                        .to_string();
                    // Spring's order: a handler of the type in the
                    // controller, then its catch-all, then the same two in
                    // a @ControllerAdvice. The first tier with any wins.
                    let exact = |t: &[String]| t.iter().any(|t| *t == v.name);
                    let catch_all = |t: &[String]| {
                        t.is_empty() || t.iter().any(|t| CATCH_ALL.contains(&t.as_str()))
                    };
                    for tier in 0..4 {
                        let hit: Vec<CallableId> = handlers
                            .iter()
                            .filter(|(_, o, t)| {
                                let scope = if tier < 2 {
                                    *o == owner
                                } else {
                                    advices.contains(o.as_str())
                                };
                                scope
                                    && if tier % 2 == 0 {
                                        exact(t)
                                    } else {
                                        catch_all(t)
                                    }
                            })
                            .map(|(h, _, _)| *h)
                            .collect();
                        if !hit.is_empty() {
                            for h in hit {
                                push(
                                    src,
                                    h,
                                    v.site_line,
                                    v.site_byte,
                                    "spring-error",
                                    &mut out,
                                );
                            }
                            break;
                        }
                    }
                    let mut views: Vec<&str> = cfg
                        .exception_views
                        .iter()
                        .filter(|(ex, _)| *ex == v.name)
                        .map(|(_, view)| view.as_str())
                        .collect();
                    if views.is_empty() {
                        views =
                            cfg.default_error_views.iter().map(String::as_str).collect();
                    }
                    for view in views {
                        for page in view_pages(view) {
                            push(
                                src,
                                page,
                                v.site_line,
                                v.site_byte,
                                "spring-error",
                                &mut out,
                            );
                        }
                    }
                    for (ex, location) in &cfg.error_pages {
                        if ex.is_empty()
                            || *ex == v.name
                            || CATCH_ALL.contains(&ex.as_str())
                        {
                            for page in page_at(location) {
                                push(
                                    src,
                                    page,
                                    v.site_line,
                                    v.site_byte,
                                    "spring-error",
                                    &mut out,
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}
