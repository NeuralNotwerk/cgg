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

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::FrameworkEntry;
use cgg_core::frameworks::rules::{
    CHANNEL_SERVERS, KeyMatch, NameKey, channel_space, queue_key_match, queue_space,
};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::channels::CALL_KIND;
use cgg_lang::queues::SERVE_KIND;

/// `(protocol, space)` → the `(key, handler, how keys match)` served
/// there; dispatchers under `*space`.
type Served<'a> = BTreeMap<(&'a str, &'a str), Vec<(Cow<'a, str>, CallableId, KeyMatch)>>;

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
        // `api.post.byId` names `post.byId` through one root object.
        KeyMatch::PathSuffix => client
            .strip_suffix(server)
            .and_then(|head| head.strip_suffix('.'))
            .is_some_and(|head| head.split('.').filter(|s| *s != "this").count() == 1),
        KeyMatch::FieldName => {
            let norm = |s: &str| -> String {
                s.chars()
                    .filter(|c| *c != '_')
                    .flat_map(char::to_lowercase)
                    .collect()
            };
            match (server.split_once('.'), client.split_once('.')) {
                (Some((st, sf)), Some((ct, cf))) => st == ct && norm(sf) == norm(cf),
                _ => false,
            }
        }
        KeyMatch::Exact => {
            space == "resource"
                && server.contains('{')
                && template_matches(server, client)
        }
        KeyMatch::SubjectWildcard => subject_matches(server, client),
    }
}

/// A NATS subscription subject against a published one: `*` takes one
/// token, a final `>` one or more.
fn subject_matches(server: &str, client: &str) -> bool {
    if !server.contains(['*', '>']) || client.contains(['*', '>']) {
        return false;
    }
    let mut c = client.split('.');
    for tok in server.split('.') {
        match tok {
            ">" => return c.next().is_some_and(|t| !t.is_empty()),
            "*" => {
                if c.next().is_none_or(str::is_empty) {
                    return false;
                }
            }
            t => {
                if c.next() != Some(t) {
                    return false;
                }
            }
        }
    }
    c.next().is_none()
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

/// How many trailing segments an import path shares with the directory
/// of `file`: `x.io/r/proto/fn/v1` and `/src/proto/fn/v1/a.proto` share 3.
fn trailing_dirs(import: &str, file: &str) -> usize {
    let dir = file.rsplit_once('/').map_or("", |(d, _)| d);
    import
        .rsplit('/')
        .zip(dir.rsplit('/'))
        .take_while(|(a, b)| a == b && !a.is_empty())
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
                NameKey::Function | NameKey::FunctionAndOwner => (own, KeyMatch::Exact),
                NameKey::Owner => (owner_of(&e.target_name), KeyMatch::ScopeSuffix),
            };
            if !name.is_empty() {
                served
                    .entry((server.protocol, name_space))
                    .or_default()
                    .push((name.into(), e.target, how));
            }
            // `GreetingWorkflow.run`: a member is also started through
            // its class.
            if name_key == NameKey::FunctionAndOwner
                && !own.is_empty()
                && let Some(owner) = owner_of(&e.target_name)
                    .rsplit(['.', ':', '#'])
                    .next()
                    .filter(|o| o.starts_with(|c: char| c.is_ascii_uppercase()))
            {
                served
                    .entry((server.protocol, name_space))
                    .or_default()
                    .push((format!("{owner}.{own}").into(), e.target, KeyMatch::Exact));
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
            key.into(),
            e.target,
            server.key_match,
        ));
    }
    let rpcs = grpc_served(graph, facts, entries);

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
    queue_served(graph, facts, &by_file, &spans, &mut served);
    if served.is_empty() && rpcs.is_empty() {
        return Vec::new();
    }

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
            let mut handlers: Vec<CallableId> = if protocol == cgg_lang::grpc::PROTOCOL {
                grpc_handlers(&rpcs, &v.name)
            } else {
                Vec::new()
            };
            // The key, then (a queue producer's) the constant it was
            // read through (`alt=$TOPIC`).
            let alts = v.detail.lines().filter_map(|l| l.strip_prefix("alt="));
            for key in std::iter::once(v.name.as_str()).chain(alts) {
                handlers.extend(
                    served
                        .get(&(protocol, space))
                        .into_iter()
                        .flatten()
                        .filter(|(k, _, m)| key_matches(space, *m, k, key))
                        .map(|(_, id, _)| *id),
                );
                if !handlers.is_empty() {
                    break;
                }
            }
            if handlers.is_empty() {
                let star = format!("*{space}");
                handlers = served
                    .get(&(protocol, star.as_str()))
                    .into_iter()
                    .flatten()
                    .map(|(_, id, _)| *id)
                    .collect();
            }
            // Go names a function of its own package bare and another
            // package's through the package: an activity or workflow is
            // the function of that name in the caller's directory, or in
            // the directory the qualifier names (`acts.Greet` through a
            // variable is a method of the caller's package).
            if space == "function" && f.language == "go" {
                let dir_of = |file: FileId| {
                    let p = by_file
                        .get(&file)
                        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default();
                    p.rsplit_once('/')
                        .map_or(String::new(), |(d, _)| d.to_string())
                };
                let mine = dir_of(f.file);
                let qual = field(&v.detail, "qual");
                handlers = graph
                    .callables
                    .values()
                    .filter(|c| {
                        c.language == "go" && !c.synthetic && c.simple_name == v.name
                    })
                    .filter(|c| {
                        let d = dir_of(c.file);
                        d == mine || qual.is_some_and(|q| d.rsplit('/').next() == Some(q))
                    })
                    .map(|c| c.id)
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
            // A Go stub names its generated package's import path: of
            // versioned copies (`fn/v1`, `fn/v1beta1`), the `.proto` whose
            // directory ends like that path.
            if handlers.len() > 1
                && let Some(import) = field(&v.detail, "import")
            {
                let score = |id: &CallableId| {
                    graph.callables.get(id).map_or(0, |c| {
                        let path = by_file
                            .get(&c.file)
                            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_default();
                        trailing_dirs(import, &path)
                    })
                };
                let best = handlers.iter().map(score).max().unwrap_or(0);
                if best > 0 {
                    handlers.retain(|id| score(id) == best);
                }
            }
            // A call through the handler's own name (`f.delay()`,
            // `Job.perform_async`) follows the language's scoping, which
            // cgg approximates as the copies nearest the caller.
            if handlers.len() > 1
                && (protocol == cgg_lang::grpc::PROTOCOL
                    || CHANNEL_SERVERS.iter().any(|sv| {
                        sv.protocol == protocol
                            && sv.name_key.is_some_and(|(n, _)| n == space)
                    }))
            {
                let path_of = |file: FileId| {
                    by_file
                        .get(&file)
                        .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default()
                };
                let here = path_of(f.file);
                // The caller's own file first (`self.job` in a test class).
                let near = |id: &CallableId| {
                    graph.callables.get(id).map_or(0, |c| {
                        if c.file == f.file {
                            usize::MAX
                        } else {
                            shared_dirs(&here, &path_of(c.file))
                        }
                    })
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

/// Message-queue consumers (`channel-serve` view refs,
/// `cgg_lang::queues`): each key they serve, in their protocol's space,
/// bound to the handler they name: a function of that name (the file's
/// own, else the copies nearest the consumer), the outermost callable
/// inside a handler span (a closure, the annotated method), else the
/// callable holding the consumer call.
fn queue_served<'a>(
    graph: &Graph,
    facts: &'a [FileFacts],
    by_file: &BTreeMap<FileId, &FileFacts>,
    spans: &BTreeMap<FileId, Vec<(u32, u32, CallableId)>>,
    served: &mut Served<'a>,
) {
    let innermost = |file: FileId, at: u32| -> Option<CallableId> {
        spans
            .get(&file)?
            .iter()
            .filter(|(s, e, _)| *s <= at && at < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, id)| *id)
    };
    let path_of = |file: FileId| {
        by_file
            .get(&file)
            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default()
    };
    let mut by_name: BTreeMap<(&str, &str), Vec<CallableId>> = BTreeMap::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == SERVE_KIND) {
            let Some(protocol) = field(&v.detail, "protocol") else {
                continue;
            };
            let mut handlers: Vec<CallableId> = Vec::new();
            if let Some(name) = field(&v.detail, "handler") {
                if by_name.is_empty() {
                    for c in graph.callables.values().filter(|c| !c.synthetic) {
                        by_name
                            .entry((c.language.as_str(), c.simple_name.as_str()))
                            .or_default()
                            .push(c.id);
                    }
                }
                let all = by_name
                    .get(&(f.language.as_str(), name))
                    .cloned()
                    .unwrap_or_default();
                let in_file = |id: &CallableId| {
                    graph.callables.get(id).is_some_and(|c| c.file == f.file)
                };
                if all.iter().any(in_file) {
                    handlers = all.into_iter().filter(in_file).collect();
                } else {
                    let me = path_of(f.file);
                    let near = |id: &CallableId| {
                        graph
                            .callables
                            .get(id)
                            .map_or(0, |c| shared_dirs(&me, &path_of(c.file)))
                    };
                    let best = all.iter().map(near).max().unwrap_or(0);
                    handlers = all.into_iter().filter(|id| near(id) == best).collect();
                }
            } else if let Some((s, e)) = field(&v.detail, "handler_span")
                .and_then(|r| r.split_once(':'))
                .and_then(|(s, e)| Some((s.parse::<u32>().ok()?, e.parse::<u32>().ok()?)))
            {
                handlers.extend(
                    spans
                        .get(&f.file)
                        .into_iter()
                        .flatten()
                        .filter(|(cs, ce, _)| *cs >= s && *ce <= e)
                        .max_by_key(|(cs, ce, _)| (ce - cs, std::cmp::Reverse(*cs)))
                        .map(|(_, _, id)| *id),
                );
                // A closure no rule minted: the callable holding it.
                if handlers.is_empty() {
                    handlers.extend(innermost(f.file, s));
                }
            } else {
                handlers.extend(innermost(f.file, v.site_byte));
            }
            if handlers.is_empty() || handlers.len() > CAP {
                continue;
            }
            // The table's own `&'static` protocol name.
            let Some(protocol) = cgg_core::frameworks::rules::QUEUE_APIS
                .iter()
                .map(|a| a.protocol)
                .find(|p| *p == protocol)
            else {
                continue;
            };
            let list = served.entry((protocol, queue_space(protocol))).or_default();
            for key in v.detail.lines().filter_map(|l| l.strip_prefix("key=")) {
                for h in &handlers {
                    list.push((Cow::Borrowed(key), *h, queue_key_match(protocol)));
                }
            }
        }
    }
}

/// The gRPC rule ids whose entries are service implementations, read
/// when no `.proto` in the tree declares the service.
const GRPC_SERVER_RULES: &[&str] = &[
    "grpc-java",
    "grpc-kotlin",
    "grpc-python",
    "grpc-dotnet",
    "grpc-cpp",
];

/// An rpc key compared ignoring case and `_`: `Greeter.SayHello`,
/// `Greeter.sayHello` and `greeter.say_hello` are one key.
fn rpc_norm(s: &str) -> String {
    s.chars()
        .filter(|c| *c != '_')
        .flat_map(char::to_lowercase)
        .collect()
}

/// The service a gRPC server base type names: `GreeterServicer`,
/// `GreeterImplBase`, `Greeter.GreeterBase`, `Greeter::Service`.
fn grpc_service_of_base(base: &str) -> Option<&str> {
    let b = base.trim();
    let b = b.split('<').next().unwrap_or(b);
    for suffix in [
        "::CallbackService",
        "::AsyncService",
        "::Service",
        "::WithAsyncMethod",
    ] {
        if let Some(s) = b.strip_suffix(suffix) {
            return s.rsplit("::").next();
        }
    }
    let last = b.rsplit(['.', ':']).next().unwrap_or(b);
    let s = last
        .strip_suffix("Servicer")
        .or_else(|| last.strip_suffix("ImplBase"))
        .or_else(|| last.strip_suffix("Base"))?;
    (!s.is_empty()).then_some(s)
}

/// gRPC handlers by normalized `Service.rpc` key: the tree's `.proto`
/// rpcs, and, for a service no `.proto` declares, the methods of the
/// gRPC rules' service implementations.
fn grpc_served(
    graph: &Graph,
    facts: &[FileFacts],
    entries: &[FrameworkEntry],
) -> BTreeMap<String, Vec<CallableId>> {
    let mut rpc_defs: BTreeSet<(FileId, &str)> = BTreeSet::new();
    for f in facts.iter().filter(|f| f.language == "proto") {
        for d in &f.definitions {
            if d.signature_hint.starts_with("rpc ") {
                rpc_defs.insert((f.file, d.qualified_name.as_str()));
            }
        }
    }
    let mut out: BTreeMap<String, Vec<CallableId>> = BTreeMap::new();
    let mut services: BTreeSet<String> = BTreeSet::new();
    if !rpc_defs.is_empty() {
        for c in graph.callables.values() {
            if !rpc_defs.contains(&(c.file, c.qualified_name.as_str())) {
                continue;
            }
            let mut segs = c.qualified_name.rsplit('.');
            let (Some(rpc), Some(svc)) = (segs.next(), segs.next()) else {
                continue;
            };
            services.insert(rpc_norm(svc));
            out.entry(format!("{}.{}", rpc_norm(svc), rpc_norm(rpc)))
                .or_default()
                .push(c.id);
        }
    }
    for e in entries {
        if !GRPC_SERVER_RULES.contains(&e.framework.as_str()) {
            continue;
        }
        let Some(base) = marker_head(&e.evidence) else {
            continue;
        };
        let Some(svc) = grpc_service_of_base(base) else {
            continue;
        };
        let svc = rpc_norm(svc);
        if services.contains(&svc) {
            continue;
        }
        let own = e.target_name.rsplit(['.', ':', '#']).next().unwrap_or("");
        out.entry(format!("{svc}.{}", rpc_norm(own)))
            .or_default()
            .push(e.target);
    }
    out
}

/// The handlers of a client's `Service.method` key: as written, then
/// without a C# `Async` suffix or a C++ `Async`/`PrepareAsync` prefix.
fn grpc_handlers(rpcs: &BTreeMap<String, Vec<CallableId>>, key: &str) -> Vec<CallableId> {
    let Some((svc, method)) = key.rsplit_once('.') else {
        return Vec::new();
    };
    let (svc, method) = (rpc_norm(svc), rpc_norm(method));
    let mut variants = vec![method.clone()];
    if let Some(m) = method.strip_suffix("async") {
        variants.push(m.to_string());
    }
    for p in ["prepareasync", "async"] {
        if let Some(m) = method.strip_prefix(p) {
            variants.push(m.to_string());
        }
    }
    variants
        .iter()
        .find_map(|m| rpcs.get(&format!("{svc}.{m}")))
        .cloned()
        .unwrap_or_default()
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
        assert_eq!(
            trailing_dirs("x.io/r/proto/fn/v1", "/s/proto/fn/v1/a.proto"),
            3
        );
        assert_eq!(
            trailing_dirs("x.io/r/proto/fn/v1", "/s/proto/fn/v1beta1/a.proto"),
            0
        );
    }

    #[test]
    fn nats_subjects() {
        assert!(subject_matches("orders.*", "orders.created"));
        assert!(!subject_matches("orders.*", "orders.created.late"));
        assert!(!subject_matches("orders.*", "orders"));
        assert!(subject_matches("billing.>", "billing.invoice.paid"));
        assert!(!subject_matches("billing.>", "billing"));
        assert!(!subject_matches("orders.created", "orders.created"));
        assert!(key_matches(
            "subject",
            KeyMatch::SubjectWildcard,
            "orders.created",
            "orders.created"
        ));
    }

    #[test]
    fn grpc_keys() {
        assert_eq!(grpc_service_of_base("GreeterServicer"), Some("Greeter"));
        assert_eq!(
            grpc_service_of_base("pb2_grpc.GreeterServicer"),
            Some("Greeter")
        );
        assert_eq!(
            grpc_service_of_base("GreeterGrpc.GreeterImplBase"),
            Some("Greeter")
        );
        assert_eq!(grpc_service_of_base("Greeter.GreeterBase"), Some("Greeter"));
        assert_eq!(
            grpc_service_of_base("helloworld::Greeter::Service"),
            Some("Greeter")
        );
        assert_eq!(rpc_norm("say_Hello"), "sayhello");
        let mut m = BTreeMap::new();
        let id = CallableId::new(1);
        m.insert("greeter.sayhello".to_string(), vec![id]);
        assert_eq!(grpc_handlers(&m, "Greeter.SayHelloAsync"), vec![id]);
        assert_eq!(grpc_handlers(&m, "Greeter.PrepareAsyncSayHello"), vec![id]);
        assert_eq!(grpc_handlers(&m, "Greeter.say_hello"), vec![id]);
        assert!(grpc_handlers(&m, "Other.sayHello").is_empty());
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
