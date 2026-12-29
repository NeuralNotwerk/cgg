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
use cgg_core::frameworks::rules::{
    CHANNEL_IN_PROCESS, CHANNEL_KEY_BY_NAME_VERBS, CHANNEL_RECEIVER_SCOPED,
    CHANNEL_SERVERS, EMITTER_HOST_EVENTS, KeyMatch, NameKey, STOMP_PREFIX_SPACE,
    channel_space, queue_key_match, queue_space,
};
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::channels::{BRIDGE_SERVE_KIND, CALL_KIND};
use cgg_lang::queues::SERVE_KIND;

/// One key a handler serves.
struct Serve<'a> {
    key: Cow<'a, str>,
    id: CallableId,
    how: KeyMatch,
    /// The file registering it (an emitter's `on` call).
    file: FileId,
    /// The registration's receiver, last segment (`bus` of `bus.on`).
    recv: &'a str,
}

/// `(protocol, space)` → the keys served there; dispatchers under
/// `*space`.
type Served<'a> = BTreeMap<(&'a str, &'a str), Vec<Serve<'a>>>;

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
fn key_matches(
    space: &str,
    how: KeyMatch,
    server: &str,
    client: &str,
    prefixes: &[String],
) -> bool {
    if server == client {
        return true;
    }
    // `#speak`: an action or event of a channel or view the client
    // does not name.
    if client.starts_with('#') {
        return server.ends_with(client);
    }
    match how {
        KeyMatch::DestinationPrefix => {
            let norm = |s: &str| format!("/{}", s.trim_start_matches('/'));
            let (s, c) = (norm(server), norm(client));
            if s == c {
                return true;
            }
            let Some(head) = c.strip_suffix(s.as_str()) else {
                return false;
            };
            if prefixes.is_empty() {
                // Any one leading segment.
                head.len() > 1 && !head[1..].contains('/')
            } else {
                prefixes
                    .iter()
                    .any(|p| norm(p).trim_end_matches('/') == head)
            }
        }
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
        KeyMatch::FilePath => file_path_matches(server, client),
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

/// [`KeyMatch::FilePath`]: `server` (a path) ends with `client` on
/// segment boundaries, the client's last segment equal to the server's
/// file name or, when it has no extension, to its stem.
fn file_path_matches(server: &str, client: &str) -> bool {
    let s: Vec<&str> = server.split('/').filter(|x| !x.is_empty()).collect();
    let c: Vec<&str> = client.split('/').filter(|x| !x.is_empty()).collect();
    let (Some((sl, sd)), Some((cl, cd))) = (s.split_last(), c.split_last()) else {
        return false;
    };
    let name_ok = sl == cl
        || (!cl.contains('.') && sl.split_once('.').is_some_and(|(stem, _)| stem == *cl));
    name_ok && cd.len() <= sd.len() && sd.ends_with(cd)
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
    // The last separator wins: `AppWeb.RoomChannel::handle_in` is
    // `AppWeb.RoomChannel`'s, `Mailers::WelcomeJob.perform`
    // `Mailers::WelcomeJob`'s.
    let Some(cut) = [qn.rfind(['.', '#']), qn.rfind("::")]
        .into_iter()
        .flatten()
        .max()
    else {
        return "";
    };
    qn[..cut].trim_end_matches(':')
}

/// The keys a [`NameKey`] gives an entry, each with how it matches.
fn name_keys(
    name_key: NameKey,
    e: &FrameworkEntry,
    graph: &Graph,
    head: &str,
    by_file: &BTreeMap<FileId, &FileFacts>,
    key_match: KeyMatch,
) -> Vec<(String, KeyMatch)> {
    let own = e.target_name.rsplit(['.', ':', '#']).next().unwrap_or("");
    let owner = owner_of(&e.target_name);
    let sig = graph
        .callables
        .get(&e.target)
        .map_or("", |c| c.signature_hint.as_str());
    // From the handler's own name on: an annotation before it may have
    // parentheses of its own.
    let sig = sig
        .find(&format!("{own}("))
        .or_else(|| sig.find(&format!("{own} (")))
        .map_or(sig, |i| &sig[i..]);
    match name_key {
        NameKey::Function => vec![(own.to_string(), KeyMatch::Exact)],
        // `GreetingWorkflow.run`: a member is also started through its
        // class.
        NameKey::FunctionAndOwner => {
            let mut keys = vec![(own.to_string(), KeyMatch::Exact)];
            if !own.is_empty()
                && let Some(o) = owner
                    .rsplit(['.', ':', '#'])
                    .next()
                    .filter(|o| o.starts_with(|c: char| c.is_ascii_uppercase()))
            {
                keys.push((format!("{o}.{own}"), KeyMatch::Exact));
            }
            keys
        }
        NameKey::Owner => vec![(owner.to_string(), KeyMatch::ScopeSuffix)],
        NameKey::OwnerFunction if !owner.is_empty() && !own.is_empty() => {
            vec![(format!("{owner}#{own}"), KeyMatch::ScopeSuffix)]
        }
        NameKey::OwnerFirstString if !owner.is_empty() => first_string_param(sig)
            .map(|ev| vec![(format!("{owner}#{ev}"), KeyMatch::Exact)])
            .unwrap_or_default(),
        NameKey::MarkerArg => marker_args(&e.evidence, head)
            .into_iter()
            .map(|a| (a, KeyMatch::Exact))
            .collect(),
        NameKey::EventType => event_type(&e.evidence, head, sig)
            .map(|t| vec![(t, KeyMatch::Exact)])
            .unwrap_or_default(),
        // `Paddle.Hit`: the declaring class's own name and the handler's.
        NameKey::OwnerMember if !owner.is_empty() && !own.is_empty() => {
            vec![(format!("{}.{own}", last_segment(owner)), key_match)]
        }
        // `GreetingService.greet` for each base the class declares.
        NameKey::BaseMember if !own.is_empty() => by_file
            .get(&e.file)
            .into_iter()
            .flat_map(|f| f.classes.iter())
            .filter(|c| {
                c.class_qn == owner || last_segment(&c.class_qn) == last_segment(owner)
            })
            .flat_map(|c| c.base_types.iter())
            .map(|b| (format!("{}.{own}", last_segment(b)), key_match))
            .collect(),
        _ => Vec::new(),
    }
}

/// The text after a signature's opening `(` up to its first top-level
/// `,` or the closing `)`: the first parameter as written.
fn first_param(sig: &str) -> Option<&str> {
    let open = sig.find('(')?;
    let rest = &sig[open + 1..];
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    for (i, c) in rest.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '(' | '[' | '{' | '<') => depth += 1,
            (None, ']' | '}' | '>') => depth -= 1,
            (None, ')') if depth == 0 => return Some(rest[..i].trim()),
            (None, ')') => depth -= 1,
            (None, ',') if depth == 0 => return Some(rest[..i].trim()),
            _ => {}
        }
    }
    None
}

/// `def handle_in("new_msg", …)` → `new_msg`: a first parameter that is
/// one string literal, nothing else (`"room:" <> id` is a pattern).
fn first_string_param(sig: &str) -> Option<String> {
    let p = first_param(sig)?;
    let q = p.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let inner = p.strip_prefix(q)?.strip_suffix(q)?;
    (!inner.is_empty() && !inner.contains([q, '\\', '#', '\n']))
        .then(|| inner.to_string())
}

/// The names a marker passes: `@receiver(order_placed, sender=X)` →
/// `order_placed`, `@receiver([a, b])` → `a`, `b`; a registrar
/// `order_placed.connect` → `order_placed`. Last segments.
fn marker_args(evidence: &str, head: &str) -> Vec<String> {
    let ident = |s: &str| {
        let s = s.trim();
        let last = s.rsplit('.').next().unwrap_or(s).trim();
        (!last.is_empty()
            && last.chars().all(|c| c.is_alphanumeric() || c == '_')
            && !last.starts_with(|c: char| c.is_ascii_digit()))
        .then(|| last.to_string())
    };
    let e = evidence.trim();
    if e.starts_with('@') {
        let Some(args) = first_param(e) else {
            return Vec::new();
        };
        let args = args.trim();
        if let Some(list) = args
            .strip_prefix('[')
            .and_then(|a| a.strip_suffix(']'))
            .or_else(|| args.strip_prefix('(').and_then(|a| a.strip_suffix(')')))
        {
            return list.split(',').filter_map(ident).collect();
        }
        if args.contains('=') {
            return Vec::new();
        }
        return ident(args).into_iter().collect();
    }
    head.rsplit_once('.')
        .and_then(|(recv, _)| ident(recv))
        .into_iter()
        .collect()
}

/// The event type a handler takes: a class literal in its marker
/// (`@EventListener(Shipped.class)`, `classes = [Shipped::class]`,
/// `typeof(Shipped)`), the first generic argument of its base
/// (`INotificationHandler<Shipped>`), else its first parameter's type
/// (`Shipped e`, `e: Shipped`). Last segment, generics dropped.
fn event_type(evidence: &str, head: &str, sig: &str) -> Option<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '.';
    let last = |t: &str| {
        let t = t.trim();
        let t = t.split('<').next().unwrap_or(t).trim_end_matches('?');
        let l = t.rsplit('.').next().unwrap_or(t).trim();
        (l.starts_with(|c: char| c.is_ascii_uppercase())
            && l.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| l.to_string())
    };
    let e = evidence.trim();
    if e.starts_with(['@', '[']) {
        for lit in [".class", "::class"] {
            if let Some(i) = e.find(lit) {
                let t: String = e[..i]
                    .chars()
                    .rev()
                    .take_while(|c| word(*c))
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                if let Some(t) = last(&t) {
                    return Some(t);
                }
            }
        }
        if let Some(i) = e.find("typeof(") {
            let t: String = e[i + 7..].chars().take_while(|c| word(*c)).collect();
            if let Some(t) = last(&t) {
                return Some(t);
            }
        }
    }
    if let Some(open) = head.find('<') {
        let args = &head[open + 1..];
        let first = args.split([',', '>']).next().unwrap_or("");
        return last(first);
    }
    let p = first_param(sig)?;
    // Kotlin `e: Shipped`.
    if let Some((_, t)) = p.split_once(':') {
        return last(t);
    }
    // Java / C# `@Valid final Shipped e`.
    let words: Vec<&str> = p
        .split_whitespace()
        .filter(|w| !w.starts_with('@') && !matches!(*w, "final" | "in" | "ref"))
        .collect();
    if words.len() < 2 {
        return None;
    }
    last(words[words.len() - 2])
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
    for (e, server) in entries.iter().flat_map(|e| {
        CHANNEL_SERVERS
            .iter()
            .filter(|s| s.rules.contains(&e.framework.as_str()))
            .map(move |s| (e, s))
    }) {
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
        let recv = head
            .rsplit_once('.')
            .map_or("", |(r, _)| r.rsplit('.').next().unwrap_or(r));
        if let Some((name_space, name_key)) = server.name_key {
            for (name, how) in
                name_keys(name_key, e, graph, head, &by_file, server.key_match)
            {
                if !name.is_empty() {
                    served
                        .entry((server.protocol, name_space))
                        .or_default()
                        .push(Serve {
                            key: Cow::Owned(name),
                            id: e.target,
                            how,
                            file: e.file,
                            recv,
                        });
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
        served
            .entry((server.protocol, space))
            .or_default()
            .push(Serve {
                key: Cow::Borrowed(key),
                id: e.target,
                how: server.key_match,
                file: e.file,
                recv,
            });
    }
    for (f, protocol, space, key, id, how) in served_by_refs(graph, facts) {
        served.entry((protocol, space)).or_default().push(Serve {
            key: Cow::Owned(key),
            id,
            how,
            file: f.file,
            recv: "",
        });
    }
    let rpcs = grpc_served(graph, facts, entries);

    let mut spans: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    // Real callables only: entry and exit nodes carry the handler's name.
    for c in graph
        .callables
        .values()
        .filter(|c| !c.qualified_name.starts_with('<'))
    {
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
    // STOMP application destination prefixes the tree configures, and
    // Phoenix socket topic routes (`channel "room:*", RoomChannel`).
    let mut prefixes: Vec<String> = Vec::new();
    let mut topic_routes: Vec<(&str, &str)> = Vec::new();
    for f in facts {
        for v in &f.view_refs {
            if v.kind == CALL_KIND
                && field(&v.detail, "space") == Some(STOMP_PREFIX_SPACE)
            {
                prefixes.push(v.name.clone());
            } else if v.kind == cgg_lang::channels::TOPIC_KIND
                && let Some(m) = field(&v.detail, "module")
            {
                topic_routes.push((v.name.as_str(), m));
            }
        }
    }
    prefixes.sort();
    prefixes.dedup();
    // For receiver-scoped protocols: the in-tree files each file
    // imports by relative path.
    let mut file_imports: Option<BTreeMap<FileId, BTreeSet<FileId>>> = None;
    // For kernel launches: each file's own callables by simple name.
    let mut file_defs: Option<BTreeMap<(FileId, &str), Vec<CallableId>>> = None;
    // Functions that launch one of their parameters, `(name, slot)`: a
    // call through one (`via=`) launches the kernel it passes there.
    let launchers: BTreeSet<(&str, &str)> = facts
        .iter()
        .flat_map(|f| f.view_refs.iter())
        .filter(|v| v.kind == cgg_lang::bridges::gpu::LAUNCHER_KIND)
        .filter_map(|v| Some((v.name.as_str(), field(&v.detail, "slot")?)))
        .collect();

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
            if let Some(via) = field(&v.detail, "via")
                && !launchers.contains(&(via, field(&v.detail, "slot").unwrap_or("")))
            {
                continue;
            }
            let mut handlers: Vec<CallableId> = if protocol == cgg_lang::grpc::PROTOCOL {
                grpc_handlers(&rpcs, &v.name)
            } else {
                Vec::new()
            };
            let scoped = CHANNEL_RECEIVER_SCOPED.contains(&protocol);
            if scoped && file_imports.is_none() {
                file_imports = Some(relative_imports(facts));
            }
            let recv = field(&v.detail, "recv").unwrap_or("");
            let recv_last = recv.rsplit('.').next().unwrap_or(recv);
            // An emit reaches an `on` through the same emitter: the same
            // receiver name (never `this`/`self`, which differ by
            // class), the same file, or files one imports the other of.
            let is_test = |file: FileId| {
                graph
                    .files
                    .get(&file)
                    .is_some_and(|x| x.test_role.is_some())
            };
            let host_event = EMITTER_HOST_EVENTS.contains(&v.name.as_str());
            // A test's double lives in its own test case: the emitting
            // callable's span.
            let emitter_span = if host_event && is_test(f.file) {
                innermost(f.file, v.site_byte)
                    .and_then(|id| graph.callables.get(&id))
                    .map(|c| (c.start_byte, c.end_byte))
            } else {
                None
            };
            let same_emitter = |s: &Serve<'_>| {
                // A host object's event (`close`, `exit`) emitted here is
                // a wrapper's or a test double's: the same object only.
                if host_event {
                    let inside = emitter_span.is_none_or(|(a, b)| {
                        graph
                            .callables
                            .get(&s.id)
                            .is_some_and(|c| a <= c.start_byte && c.start_byte < b)
                    });
                    return s.file == f.file && recv_last == s.recv && inside;
                }
                // In one file: the same receiver, or a class emitting on
                // `this` and an `on` through its instance.
                if s.file == f.file {
                    return recv_last == s.recv
                        || matches!(recv_last, "this" | "self")
                        || matches!(s.recv, "this" | "self" | "");
                }
                let imports = || {
                    file_imports.as_ref().is_some_and(|m| {
                        m.get(&f.file).is_some_and(|s2| s2.contains(&s.file))
                            || m.get(&s.file).is_some_and(|s2| s2.contains(&f.file))
                    })
                };
                // Two tests build their own emitters: a shared name is
                // no shared object.
                if is_test(f.file) && is_test(s.file) {
                    return imports();
                }
                if !recv_last.is_empty()
                    && recv_last == s.recv
                    && !matches!(recv_last, "this" | "self")
                {
                    return true;
                }
                imports()
            };
            // The key, then (a queue producer's) the constant it was
            // read through (`alt=$TOPIC`).
            let alts = v.detail.lines().filter_map(|l| l.strip_prefix("alt="));
            for key in std::iter::once(v.name.as_str()).chain(alts) {
                let matched: Vec<&Serve<'_>> = served
                    .get(&(protocol, space))
                    .into_iter()
                    .flatten()
                    .filter(|s| key_matches(space, s.how, &s.key, key, &prefixes))
                    .collect();
                // A wildcard key (`*#m`) stands in only where no server
                // serves the key exactly.
                let exact = |s: &Serve<'_>| s.how != KeyMatch::Wildcard || s.key == key;
                let any_exact = matched.iter().any(|s| exact(s));
                handlers.extend(
                    matched
                        .into_iter()
                        .filter(|s| !any_exact || exact(s))
                        .filter(|s| !scoped || same_emitter(s))
                        // A listener a test registers listens during that
                        // test: only its own file reaches it.
                        .filter(|s| {
                            !CHANNEL_IN_PROCESS.contains(&protocol)
                                || s.file == f.file
                                || !is_test(s.file)
                        })
                        .map(|s| s.id),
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
                    .map(|s| s.id)
                    .collect();
            }
            // Go names a function of its own package bare and another
            // package's through the package: an activity or workflow is
            // the function of that name in the caller's directory, or in
            // the directory the qualifier names (`acts.Greet` through a
            // variable is a method of the caller's package).
            // (Not a Lambda or Durable Functions name: that is a deployed
            // function, not a Go function of the caller's package.)
            if space == "function"
                && f.language == "go"
                && !matches!(protocol, "aws-lambda" | "durable-functions")
            {
                // Inside the tree: a root-level file's package is the
                // root's own directory, however the root was written.
                let dir_of = |file: FileId| {
                    let p = by_file
                        .get(&file)
                        .map(|f| f.path_in_tree().replace('\\', "/"))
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
            if CHANNEL_IN_PROCESS.contains(&protocol) && handlers.len() > 1 {
                let file_of = |id: &CallableId| graph.callables.get(id).map(|c| c.file);
                // A test declaring its own handler for the event uses
                // its own event type.
                if is_test(f.file)
                    && handlers.iter().any(|id| file_of(id) == Some(f.file))
                {
                    handlers.retain(|id| file_of(id) == Some(f.file));
                }
                // Copies of one handler class (samples, vendored trees)
                // narrow to the nearest; distinct listeners all stay.
                let path_of = |id: &CallableId| {
                    file_of(id)
                        .and_then(|file| by_file.get(&file))
                        .map(|x| x.path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default()
                };
                let here = by_file
                    .get(&f.file)
                    .map(|x| x.path.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let owner_name = |id: &CallableId| {
                    graph.callables.get(id).map_or(String::new(), |c| {
                        let o = owner_of(&c.qualified_name);
                        let last = o.rsplit(['.', ':']).next().unwrap_or(o);
                        if last.is_empty() || is_minted_closure(c) {
                            // No class to be a copy of: its own group.
                            format!("{:?}", c.id)
                        } else {
                            format!("{last}::{}", c.simple_name)
                        }
                    })
                };
                let mut best: BTreeMap<String, usize> = BTreeMap::new();
                for id in &handlers {
                    let n = shared_dirs(&here, &path_of(id));
                    let e = best.entry(owner_name(id)).or_insert(0);
                    *e = (*e).max(n);
                }
                handlers.retain(|id| {
                    best.get(&owner_name(id)) == Some(&shared_dirs(&here, &path_of(id)))
                });
            }
            // A Phoenix push on a topic the socket routes reaches only
            // the channel module routed for it.
            if protocol == "phoenix-channel"
                && let Some(topic) = field(&v.detail, "topic").filter(|t| !t.is_empty())
            {
                let modules: Vec<&str> = topic_routes
                    .iter()
                    .filter(|(pat, _)| match pat.strip_suffix('*') {
                        Some(p) => topic.starts_with(p),
                        None => *pat == topic,
                    })
                    .map(|(_, m)| *m)
                    .collect();
                if !modules.is_empty() {
                    handlers.retain(|id| {
                        graph.callables.get(id).is_some_and(|c| {
                            let owner = owner_of(&c.qualified_name);
                            modules.iter().any(|m| {
                                owner == *m
                                    || owner.ends_with(&format!(".{m}"))
                                    || m.ends_with(&format!(".{owner}"))
                            })
                        })
                    });
                }
            }
            // A push on a computed topic: the event names the channel only
            // when one module handles it.
            if protocol == "phoenix-channel"
                && field(&v.detail, "topic").is_none_or(str::is_empty)
            {
                let owner = |id: &CallableId| {
                    graph
                        .callables
                        .get(id)
                        .map_or("", |c| owner_of(&c.qualified_name))
                };
                let modules: BTreeSet<&str> = handlers.iter().map(owner).collect();
                if modules.len() > 1 {
                    continue;
                }
            }
            // A LiveView binding reaches the view or component it is
            // rendered by: one in its own file, else the module a
            // template is rendered by (its `import`), else, when the
            // tree has several, the nearest.
            if protocol == "liveview" && handlers.len() > 1 {
                let file_of = |id: &CallableId| graph.callables.get(id).map(|c| c.file);
                let here: Vec<CallableId> = handlers
                    .iter()
                    .filter(|id| file_of(id) == Some(f.file))
                    .copied()
                    .collect();
                let imported: Vec<CallableId> = handlers
                    .iter()
                    .filter(|id| {
                        graph.callables.get(*id).is_some_and(|c| {
                            let owner = owner_of(&c.qualified_name);
                            f.imports.iter().any(|i| i.path == owner)
                        })
                    })
                    .copied()
                    .collect();
                if !here.is_empty() {
                    handlers = here;
                } else if !imported.is_empty() {
                    handlers = imported;
                } else if field(&v.detail, "scope") == Some("template") {
                    let path_of = |file: FileId| {
                        by_file
                            .get(&file)
                            .map(|f| f.path.to_string_lossy().replace('\\', "/"))
                            .unwrap_or_default()
                    };
                    let here = path_of(f.file);
                    // A component under `live/goal_settings/` belongs to
                    // the view `live/goal_settings.ex`.
                    let parent: Vec<CallableId> = handlers
                        .iter()
                        .filter(|id| {
                            file_of(id).is_some_and(|file| {
                                let p = path_of(file);
                                let stem =
                                    p.rsplit_once('.').map_or(p.as_str(), |(s, _)| s);
                                here.starts_with(&format!("{stem}/"))
                            })
                        })
                        .copied()
                        .collect();
                    if !parent.is_empty() {
                        handlers = parent;
                    } else {
                        let near = |id: &CallableId| {
                            file_of(id)
                                .map_or(0, |file| shared_dirs(&here, &path_of(file)))
                        };
                        let best = handlers.iter().map(near).max().unwrap_or(0);
                        handlers.retain(|id| near(id) == best);
                    }
                }
            }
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
                            .map(|f| f.path_in_tree().replace('\\', "/"))
                            .unwrap_or_default();
                        trailing_dirs(import, &path)
                    })
                };
                let best = handlers.iter().map(score).max().unwrap_or(0);
                if best > 0 {
                    handlers.retain(|id| score(id) == best);
                }
            }
            // A shader path several copies end with (an example's
            // `particle.comp` in more than one sample) is the one nearest
            // the loader.
            if protocol == cgg_lang::bridges::shaders::PROTOCOL && handlers.len() > 1 {
                let path_of = |id: &CallableId| {
                    graph
                        .callables
                        .get(id)
                        .and_then(|c| by_file.get(&c.file))
                        .map(|x| x.path.to_string_lossy().replace('\\', "/"))
                        .unwrap_or_default()
                };
                let here = f.path.to_string_lossy().replace('\\', "/");
                let near = |id: &CallableId| shared_dirs(&here, &path_of(id));
                let best = handlers.iter().map(near).max().unwrap_or(0);
                handlers.retain(|id| near(id) == best);
            }
            // A kernel launch names a function visible where it is
            // written: one the launching file defines itself (that no rule
            // made a kernel entry) hides every same-named kernel elsewhere.
            if protocol == cgg_lang::bridges::gpu::PROTOCOL {
                let defs = file_defs.get_or_insert_with(|| {
                    let mut m: BTreeMap<(FileId, &str), Vec<CallableId>> =
                        BTreeMap::new();
                    for c in graph.callables.values().filter(|c| !c.synthetic) {
                        m.entry((c.file, c.simple_name.as_str()))
                            .or_default()
                            .push(c.id);
                    }
                    m
                });
                if defs
                    .get(&(f.file, v.name.as_str()))
                    .is_some_and(|ids| ids.iter().any(|id| !handlers.contains(id)))
                {
                    handlers.clear();
                }
                // A module loaded by name is built from a source beside
                // its loader.
                if field(&v.detail, "scope") == Some("dir") {
                    let dir_of = |file: FileId| {
                        by_file
                            .get(&file)
                            .map(|x| x.path.to_string_lossy().replace('\\', "/"))
                            .and_then(|p| {
                                p.rsplit_once('/').map(|(d, _)| format!("{d}/"))
                            })
                            .unwrap_or_default()
                    };
                    let here = dir_of(f.file);
                    handlers.retain(|id| {
                        graph
                            .callables
                            .get(id)
                            .is_some_and(|c| dir_of(c.file).starts_with(&here))
                    });
                }
            }
            // A call through the handler's own name (`f.delay()`,
            // `Job.perform_async`) follows the language's scoping, which
            // cgg approximates as the copies nearest the caller.
            if handlers.len() > 1
                && (protocol == cgg_lang::grpc::PROTOCOL
                    || CHANNEL_SERVERS.iter().any(|sv| {
                        sv.protocol == protocol
                            && sv.name_key.is_some_and(|(n, k)| {
                                n == space
                                    && matches!(
                                        k,
                                        NameKey::Function
                                            | NameKey::Owner
                                            | NameKey::FunctionAndOwner
                                    )
                            })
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
                        uncertain: None,
                        removed: false,
                    });
                }
            }
        }
    }
    out
}

/// For each file, the in-tree files it imports by a relative path
/// (`./bus`, `../events/index.js`): the path joined to the importer's
/// directory, compared without extension, a directory standing for its
/// `index` file.
fn relative_imports(facts: &[FileFacts]) -> BTreeMap<FileId, BTreeSet<FileId>> {
    let norm = |p: &str| -> String {
        let mut parts: Vec<&str> = Vec::new();
        for seg in p.split('/') {
            match seg {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                s => parts.push(s),
            }
        }
        parts.join("/")
    };
    let strip_ext = |p: &str| -> String {
        for ext in [".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"] {
            if let Some(s) = p.strip_suffix(ext) {
                return s.to_string();
            }
        }
        p.to_string()
    };
    let mut by_key: BTreeMap<String, FileId> = BTreeMap::new();
    for f in facts {
        let p = norm(&f.path.to_string_lossy().replace('\\', "/"));
        let k = strip_ext(&p);
        if let Some(dir) = k.strip_suffix("/index") {
            by_key.entry(dir.to_string()).or_insert(f.file);
        }
        by_key.insert(k, f.file);
    }
    let mut out: BTreeMap<FileId, BTreeSet<FileId>> = BTreeMap::new();
    for f in facts {
        let path = f.path.to_string_lossy().replace('\\', "/");
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        for i in &f.imports {
            let ip = i.path.trim_matches(['"', '\'']);
            if !ip.starts_with("./") && !ip.starts_with("../") {
                continue;
            }
            let k = strip_ext(&norm(&format!("{dir}/{ip}")));
            if let Some(id) = by_key.get(&k) {
                out.entry(f.file).or_default().insert(*id);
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
                    list.push(Serve {
                        key: Cow::Borrowed(key),
                        id: *h,
                        how: queue_key_match(protocol),
                        file: graph.callables.get(h).map_or(f.file, |c| c.file),
                        recv: "",
                    });
                }
            }
        }
    }
}

/// Queue consumers that are entries too: a `channel-serve` view ref the
/// collector marked `framework=` (`rules::QUEUE_ENTRY_CONSUMERS`: NestJS
/// `@Processor("q")` members) is an entry of that rule on each handler it
/// names in its own file, routed by each queue key, whether or not any
/// producer of the tree adds to the queue.
pub fn queue_entries(graph: &Graph, facts: &[FileFacts]) -> Vec<FrameworkEntry> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(CallableId, String)> = BTreeSet::new();
    for f in facts {
        let marked: Vec<&cgg_core::facts::ViewRef> = f
            .view_refs
            .iter()
            .filter(|v| v.kind == SERVE_KIND && field(&v.detail, "framework").is_some())
            .collect();
        if marked.is_empty() {
            continue;
        }
        let own: Vec<&cgg_core::graph::CallableNode> = graph
            .callables
            .values()
            .filter(|c| c.file == f.file && !c.synthetic)
            .collect();
        for v in marked {
            let Some(framework) = field(&v.detail, "framework") else {
                continue;
            };
            let kind = field(&v.detail, "kind")
                .and_then(TrustKind::parse)
                .unwrap_or(TrustKind::Queue);
            let handlers: Vec<&cgg_core::graph::CallableNode> = if let Some(name) =
                field(&v.detail, "handler")
            {
                own.iter()
                    .copied()
                    .filter(|c| c.simple_name == name)
                    .collect()
            } else if let Some((s, e)) = field(&v.detail, "handler_span")
                .and_then(|r| r.split_once(':'))
                .and_then(|(s, e)| Some((s.parse::<u32>().ok()?, e.parse::<u32>().ok()?)))
            {
                own.iter()
                    .copied()
                    .filter(|c| c.start_byte >= s && c.end_byte <= e)
                    .max_by_key(|c| {
                        (c.end_byte - c.start_byte, std::cmp::Reverse(c.start_byte))
                    })
                    .into_iter()
                    .collect()
            } else {
                Vec::new()
            };
            let keys: Vec<&str> = v
                .detail
                .lines()
                .filter_map(|l| l.strip_prefix("key="))
                .filter(|k| !k.starts_with('\u{1}'))
                .collect();
            // A constant read to its value is routed by the value alone.
            let literal = keys.iter().any(|k| !k.starts_with('$'));
            for c in handlers {
                for key in keys.iter().filter(|k| !(literal && k.starts_with('$'))) {
                    // A constant's name (`$QUEUE_X`) reads as written.
                    let key = key.trim_start_matches('$');
                    if !seen.insert((c.id, key.to_string())) {
                        continue;
                    }
                    out.push(FrameworkEntry {
                        framework: framework.to_string(),
                        kind,
                        shape: EntryShape::Attribute,
                        route: key.to_string(),
                        target: c.id,
                        target_name: c.qualified_name.clone(),
                        evidence: format!(
                            "{} consumer {} line {}",
                            field(&v.detail, "protocol").unwrap_or(""),
                            f.path.to_string_lossy().replace('\\', "/"),
                            v.site_line
                        ),
                        file: c.file,
                        site_line: c.start_line,
                        node: true,
                    });
                }
            }
        }
    }
    out
}

/// The handlers bridge view refs name (`cgg_lang::channels::BRIDGE_SERVE_KIND`),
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
                .filter(|v| v.kind == BRIDGE_SERVE_KIND)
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

/// `(file, protocol, space, key, handler, how keys match)` of every
/// bridge serve ref.
fn served_by_refs<'a>(
    graph: &Graph,
    facts: &'a [FileFacts],
) -> Vec<(
    &'a FileFacts,
    &'a str,
    &'a str,
    String,
    CallableId,
    KeyMatch,
)> {
    serve_targets(graph, facts)
        .into_iter()
        .filter_map(|(f, v, id, key)| {
            let protocol = field(&v.detail, "protocol")?;
            let space = field(&v.detail, "space")?;
            let how = match field(&v.detail, "match") {
                Some("wildcard") => KeyMatch::Wildcard,
                Some("path") => KeyMatch::FilePath,
                _ => KeyMatch::Exact,
            };
            Some((f, protocol, space, key, id, how))
        })
        .collect()
}

/// Framework entries of the bridge serve refs carrying `framework=`:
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

/// Whether `c` is a closure cgg minted for a registration
/// (`handler_at_<line>`, or an options-object handler named by its key
/// path), which names no class of its own.
pub(crate) fn is_minted_closure(c: &cgg_core::graph::CallableNode) -> bool {
    c.simple_name.starts_with("handler_at_")
        || (c.synthetic && c.kind == cgg_core::graph::CallableKind::Closure)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn km(space: &str, how: KeyMatch, server: &str, client: &str) -> bool {
        key_matches(space, how, server, client, &[])
    }

    #[test]
    fn nats_subjects() {
        assert!(subject_matches("orders.*", "orders.created"));
        assert!(!subject_matches("orders.*", "orders.created.late"));
        assert!(!subject_matches("orders.*", "orders"));
        assert!(subject_matches("billing.>", "billing.invoice.paid"));
        assert!(!subject_matches("billing.>", "billing"));
        assert!(!subject_matches("orders.created", "orders.created"));
        assert!(km(
            "subject",
            KeyMatch::SubjectWildcard,
            "orders.created",
            "orders.created"
        ));
    }

    #[test]
    fn stomp_destinations_and_event_keys() {
        let app = vec!["/app".to_string()];
        let dp = KeyMatch::DestinationPrefix;
        assert!(key_matches("destination", dp, "/chat", "/app/chat", &app));
        assert!(key_matches("destination", dp, "chat", "/app/chat", &app));
        assert!(!key_matches(
            "destination",
            dp,
            "/chat",
            "/topic/chat",
            &app
        ));
        assert!(key_matches("destination", dp, "/chat", "/ws/chat", &[]));
        assert!(!key_matches("destination", dp, "/chat", "/a/b/chat", &[]));
        assert!(km("event", KeyMatch::Exact, "A.Room#new_msg", "#new_msg"));
        assert!(!km("event", KeyMatch::Exact, "A.Room#new_msg", "#msg"));
        assert!(km(
            "action",
            KeyMatch::ScopeSuffix,
            "Admin::ChatChannel#speak",
            "ChatChannel#speak"
        ));
        assert_eq!(
            owner_of("AppWeb.RoomChannel::handle_in"),
            "AppWeb.RoomChannel"
        );
    }

    #[test]
    fn server_keys_from_signatures_and_markers() {
        assert_eq!(
            first_string_param("handle_in(\"new_msg\", %{\"b\" => b}, socket) do")
                .as_deref(),
            Some("new_msg")
        );
        assert_eq!(first_string_param("join(\"room:\" <> id, _p, s) do"), None);
        assert_eq!(
            marker_args("@receiver([a, signals.b], sender=X)", "receiver"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            marker_args("@receiver(order_placed)", "receiver"),
            vec!["order_placed".to_string()]
        );
        assert_eq!(
            marker_args("registered by `sigs.paid.connect`", "sigs.paid.connect"),
            vec!["paid".to_string()]
        );
        assert_eq!(
            event_type(
                "@EventListener(classes = Shipped.class)",
                "EventListener",
                "on()"
            )
            .as_deref(),
            Some("Shipped")
        );
        assert_eq!(
            event_type(
                "@EventListener",
                "EventListener",
                "onPlaced(final a.OrderPlaced e)"
            )
            .as_deref(),
            Some("OrderPlaced")
        );
        assert_eq!(
            event_type("@EventListener", "EventListener", "mail(e: OrderPlaced)")
                .as_deref(),
            Some("OrderPlaced")
        );
        assert_eq!(
            event_type(
                "declares `INotificationHandler<Shipped>`",
                "INotificationHandler<Shipped>",
                "Handle(Shipped n, CancellationToken ct)"
            )
            .as_deref(),
            Some("Shipped")
        );
    }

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
        assert!(km(
            "resource",
            KeyMatch::Exact,
            "data://config",
            "data://config"
        ));
        assert!(!km("tool", KeyMatch::Exact, "a{b}", "axb"));
        assert!(km(
            "task",
            KeyMatch::DottedSuffix,
            "tasks.add",
            "proj.tasks.add"
        ));
        assert!(!km(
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
        assert!(km(
            "job",
            KeyMatch::ScopeSuffix,
            "Mailers::WelcomeJob",
            "WelcomeJob"
        ));
        assert!(!km("job", KeyMatch::ScopeSuffix, "A::Job", "B::Job"));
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
