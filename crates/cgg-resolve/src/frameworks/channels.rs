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
use cgg_core::frameworks::rules::{
    CHANNEL_KEY_BY_NAME_VERBS, CHANNEL_SERVERS, KeyMatch, NameKey, channel_space,
};
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::channels::{CALL_KIND, SERVE_KIND};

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
    // `[Function(nameof(SayHello))]`.
    if let Some(inner) = r.strip_prefix("nameof(").and_then(|x| x.strip_suffix(')')) {
        return inner.rsplit('.').next().unwrap_or(inner).trim();
    }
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
        KeyMatch::Wildcard => {
            let (Some((sq, sn)), Some((cq, cn))) =
                (split_qualified(server), split_qualified(client))
            else {
                return false;
            };
            sn == cn && (sq == cq || sq == "*" || cq == "*")
        }
    }
}

/// `chan#m` → `("chan", "m")`; `Cls.m` → `("Cls", "m")`.
fn split_qualified(key: &str) -> Option<(&str, &str)> {
    key.rsplit_once('#').or_else(|| key.rsplit_once('.'))
}

/// The last segment of a qualified name, generics dropped:
/// `Ns.Paddle` → `Paddle`, `x.y.Svc<T>` → `Svc`.
fn last_segment(qn: &str) -> &str {
    let qn = qn.split('<').next().unwrap_or(qn).trim();
    qn.rsplit(['.', ':', '\\', '/']).next().unwrap_or(qn)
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
    // Keys built from a handler's names (`Paddle.Hit`), owned here and
    // borrowed into `served` below.
    let mut owned_keys: Vec<(&str, &str, String, CallableId, KeyMatch)> = Vec::new();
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
            let names: Vec<(String, KeyMatch)> = match name_key {
                NameKey::Function => vec![(own.to_string(), KeyMatch::Exact)],
                NameKey::Owner => {
                    vec![(owner_of(&e.target_name).to_string(), KeyMatch::ScopeSuffix)]
                }
                NameKey::OwnerMember => {
                    let owner = last_segment(owner_of(&e.target_name));
                    vec![(format!("{owner}.{own}"), server.key_match)]
                }
                NameKey::BaseMember => {
                    let owner = owner_of(&e.target_name);
                    by_file
                        .get(&e.file)
                        .into_iter()
                        .flat_map(|f| f.classes.iter())
                        .filter(|c| {
                            c.class_qn == owner
                                || last_segment(&c.class_qn) == last_segment(owner)
                        })
                        .flat_map(|c| c.base_types.iter())
                        .map(|b| (format!("{}.{own}", last_segment(b)), server.key_match))
                        .collect()
                }
            };
            for (name, how) in names {
                if !name.is_empty() && !name.starts_with('.') && !own.is_empty() {
                    owned_keys.push((server.protocol, name_space, name, e.target, how));
                }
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
        let by_name = CHANNEL_KEY_BY_NAME_VERBS.iter().any(|v| {
            e.route
                .trim()
                .strip_prefix(v)
                .is_some_and(|r| r.starts_with('('))
        });
        let key = if (e.route.is_empty() && server.key_from_name) || by_name {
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
    let serve_refs = served_by_refs(graph, facts);
    for (protocol, space, key, id, how) in &serve_refs {
        served
            .entry((protocol, space))
            .or_default()
            .push((key.as_str(), *id, *how));
    }
    for (protocol, space, key, id, how) in &owned_keys {
        served
            .entry((protocol, space))
            .or_default()
            .push((key.as_str(), *id, *how));
    }
    let rpcs = grpc_served(graph, facts, entries);
    if served.is_empty() && rpcs.is_empty() {
        return Vec::new();
    }

    let mut spans: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    // Real callables only: entry and exit nodes carry the handler's name.
    let real = || {
        graph
            .callables
            .values()
            .filter(|c| !c.qualified_name.starts_with('<'))
    };
    for c in real() {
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
            let mut handlers: Vec<CallableId> = if protocol == cgg_lang::grpc::PROTOCOL {
                grpc_handlers(&rpcs, &v.name)
            } else {
                Vec::new()
            };
            let matched: Vec<(CallableId, bool)> = served
                .get(&(protocol, space))
                .into_iter()
                .flatten()
                .filter(|(k, _, m)| key_matches(space, *m, k, &v.name))
                .map(|(k, id, m)| (*id, *m != KeyMatch::Wildcard || *k == v.name))
                .collect();
            // A wildcard key (`*#m`) stands in only where no server
            // serves the key exactly.
            let any_exact = matched.iter().any(|(_, exact)| *exact);
            handlers.extend(
                matched
                    .into_iter()
                    .filter(|(_, exact)| *exact || !any_exact)
                    .map(|(id, _)| id),
            );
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

/// The handlers `channel-serve` view refs name (`cgg_lang::channels::SERVE_KIND`),
/// with the ref they come from and the key: the innermost callable
/// holding the site, or the callable a `target=` path names. A target
/// `Owner.*` names every exported (capitalized) method of `Owner`, the
/// key's `*` replaced by each method's name.
fn serve_targets<'a>(
    graph: &Graph,
    facts: &'a [FileFacts],
) -> Vec<(
    &'a FileFacts,
    &'a cgg_core::facts::ViewRef,
    CallableId,
    String,
)> {
    let refs: Vec<(&FileFacts, &cgg_core::facts::ViewRef)> = facts
        .iter()
        .flat_map(|f| {
            f.view_refs
                .iter()
                .filter(|v| v.kind == SERVE_KIND)
                .map(move |v| (f, v))
        })
        .collect();
    if refs.is_empty() {
        return Vec::new();
    }
    let mut spans: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    let mut by_last: BTreeMap<&str, Vec<(&str, &str, CallableId)>> = BTreeMap::new();
    // Real callables only: entry and exit nodes carry the handler's name.
    let real = || {
        graph
            .callables
            .values()
            .filter(|c| !c.qualified_name.starts_with('<'))
    };
    for c in real() {
        spans
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
        let last = c
            .qualified_name
            .rsplit(['.', ':', '#'])
            .next()
            .unwrap_or("");
        by_last.entry(last).or_default().push((
            c.qualified_name.as_str(),
            c.language.as_str(),
            c.id,
        ));
    }
    let mut out = Vec::new();
    for (f, v) in refs {
        if let Some(target) = field(&v.detail, "target") {
            let lang = field(&v.detail, "lang");
            if let Some(owner) = target.strip_suffix(".*") {
                for c in real() {
                    if lang.is_some_and(|x| x != c.language) {
                        continue;
                    }
                    let own = c
                        .qualified_name
                        .rsplit(['.', ':', '#'])
                        .next()
                        .unwrap_or("");
                    if own.starts_with(|ch: char| ch.is_uppercase())
                        && last_segment(owner_of(&c.qualified_name))
                            .trim_start_matches(['(', '*'])
                            .trim_end_matches(')')
                            == owner
                    {
                        let key = v.name.strip_suffix('*').map_or_else(
                            || v.name.clone(),
                            |head| format!("{head}{own}"),
                        );
                        out.push((f, v, c.id, key));
                    }
                }
                continue;
            }
            let last = target.rsplit(['.', ':', '#']).next().unwrap_or("");
            // `App.Greet` matches `main.App.Greet` and `App::Greet`.
            let norm = |q: &str| q.replace("::", ".").replace('#', ".");
            let want = norm(target);
            for (qn, l, id) in by_last.get(last).into_iter().flatten() {
                let q = norm(qn);
                if lang.is_some_and(|x| x != *l) {
                    continue;
                }
                if q == want
                    || q.strip_suffix(want.as_str())
                        .is_some_and(|head| head.ends_with('.'))
                {
                    out.push((f, v, *id, v.name.clone()));
                }
            }
            continue;
        }
        if let Some(id) = spans
            .get(&f.file)
            .into_iter()
            .flatten()
            .filter(|(s, e, _)| *s <= v.site_byte && v.site_byte < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, id)| *id)
        {
            out.push((f, v, id, v.name.clone()));
        }
    }
    out
}

/// `(protocol, space, key, handler, how keys match)` of every
/// `channel-serve` ref.
fn served_by_refs(
    graph: &Graph,
    facts: &[FileFacts],
) -> Vec<(String, String, String, CallableId, KeyMatch)> {
    serve_targets(graph, facts)
        .into_iter()
        .filter_map(|(_, v, id, key)| {
            let protocol = field(&v.detail, "protocol")?;
            let space = field(&v.detail, "space")?;
            let how = if field(&v.detail, "match") == Some("wildcard") {
                KeyMatch::Wildcard
            } else {
                KeyMatch::Exact
            };
            Some((protocol.to_string(), space.to_string(), key, id, how))
        })
        .collect()
}

/// Framework entries of the `channel-serve` refs carrying `framework=`:
/// handlers no rule enters (a Flutter method-call handler, a Wails bound
/// method), routed by their key.
pub fn serve_entries(graph: &Graph, facts: &[FileFacts]) -> Vec<FrameworkEntry> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(CallableId, String, String)> = BTreeSet::new();
    for (f, v, id, key) in serve_targets(graph, facts) {
        let Some(framework) = field(&v.detail, "framework") else {
            continue;
        };
        let Some(c) = graph.callables.get(&id) else {
            continue;
        };
        if !seen.insert((id, framework.to_string(), key.clone())) {
            continue;
        }
        let kind = field(&v.detail, "kind")
            .and_then(TrustKind::parse)
            .unwrap_or(TrustKind::Ffi);
        let shape = match field(&v.detail, "shape") {
            Some("attribute") => EntryShape::Attribute,
            Some("base-type") => EntryShape::BaseType,
            Some("string-target") => EntryShape::StringTarget,
            _ => EntryShape::Registrar,
        };
        out.push(FrameworkEntry {
            framework: framework.to_string(),
            kind,
            shape,
            route: key,
            target: id,
            target_name: c.qualified_name.clone(),
            evidence: format!(
                "{} {} line {}",
                field(&v.detail, "protocol").unwrap_or(""),
                f.path.to_string_lossy().replace('\\', "/"),
                v.site_line
            ),
            file: c.file,
            site_line: c.start_line,
            node: true,
        });
    }
    out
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
