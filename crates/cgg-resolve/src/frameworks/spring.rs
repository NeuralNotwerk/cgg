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
    // Below the root, so a view directory (`Views/`, `WEB-INF/`) the tree
    // sits in cannot complete a view's path.
    let path_of = |file: FileId| {
        graph
            .files
            .get(&file)
            .map(|f| f.path_below_root().replace('\\', "/"))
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
                uncertain: None,
                removed: false,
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
                    let exact = |t: &[String]| t.contains(&v.name);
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

/// What each XML role's class is called through, by the container or
/// Spring: the methods an entry is minted on.
fn role_methods(role: &str) -> &'static [&'static str] {
    match role {
        "servlet" => &[
            "service",
            "doGet",
            "doPost",
            "doPut",
            "doDelete",
            "doHead",
            "doOptions",
            "doTrace",
            "doPatch",
            "init",
            "destroy",
        ],
        "filter" => &["doFilter", "doFilterInternal", "init", "destroy"],
        "listener" => &[
            "contextInitialized",
            "contextDestroyed",
            "sessionCreated",
            "sessionDestroyed",
            "requestInitialized",
            "requestDestroyed",
            "attributeAdded",
            "attributeRemoved",
            "attributeReplaced",
            "sessionDidActivate",
            "sessionWillPassivate",
            "valueBound",
            "valueUnbound",
            "sessionIdChanged",
        ],
        "interceptor" => &["preHandle", "postHandle", "afterCompletion"],
        _ => &[],
    }
}

/// Entries for the classes Spring and `web.xml` configuration names
/// (`cgg_lang::spring::XmlComponent`): a servlet's `service`/`doGet`/…, a
/// filter's `doFilter`, an interceptor's `preHandle`/…, routed by their URL
/// patterns (framework `web-xml` / `spring-xml`, kind `network`); a
/// listener's callbacks and a bean's constructor, init, destroy, factory
/// and property-setter methods (`lifecycle`; a bean's are root marks, no
/// node). A method the class does not declare is looked up its in-tree
/// base chain (depth 8). Classes outside the tree give nothing.
/// Members by declaring class, with each class's in-tree bases, to find
/// the method a class declares or inherits: Java by default, or any
/// language whose qualified names are `Ns.Class.member` (C#).
pub(crate) struct JavaMembers {
    /// (class FQN, method) -> callables; constructors under `<init>`.
    members: BTreeMap<(String, String), Vec<CallableId>>,
    /// Class FQN -> declared bases.
    bases: BTreeMap<String, Vec<String>>,
    /// Simple name -> FQNs.
    by_simple: BTreeMap<String, Vec<String>>,
}

impl JavaMembers {
    pub(crate) fn new(graph: &Graph, facts: &[FileFacts]) -> Self {
        Self::for_language(graph, facts, "java")
    }

    pub(crate) fn for_language(graph: &Graph, facts: &[FileFacts], lang: &str) -> Self {
        let mut members: BTreeMap<(String, String), Vec<CallableId>> = BTreeMap::new();
        for c in graph.callables.values().filter(|c| c.language == lang) {
            let Some((owner, _)) = c.qualified_name.rsplit_once('.') else {
                continue;
            };
            let name = if c.kind == cgg_core::CallableKind::Constructor {
                "<init>".to_string()
            } else {
                c.simple_name.clone()
            };
            members
                .entry((owner.to_string(), name))
                .or_default()
                .push(c.id);
        }
        let mut bases: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut by_simple: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for f in facts.iter().filter(|f| f.language == lang) {
            for d in &f.classes {
                bases.insert(d.class_qn.clone(), d.base_types.clone());
                let simple = d.class_qn.rsplit('.').next().unwrap_or(&d.class_qn);
                by_simple
                    .entry(simple.to_string())
                    .or_default()
                    .push(d.class_qn.clone());
            }
        }
        JavaMembers {
            members,
            bases,
            by_simple,
        }
    }

    /// The in-tree classes of a simple name.
    pub(crate) fn classes_named(&self, simple: &str) -> &[String] {
        self.by_simple.get(simple).map_or(&[], Vec::as_slice)
    }

    /// The declared bases of a class, resolved to in-tree classes.
    pub(crate) fn bases_of(&self, class: &str) -> Vec<String> {
        self.bases
            .get(class)
            .into_iter()
            .flatten()
            .filter_map(|w| self.resolve_base(class, w))
            .collect()
    }

    /// The callables a class declares itself, by name.
    pub(crate) fn declared(&self, class: &str) -> Vec<(&str, &[CallableId])> {
        self.members
            .range((class.to_string(), String::new())..)
            .take_while(|((c, _), _)| c == class)
            .map(|((_, m), ids)| (m.as_str(), ids.as_slice()))
            .collect()
    }

    /// The in-tree base a written base type names: exact, else same
    /// package, else the only class of that simple name.
    fn resolve_base(&self, from: &str, written: &str) -> Option<String> {
        let package = |qn: &str| {
            qn.rsplit_once('.')
                .map_or(String::new(), |(p, _)| p.to_string())
        };
        let written = written.split('<').next().unwrap_or(written).trim();
        if self.bases.contains_key(written) {
            return Some(written.to_string());
        }
        let simple = written.rsplit('.').next().unwrap_or(written);
        let cands = self.by_simple.get(simple)?;
        let pkg = package(from);
        cands
            .iter()
            .find(|c| package(c) == pkg)
            .or_else(|| (cands.len() == 1).then(|| &cands[0]))
            .cloned()
    }

    /// The callables `method` names in `class` or, failing that, the
    /// nearest in-tree base declaring it (depth 8); a constructor
    /// (`<init>`) only in the class itself.
    pub(crate) fn find(&self, class: &str, method: &str) -> Vec<CallableId> {
        let mut cur = class.to_string();
        let mut seen = BTreeSet::new();
        for _ in 0..8 {
            if let Some(ids) = self.members.get(&(cur.clone(), method.to_string())) {
                return ids.clone();
            }
            if method == "<init>" || !seen.insert(cur.clone()) {
                break;
            }
            let Some(next) = self
                .bases
                .get(&cur)
                .and_then(|b| b.iter().find_map(|w| self.resolve_base(&cur, w)))
            else {
                break;
            };
            cur = next;
        }
        Vec::new()
    }
}

pub fn xml_entries(
    graph: &Graph,
    facts: &[FileFacts],
    cfg: &SpringConfig,
) -> Vec<cgg_core::frameworks::FrameworkEntry> {
    use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
    if cfg.components.is_empty() {
        return Vec::new();
    }
    let members = JavaMembers::new(graph, facts);
    let find = |class: &str, method: &str| members.find(class, method);
    let mut out = Vec::new();
    let mut seen: BTreeSet<(CallableId, String)> = BTreeSet::new();
    for comp in &cfg.components {
        let (framework, kind, node) = match comp.role.as_str() {
            "servlet" | "filter" => ("web-xml", TrustKind::Network, true),
            "listener" => ("web-xml", TrustKind::Lifecycle, true),
            "interceptor" => ("spring-xml", TrustKind::Network, true),
            _ => ("spring-xml", TrustKind::Lifecycle, false),
        };
        let mut methods: Vec<String> = role_methods(&comp.role)
            .iter()
            .map(|m| m.to_string())
            .collect();
        methods.extend(comp.methods.iter().cloned());
        if comp.role == "bean" {
            methods.push("<init>".into());
        }
        let routes: Vec<String> = if comp.routes.is_empty() {
            vec![
                comp.class
                    .rsplit('.')
                    .next()
                    .unwrap_or(&comp.class)
                    .to_string(),
            ]
        } else {
            comp.routes.clone()
        };
        for m in &methods {
            for id in find(&comp.class, m) {
                let Some(c) = graph.callables.get(&id) else {
                    continue;
                };
                for route in &routes {
                    if !seen.insert((id, route.clone())) {
                        continue;
                    }
                    out.push(FrameworkEntry {
                        framework: framework.to_string(),
                        kind,
                        shape: EntryShape::StringTarget,
                        route: route.clone(),
                        target: id,
                        target_name: c.qualified_name.clone(),
                        evidence: format!(
                            "{} line {} {}",
                            comp.path, comp.line, comp.role
                        ),
                        file: c.file,
                        site_line: c.start_line,
                        node,
                    });
                }
            }
        }
    }
    out
}
