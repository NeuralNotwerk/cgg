//! Client ↔ server links: a client call of a protocol reaches the server
//! handler of the same protocol and key, whatever library or language
//! either side is written in (an MCP `callTool({ name: "search" })` in a
//! TypeScript client reaches a FastMCP `@mcp.tool()` named `search`).
//!
//! The server side is the framework entries detection already made: an
//! entry of a rule in `rules::CHANNEL_SERVERS` serves its protocol, in the
//! key space its marker's verb names (`rules::channel_space`), under its
//! route. The client side is the `channel-call` view refs
//! `cgg_lang::channels` recorded. Keys compare as written; a resource
//! key also matches a URI template (`greeting://{name}`). A key no named
//! entry serves reaches the protocol's dispatchers of that space (MCP's
//! low-level `call_tool` handler). A key reaching more than [`CAP`]
//! handlers links nothing.
//!
//! Edges run from the callable holding the client call to the handler,
//! `Via::Dispatch(<protocol>)` at `low`, resolver `channel`: no call
//! exists in source, and the two sides meet only by a string.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::FrameworkEntry;
use cgg_core::frameworks::rules::{CHANNEL_SERVERS, KeyMatch, NameKey, channel_space};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::channels::CALL_KIND;

/// `(protocol, space)` → the `(key, handler, how keys match)` served
/// there; dispatchers under `*space`.
type Served<'a> = BTreeMap<(&'a str, &'a str), Vec<(&'a str, CallableId, KeyMatch)>>;

/// Most handlers one client key may reach.
pub const CAP: usize = 5;

/// The head of an entry's marker, the callee path as written: an
/// attribute's name (`@mcp.tool()` → `mcp.tool`), a registrar's callee
/// (``registered by `ipcMain.handle("x")` `` → `ipcMain.handle`) or a base
/// type (``declares `ServerHandler` ``).
fn marker_head(evidence: &str) -> Option<&str> {
    let e = evidence.trim();
    let inner = if let Some(rest) = e
        .strip_prefix("registered by `")
        .or_else(|| e.strip_prefix("declares `"))
    {
        rest.split('`').next()?
    } else if e.starts_with("member of") {
        return None;
    } else {
        e
    };
    let head = inner.split('(').next()?;
    let head = head
        .trim()
        .trim_start_matches('@')
        .trim_start_matches("#[")
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    (!head.is_empty()).then_some(head)
}

/// The key an entry's route names: the string of a `verb("key")` route
/// (registrar and attribute entries of non-tool rules), else the route.
fn route_key(route: &str) -> &str {
    let r = route.trim();
    if let Some(open) = r.find("(\"").or_else(|| r.find("('"))
        && (r.ends_with("\")") || r.ends_with("')"))
        && r[..open]
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return &r[open + 2..r.len() - 2];
    }
    r
}

/// Whether a server key serves a client key of `space`.
fn key_matches(space: &str, how: KeyMatch, server: &str, client: &str) -> bool {
    if server == client {
        return true;
    }
    match how {
        KeyMatch::DottedSuffix => client
            .strip_suffix(server)
            .is_some_and(|head| head.ends_with('.')),
        KeyMatch::ScopeSuffix => server
            .strip_suffix(client)
            .is_some_and(|head| head.ends_with("::")),
        KeyMatch::Exact => {
            space == "resource"
                && server.contains('{')
                && template_matches(server, client)
        }
    }
}

/// The class declaring a handler, last segment: `Mailers::WelcomeJob`
/// of `Mailers::WelcomeJob#perform` or `Mailers::WelcomeJob.perform`.
fn owner_of(qn: &str) -> &str {
    let Some(cut) = qn.rfind(['.', '#']).or_else(|| qn.rfind("::")) else {
        return "";
    };
    qn[..cut].trim_end_matches(':')
}

/// How many leading directories two `/`-separated paths share.
fn shared_dirs(a: &str, b: &str) -> usize {
    let dirs = |p: &str| {
        p.rsplit_once('/')
            .map_or("", |(d, _)| d)
            .trim_start_matches('/')
            .to_string()
    };
    let (a, b) = (dirs(a), dirs(b));
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y && !x.is_empty())
        .count()
}

/// `greeting://{name}` matches `greeting://bob`: literal parts in order,
/// each `{…}` taking one or more characters other than `/`.
fn template_matches(template: &str, s: &str) -> bool {
    let mut rest = s;
    let mut parts = template.split('{');
    let Some(first) = parts.next() else {
        return false;
    };
    let Some(r) = rest.strip_prefix(first) else {
        return false;
    };
    rest = r;
    for part in parts {
        let Some((_, lit)) = part.split_once('}') else {
            return false;
        };
        let end = if lit.is_empty() {
            rest.find('/').unwrap_or(rest.len())
        } else {
            match rest.find(lit) {
                Some(i) => i,
                None => return false,
            }
        };
        if end == 0 || rest[..end].contains('/') {
            return false;
        }
        rest = &rest[end + lit.len()..];
    }
    rest.is_empty()
}

pub fn edges(
    graph: &Graph,
    facts: &[FileFacts],
    entries: &[FrameworkEntry],
) -> Vec<CallEdge> {
    // (protocol, space) → [(key, handler)]; dispatchers under `*space`.
    let by_file: BTreeMap<FileId, &FileFacts> =
        facts.iter().map(|f| (f.file, f)).collect();
    let mut served: Served<'_> = BTreeMap::new();
    for e in entries {
        let Some(server) = CHANNEL_SERVERS
            .iter()
            .find(|s| s.rules.contains(&e.framework.as_str()))
        else {
            continue;
        };
        let head = marker_head(&e.evidence).unwrap_or("");
        let verb = head.rsplit(['.', ':']).next().unwrap_or(head);
        if !server.verb_prefixes.is_empty()
            && !server
                .verb_prefixes
                .iter()
                .any(|p| verb.len() >= p.len() && verb[..p.len()].eq_ignore_ascii_case(p))
        {
            continue;
        }
        let own = e.target_name.rsplit(['.', ':', '#']).next().unwrap_or("");
        if let Some((name_space, name_key)) = server.name_key {
            let (name, how) = match name_key {
                NameKey::Function => (own, KeyMatch::Exact),
                NameKey::Owner => (owner_of(&e.target_name), KeyMatch::ScopeSuffix),
            };
            if !name.is_empty() {
                served
                    .entry((server.protocol, name_space))
                    .or_default()
                    .push((name, e.target, how));
            }
        }
        let Some(space) = channel_space(server.protocol, head)
            .or_else(|| channel_space(server.protocol, own))
        else {
            continue;
        };
        let space = if server.space_by_import.is_empty() {
            space
        } else {
            let imports = by_file
                .get(&e.file)
                .map(|f| f.imports.as_slice())
                .unwrap_or(&[]);
            server
                .space_by_import
                .iter()
                .find(|(prefix, _)| {
                    imports
                        .iter()
                        .any(|i| cgg_lang::channels::import_has_prefix(&i.path, prefix))
                })
                .map_or(space, |(_, side)| side)
        };
        let key = if e.route.is_empty() && server.key_from_name {
            own
        } else {
            route_key(&e.route)
        };
        if !space.starts_with('*') && key.is_empty() {
            continue;
        }
        served.entry((server.protocol, space)).or_default().push((
            key,
            e.target,
            server.key_match,
        ));
    }
    if served.is_empty() {
        return Vec::new();
    }

    let mut spans: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    for c in graph.callables.values() {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
    }
    let innermost = |file: FileId, at: u32| -> Option<CallableId> {
        spans
            .get(&file)?
            .iter()
            .filter(|(s, e, _)| *s <= at && at < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, id)| *id)
    };

    let resolver = ResolverId::new("channel");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == CALL_KIND) {
            let (Some(protocol), Some(space)) =
                (field(&v.detail, "protocol"), field(&v.detail, "space"))
            else {
                continue;
            };
            let mut handlers: Vec<CallableId> = served
                .get(&(protocol, space))
                .into_iter()
                .flatten()
                .filter(|(k, _, m)| key_matches(space, *m, k, &v.name))
                .map(|(_, id, _)| *id)
                .collect();
            if handlers.is_empty() {
                let star = format!("*{space}");
                handlers = served
                    .get(&(protocol, star.as_str()))
                    .into_iter()
                    .flatten()
                    .map(|(_, id, _)| *id)
                    .collect();
            }
            handlers.sort();
            handlers.dedup();
            // A constant written in a namespace names the copy in the
            // innermost enclosing namespace, then the top level (Ruby's
            // lexical lookup): `AccountDeletionWorker` inside `Admin::`
            // is `Admin::AccountDeletionWorker`.
            if handlers.len() > 1
                && let Some(caller) =
                    innermost(f.file, v.site_byte).and_then(|id| graph.callables.get(&id))
            {
                let scope_of = |id: &CallableId| -> Option<usize> {
                    let owner = owner_of(&graph.callables.get(id)?.qualified_name);
                    let ns = owner.strip_suffix(v.name.as_str())?;
                    (ns.is_empty() || caller.qualified_name.starts_with(ns))
                        .then_some(ns.len())
                };
                if let Some(best) = handlers.iter().filter_map(scope_of).max() {
                    handlers.retain(|id| scope_of(id) == Some(best));
                }
            }
            // A call through the handler's own name (`f.delay()`,
            // `Job.perform_async`) follows the language's scoping, which
            // cgg approximates as the copies nearest the caller.
            if handlers.len() > 1
                && CHANNEL_SERVERS.iter().any(|sv| {
                    sv.protocol == protocol
                        && sv.name_key.is_some_and(|(n, _)| n == space)
                })
            {
                let path_of = |file: FileId| {
                    by_file
                        .get(&file)
                        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default()
                };
                let here = path_of(f.file);
                let near = |id: &CallableId| {
                    graph
                        .callables
                        .get(id)
                        .map_or(0, |c| shared_dirs(&here, &path_of(c.file)))
                };
                let best = handlers.iter().map(near).max().unwrap_or(0);
                handlers.retain(|id| near(id) == best);
            }
            if handlers.is_empty() || handlers.len() > CAP {
                continue;
            }
            let Some(src) = innermost(f.file, v.site_byte) else {
                continue;
            };
            for dst in handlers {
                if dst != src && seen.insert((src, dst, v.site_byte)) {
                    out.push(CallEdge {
                        src,
                        dst,
                        site_line: v.site_line,
                        site_byte: v.site_byte,
                        confidence: Confidence::Low,
                        via: Via::Dispatch(protocol.to_string()),
                        resolver: resolver.clone(),
                        weight: 1,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_heads_and_route_keys() {
        assert_eq!(marker_head("@mcp.tool()"), Some("mcp.tool"));
        assert_eq!(marker_head("@app.tool(name=\"mult\")"), Some("app.tool"));
        assert_eq!(marker_head("#[tool(description = \"x\")]"), Some("tool"));
        assert_eq!(marker_head("[McpServerTool]"), Some("McpServerTool"));
        assert_eq!(
            marker_head("registered by `ipcMain.handle(\"save\")`"),
            Some("ipcMain.handle")
        );
        assert_eq!(
            marker_head("declares `ServerHandler`"),
            Some("ServerHandler")
        );
        assert_eq!(marker_head("member of a `X` test class"), None);
        assert_eq!(route_key("handle(\"save-file\")"), "save-file");
        assert_eq!(route_key("greeting://{name}"), "greeting://{name}");
        assert_eq!(route_key("add"), "add");
    }

    #[test]
    fn resource_templates() {
        assert!(template_matches("greeting://{name}", "greeting://bob"));
        assert!(template_matches(
            "users://{id}/profile",
            "users://7/profile"
        ));
        assert!(!template_matches(
            "users://{id}/profile",
            "users://7/x/profile"
        ));
        assert!(!template_matches("greeting://{name}", "greeting://"));
        assert!(key_matches(
            "resource",
            KeyMatch::Exact,
            "data://config",
            "data://config"
        ));
        assert!(!key_matches("tool", KeyMatch::Exact, "a{b}", "axb"));
        assert!(key_matches(
            "task",
            KeyMatch::DottedSuffix,
            "tasks.add",
            "proj.tasks.add"
        ));
        assert!(!key_matches(
            "task",
            KeyMatch::DottedSuffix,
            "tasks.add",
            "proj.xtasks.add"
        ));
        assert_eq!(
            owner_of("Mailers::WelcomeJob#perform"),
            "Mailers::WelcomeJob"
        );
        assert_eq!(owner_of("WelcomeJob.perform"), "WelcomeJob");
        assert_eq!(
            owner_of("Mailers::WelcomeJob::perform"),
            "Mailers::WelcomeJob"
        );
        assert!(key_matches(
            "job",
            KeyMatch::ScopeSuffix,
            "Mailers::WelcomeJob",
            "WelcomeJob"
        ));
        assert!(!key_matches(
            "job",
            KeyMatch::ScopeSuffix,
            "A::Job",
            "B::Job"
        ));
        assert_eq!(shared_dirs("a/b/c/x.py", "a/b/d/y.py"), 2);
        assert_eq!(shared_dirs("/r/a/b/x.py", "/r/a/c/y.py"), 2);
    }

    #[test]
    fn spaces() {
        assert_eq!(channel_space("mcp", "tool"), Some("tool"));
        assert_eq!(channel_space("mcp", "registerResource"), Some("resource"));
        assert_eq!(channel_space("mcp", "McpServerPrompt"), Some("prompt"));
        assert_eq!(channel_space("mcp", "call_tool"), Some("*tool"));
        assert_eq!(channel_space("mcp", "WithCallToolHandler"), Some("*tool"));
        assert_eq!(channel_space("mcp", "on_call_tool"), Some("*tool"));
        assert_eq!(channel_space("mcp", "list_tools"), None);
        assert_eq!(channel_space("mcp", "ServerHandler"), None);
    }
}
