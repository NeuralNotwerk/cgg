//! Entries for the Lambda handlers deployment templates name
//! (`cgg_lang::deploy`): AWS SAM, CloudFormation and `serverless.yml`.
//!
//! A handler string names its callable by the runtime's convention:
//!
//! - Node.js, Python, Ruby: `path/to/file.export` (Python also
//!   `pkg.module.func`), under the function's code directory, relative to
//!   the template. The export is a top-level callable of that file.
//! - Java and other JVM languages: `pkg.Class::method`, or `pkg.Class`
//!   for a `RequestHandler`'s `handleRequest`.
//! - .NET: `Assembly::Namespace.Class::Method`.
//!
//! Go and custom runtimes name a binary, not a function, and are skipped.
//! The entry's kind comes from the function's event sources: an API or
//! URL is `network`, a queue, stream, topic or bucket notification is
//! `queue`, a schedule is `schedule`. A function with no declared event
//! (an API Gateway authorizer, a function another resource invokes) is
//! `network`, the conservative reading for something reachable from
//! outside. Every entry is derived from configuration, so its edge is
//! `low` like every entry edge, and its evidence names the template.

use std::collections::BTreeMap;

use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::Graph;
use cgg_core::ids::CallableId;
use cgg_lang::deploy::DeployHandler;

/// One template, by its path relative to the analysed root (the same
/// form as the graph's file paths), and the functions it deploys.
#[derive(Clone, Debug)]
pub struct DeployTemplate {
    pub path: String,
    pub handlers: Vec<DeployHandler>,
}

/// A handler no callable of the tree answers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unmatched {
    pub source: &'static str,
    pub template: String,
    pub handler: String,
    /// The handler's file wraps a web application with this adapter
    /// (`rules::LAMBDA_HTTP_ADAPTERS`): its routes are the entries.
    pub adapter: Option<String>,
}

/// The adapter a handler file imports, if any: the module path as
/// written, or its first segment (`mangum.adapter`).
fn adapter_of(f: &cgg_core::FileFacts) -> Option<String> {
    f.imports.iter().find_map(|i| {
        let p = i.path.trim_matches(|c| c == '\'' || c == '"');
        let head = p.split(['.', '/']).next().unwrap_or(p);
        cgg_core::frameworks::rules::LAMBDA_HTTP_ADAPTERS
            .iter()
            .find(|a| **a == p || (!a.starts_with('@') && **a == head))
            .map(|a| a.to_string())
    })
}

/// The entries `templates` name, and the handlers that name nothing.
pub fn entries(
    graph: &Graph,
    facts: &[cgg_core::FileFacts],
    templates: &[DeployTemplate],
) -> (Vec<FrameworkEntry>, Vec<Unmatched>) {
    // `export { del as delete }`: the name a handler string uses, by
    // file, to the local function it exports.
    let mut renamed: BTreeMap<(String, String), String> = BTreeMap::new();
    for f in facts {
        let path = f.path.to_string_lossy().replace('\\', "/");
        for imp in f.imports.iter().filter(|i| i.kind == "local-export") {
            // `a, b as c`: one specifier per comma.
            for (local, exported) in
                imp.alias.split(',').filter_map(|s| s.split_once(" as "))
            {
                renamed.insert(
                    (path.clone(), exported.trim().to_string()),
                    local.trim().to_string(),
                );
            }
        }
    }
    // Callables by (file path, simple name), and by qualified name.
    let paths: BTreeMap<cgg_core::ids::FileId, String> = graph
        .files
        .iter()
        .map(|(id, f)| (*id, f.path.to_string_lossy().replace('\\', "/")))
        .collect();
    let mut by_file: BTreeMap<(&str, &str), Vec<CallableId>> = BTreeMap::new();
    let mut by_qn: BTreeMap<&str, Vec<CallableId>> = BTreeMap::new();
    for (id, c) in &graph.callables {
        if c.synthetic {
            continue;
        }
        if let Some(p) = paths.get(&c.file) {
            by_file
                .entry((p.as_str(), c.simple_name.as_str()))
                .or_default()
                .push(*id);
        }
        by_qn
            .entry(c.qualified_name.as_str())
            .or_default()
            .push(*id);
    }
    // `pkg.Class::method` of a Scala class or object, whose name here
    // carries no package.
    let scala: Vec<(String, CallableId)> = if templates.is_empty() {
        Vec::new()
    } else {
        let mut of: Vec<_> = crate::jvm_calls::scala_owners(graph, facts)
            .into_iter()
            .filter_map(|(id, class)| {
                let c = graph.callables.get(&id).filter(|c| !c.synthetic)?;
                let class = class.trim_end_matches('$');
                Some((format!("{class}.{}", c.simple_name), id))
            })
            .collect();
        of.sort();
        of
    };
    for (qn, id) in &scala {
        let ids = by_qn.entry(qn.as_str()).or_default();
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    let adapters: BTreeMap<String, String> = facts
        .iter()
        .filter_map(|f| {
            Some((f.path.to_string_lossy().replace('\\', "/"), adapter_of(f)?))
        })
        .collect();
    let mut out = Vec::new();
    let mut unmatched = Vec::new();
    for t in templates {
        let dir = t.path.rsplit_once('/').map_or("", |(d, _)| d);
        for h in &t.handlers {
            let targets = if h.source == "aws-ssm" {
                resolve_ssm(h, &t.path, &by_file)
            } else {
                resolve(h, dir, &by_file, &by_qn, &renamed, graph)
            };
            if targets.is_empty() {
                if !skipped_runtime(&h.runtime) {
                    let adapter = (h.source != "aws-ssm")
                        .then(|| {
                            module_files(h, dir)
                                .iter()
                                .find_map(|p| adapters.get(p).cloned())
                        })
                        .flatten();
                    unmatched.push(Unmatched {
                        source: h.source,
                        template: t.path.clone(),
                        handler: h.handler.clone(),
                        adapter,
                    });
                }
                continue;
            }
            let kind = kind_of(&h.events);
            for id in targets {
                let Some(c) = graph.callables.get(&id) else {
                    continue;
                };
                out.push(FrameworkEntry {
                    framework: h.source.to_string(),
                    kind,
                    shape: EntryShape::StringTarget,
                    route: h.function.clone(),
                    target: id,
                    target_name: c.qualified_name.clone(),
                    evidence: format!("{}:{} Handler: {}", t.path, h.line, h.handler),
                    file: c.file,
                    site_line: c.start_line,
                    node: true,
                });
                // The name an `Invoke` reaches it by, when the template
                // deploys it under another: a root mark, no second node.
                if !h.deployed_name.is_empty() && h.deployed_name != h.function {
                    out.push(FrameworkEntry {
                        framework: h.source.to_string(),
                        kind,
                        shape: EntryShape::StringTarget,
                        route: h.deployed_name.clone(),
                        target: id,
                        target_name: c.qualified_name.clone(),
                        evidence: format!(
                            "{}:{} FunctionName: {}",
                            t.path, h.line, h.deployed_name
                        ),
                        file: c.file,
                        site_line: c.start_line,
                        node: false,
                    });
                }
            }
        }
    }
    (out, unmatched)
}

/// An SSM step's function (`file#function`): in the document itself
/// (`#f`), or in the `%%SCRIPT=` include, the file whose path ends in it
/// nearest the document (most leading directories shared).
fn resolve_ssm(
    h: &DeployHandler,
    document: &str,
    by_file: &BTreeMap<(&str, &str), Vec<CallableId>>,
) -> Vec<CallableId> {
    let Some((file, function)) = h.handler.split_once('#') else {
        return Vec::new();
    };
    if file.is_empty() {
        return by_file
            .get(&(document, function))
            .cloned()
            .unwrap_or_default();
    }
    let file = file.trim_start_matches("./");
    let shared = |p: &str| {
        p.split('/')
            .zip(document.split('/'))
            .take_while(|(a, b)| a == b)
            .count()
    };
    let mut best: Vec<(&str, &Vec<CallableId>)> = Vec::new();
    for ((path, name), ids) in by_file {
        if *name != function || !(*path == file || path.ends_with(&format!("/{file}"))) {
            continue;
        }
        match best.first() {
            Some((p, _)) if shared(p) > shared(path) => {}
            Some((p, _)) if shared(p) == shared(path) => best.push((path, ids)),
            _ => best = vec![(path, ids)],
        }
    }
    best.into_iter()
        .flat_map(|(_, ids)| ids.iter().copied())
        .collect()
}

/// Runtimes whose handler names a binary, not a function.
fn skipped_runtime(runtime: &str) -> bool {
    runtime.starts_with("go") || runtime.starts_with("provided")
}

/// The trust kind of a function with these event sources: the most
/// exposed one wins (`network` over `queue` over `schedule`).
fn kind_of(events: &[String]) -> TrustKind {
    if events.is_empty() {
        return TrustKind::Network;
    }
    let network = events.iter().any(|e| {
        matches!(
            e.as_str(),
            "api"
                | "httpapi"
                | "http"
                | "alb"
                | "websocket"
                | "functionurl"
                | "cloudfrontevent"
                | "alexaskill"
                | "iot"
                | "iotrule"
                | "cognito"
                | "cognitouserpool"
                | "appsync"
        )
    });
    if network {
        return TrustKind::Network;
    }
    let schedule_only = events.iter().all(|e| {
        matches!(
            e.as_str(),
            "schedule" | "schedulev2" | "cloudwatchevent" | "eventbridgerule"
        )
    });
    if schedule_only && events.iter().any(|e| e.starts_with("schedule")) {
        return TrustKind::Schedule;
    }
    TrustKind::Queue
}

fn resolve(
    h: &DeployHandler,
    dir: &str,
    by_file: &BTreeMap<(&str, &str), Vec<CallableId>>,
    by_qn: &BTreeMap<&str, Vec<CallableId>>,
    renamed: &BTreeMap<(String, String), String>,
    graph: &Graph,
) -> Vec<CallableId> {
    if skipped_runtime(&h.runtime) {
        return Vec::new();
    }
    let rt = h.runtime.as_str();
    // JVM `pkg.Class::method` / .NET `Assembly::Ns.Class::Method`.
    if h.handler.contains("::") || rt.starts_with("java") || rt.starts_with("dotnet") {
        let parts: Vec<&str> = h.handler.split("::").collect();
        let qn = match parts.as_slice() {
            [class, method] => format!("{class}.{method}"),
            [_, class, method] => format!("{class}.{method}"),
            [class] => format!("{class}.handleRequest"),
            _ => return Vec::new(),
        };
        return by_qn.get(qn.as_str()).cloned().unwrap_or_default();
    }
    // `path/file.export`: the export after the last dot.
    let Some((_, export)) = h.handler.rsplit_once('.') else {
        return Vec::new();
    };
    for path in module_files(h, dir) {
        let stem = path.rsplit_once('.').map_or(path.as_str(), |(s, _)| s);
        let local = renamed
            .get(&(path.clone(), export.to_string()))
            .map_or(export, String::as_str);
        if let Some(ids) = by_file.get(&(path.as_str(), local)) {
            // A top-level export: no owner, or the file's own module
            // name as owner. A same-named method of a class is not.
            let top: Vec<CallableId> = ids
                .iter()
                .copied()
                .filter(|id| {
                    graph.callables.get(id).is_some_and(|c| {
                        let owner =
                            crate::names::owner_from_qn(&c.qualified_name).unwrap_or("");
                        let file_stem = stem.rsplit('/').next().unwrap_or(stem);
                        owner.is_empty()
                            || owner == file_stem
                            || owner.ends_with(&format!(".{file_stem}"))
                    })
                })
                .collect();
            let chosen = if top.is_empty() { ids.clone() } else { top };
            if !chosen.is_empty() {
                return chosen;
            }
        }
    }
    Vec::new()
}

/// The files a `path/file.export` handler may name, in the order tried:
/// each module spelling under the code directory, with each extension
/// the runtime reads.
fn module_files(h: &DeployHandler, dir: &str) -> Vec<String> {
    let rt = h.runtime.as_str();
    let Some((module, _)) = h.handler.rsplit_once('.') else {
        return Vec::new();
    };
    let base = [dir, h.code_dir.as_str()]
        .iter()
        .filter(|s| !s.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    let join = |m: &str| {
        if base.is_empty() {
            m.to_string()
        } else {
            format!("{base}/{m}")
        }
    };
    let mut stems = vec![join(module)];
    // Python names a module with dots: `pkg.handlers.create`.
    if (rt.is_empty() || rt.starts_with("python")) && module.contains('.') {
        stems.push(join(&module.replace('.', "/")));
    }
    let exts: &[&str] = if rt.starts_with("python") {
        &["py"]
    } else if rt.starts_with("nodejs") {
        &["js", "mjs", "cjs", "ts", "mts", "cts"]
    } else if rt.starts_with("ruby") {
        &["rb"]
    } else {
        &["js", "mjs", "cjs", "ts", "mts", "cts", "py", "rb"]
    };
    stems
        .iter()
        .flat_map(|stem| exts.iter().map(move |ext| format!("{stem}.{ext}")))
        .collect()
}

/// The coverage rows for template entries: one per (template kind,
/// language, trust kind), and the handlers no callable answers to as a
/// gap, so a template the tree cannot satisfy is named, not silent.
pub fn add_coverage(
    cov: &mut cgg_core::frameworks::FrameworkCoverage,
    entries: &[FrameworkEntry],
    unmatched: &[Unmatched],
    graph: &Graph,
) {
    let mut rows: BTreeMap<(String, String, TrustKind), u32> = BTreeMap::new();
    for e in entries {
        if !matches!(
            e.framework.as_str(),
            "serverless"
                | "aws-sam"
                | "aws-cloudformation"
                | "aws-ssm"
                | "angularjs-route"
                | "angularjs-template"
                | "visualforce"
                | "aura"
                | "web-xml"
                | "spring-xml"
                | "serverless-plugin"
        ) {
            continue;
        }
        let lang = graph
            .callables
            .get(&e.target)
            .map(|c| c.language.clone())
            .unwrap_or_default();
        *rows.entry((e.framework.clone(), lang, e.kind)).or_default() += 1;
    }
    for ((id, language, kind), n) in rows {
        cov.recognised
            .push(cgg_core::frameworks::RecognisedFramework {
                id,
                language,
                kind,
                entries: n,
            });
    }
    // A handler wrapping a web application is served by its routes: a
    // gap only when the run enumerated no route at all.
    let routes = entries.iter().any(|e| {
        e.kind == TrustKind::Network
            && !matches!(
                e.framework.as_str(),
                "serverless" | "aws-sam" | "aws-cloudformation"
            )
    });
    let mut wrapped: BTreeMap<String, (u32, Vec<String>)> = BTreeMap::new();
    let mut gaps: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for u in unmatched {
        if let Some(a) = &u.adapter {
            let w = wrapped.entry(a.clone()).or_default();
            w.0 += 1;
            if !routes {
                w.1.push(format!("{} in {}", u.handler, u.template));
            }
            continue;
        }
        gaps.entry(u.source)
            .or_default()
            .push(format!("{} in {}", u.handler, u.template));
    }
    for (adapter, (n, list)) in wrapped {
        if list.is_empty() {
            // Served by the routes the web framework's rule enumerated.
            cov.recognised
                .push(cgg_core::frameworks::RecognisedFramework {
                    id: adapter,
                    language: "config".to_string(),
                    kind: TrustKind::Network,
                    entries: n,
                });
            continue;
        }
        let shown: Vec<&str> = list.iter().take(8).map(String::as_str).collect();
        cov.seen_no_rules.push(cgg_core::frameworks::SeenFramework {
            id: adapter.clone(),
            language: "config".to_string(),
            files: list.len() as u32,
            reason: format!(
                "{} Lambda handler(s) wrap a web application with {adapter}, whose routes are the entry points, but no route of any web framework was found: {}{}. Treat each route as an entry point by hand.",
                list.len(),
                shown.join(", "),
                if list.len() > shown.len() { ", …" } else { "" }
            ),
        });
    }
    for (source, list) in gaps {
        let shown: Vec<&str> = list.iter().take(8).map(String::as_str).collect();
        cov.seen_no_rules.push(cgg_core::frameworks::SeenFramework {
            id: source.to_string(),
            language: "config".to_string(),
            files: list.len() as u32,
            reason: if source == "aws-ssm" {
                format!(
                    "{} script step handler(s) of Systems Manager documents resolve to no callable in the analyzed tree (an include outside the tree, or a step in another language than the document is read as): {}{}. Treat each as an entry point by hand.",
                    list.len(),
                    shown.join(", "),
                    if list.len() > shown.len() { ", …" } else { "" }
                )
            } else { format!(
                "{} Lambda handler(s) named in deployment templates resolve to no callable in the analyzed tree (code outside the tree, a build output such as dist/, or a handler written in a language cgg does not read): {}{}. Treat each as an entry point by hand.",
                list.len(),
                shown.join(", "),
                if list.len() > shown.len() { ", …" } else { "" }
            ) },
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_event_sources() {
        let k =
            |e: &[&str]| kind_of(&e.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(k(&[]), TrustKind::Network);
        assert_eq!(k(&["httpapi"]), TrustKind::Network);
        assert_eq!(k(&["sqs"]), TrustKind::Queue);
        assert_eq!(k(&["schedule"]), TrustKind::Schedule);
        assert_eq!(k(&["sqs", "api"]), TrustKind::Network);
        assert_eq!(k(&["s3"]), TrustKind::Queue);
    }
}
