//! Client calls of client ↔ server protocols (MCP, …), recorded as
//! `channel-call` view refs for `cgg_resolve::frameworks::channels`.
//!
//! Which calls count is the table `cgg_core::frameworks::rules::CHANNEL_CLIENTS`:
//! per language and protocol, the import evidence a file must carry and the
//! client verbs (`call_tool`, `callTool`, `CallToolAsync`, …) with the key
//! space each calls into. The key is read from the call: a `name`/`id`/`uri`
//! keyword, option key or labelled argument; else the first string
//! argument; else the first string inside a constructor, struct literal or
//! builder argument (`new CallToolRequest("x", …)`,
//! `CallToolRequestParam { name: "x".into(), … }`); else, for a variable
//! argument, a `v.….Name = "x"` assignment or `v := T{Name: "x"}` in the
//! same function (mcp-go's `req.Params.Name = "x"`). A call whose key is
//! computed records nothing.
//!
//! A side channel like every view ref: no call resolver reads it.

use cgg_core::FileFacts;
use cgg_core::facts::{ImportRecord, ViewRef};
use cgg_core::frameworks::rules::{CHANNEL_CLIENTS, ChannelClient, ChannelKeyArg};
use regex::bytes::RegexSet;
use std::collections::HashMap;
use std::sync::LazyLock;
use tree_sitter::Node;

use crate::plugins::registrar;

/// `ViewRef::kind` of a client call.
pub const CALL_KIND: &str = "channel-call";

/// `ViewRef::kind` of a server key a collector read off the source (a
/// React Native module's `Module.method`, a Flutter handler's
/// `channel#method`) rather than a framework entry's route: `name` is the
/// key, `detail` its `protocol=` and `space=`, and the handler is the
/// innermost callable holding `site_byte`, or, with `target=`, the
/// callable whose qualified name ends in that path (`lang=` its
/// language). With `framework=` (and `kind=`, a trust-kind slug) the
/// linker also makes the handler an entry of that framework. Distinct
/// from a queue consumer's `cgg_lang::queues::SERVE_KIND`, whose detail
/// names its handler differently.
pub const BRIDGE_SERVE_KIND: &str = "channel-bridge-serve";

/// Per language, the receivers written in the calls of the client tables
/// that need no import evidence (`ipcRenderer.invoke`), as one set of
/// literal searches: `clients_for` asks which of them a file mentions in
/// one pass rather than a byte-window scan per receiver.
static RECEIVER_SETS: LazyLock<HashMap<&'static str, (RegexSet, Vec<&'static str>)>> =
    LazyLock::new(|| {
        let mut by_lang: HashMap<&'static str, Vec<&'static str>> = HashMap::new();
        for c in CHANNEL_CLIENTS.iter().filter(|c| c.detect.is_empty()) {
            for (v, _) in c.calls {
                if let Some((recv, _)) = v.rsplit_once('.') {
                    let recvs = by_lang.entry(c.language).or_default();
                    if !recvs.contains(&recv) {
                        recvs.push(recv);
                    }
                }
            }
        }
        by_lang
            .into_iter()
            .map(|(lang, recvs)| {
                let set = RegexSet::new(recvs.iter().map(|r| regex::escape(r))).unwrap();
                (lang, (set, recvs))
            })
            .collect()
    });

/// The protocols' client tables that apply to a file of `language`
/// carrying `imports`, with source `src`: one of the table's import
/// prefixes, or — for a table with none, whose every call names its
/// receiver — one of those receivers in the text.
pub fn clients_for(
    language: &str,
    imports: &[ImportRecord],
    src: &[u8],
) -> Vec<&'static ChannelClient> {
    // The receivers of `language`'s evidence-free tables the file
    // mentions, found in one pass over the file.
    let mentioned: Vec<&str> = RECEIVER_SETS
        .get(language)
        .map(|(set, recvs)| set.matches(src).into_iter().map(|i| recvs[i]).collect())
        .unwrap_or_default();
    let matched = CHANNEL_CLIENTS
        .iter()
        .enumerate()
        .filter(|(_, c)| c.language == language)
        .filter(|(_, c)| {
            if c.detect.is_empty() {
                // Bare verbs with no evidence (Celery `delay`): the key
                // itself must name a handler the tree declares.
                c.calls.iter().any(|(v, _)| match v.rsplit_once('.') {
                    Some((recv, _)) => mentioned.contains(&recv),
                    None => true,
                })
            } else {
                matched_prefix(c, imports) > 0
            }
        })
        .collect::<Vec<(usize, &'static ChannelClient)>>();
    // Of one protocol's tables, only the most specific import applies: a
    // `Microsoft.AspNetCore.SignalR.Client` file is a client, not a hub,
    // though it also carries the hub's prefix.
    let best = |protocol: &str| {
        matched
            .iter()
            .filter(|(_, c)| c.protocol == protocol)
            .map(|(_, c)| matched_prefix(c, imports))
            .max()
            .unwrap_or(0)
    };
    // Last, after the most specific tables are chosen: a table none of
    // whose verbs the file writes matches no call of it.
    matched
        .iter()
        .filter(|(_, c)| matched_prefix(c, imports) == best(c.protocol))
        .filter(|(i, _)| VERB_NAMES[*i].as_ref().is_some_and(|v| v.is_match(src)))
        .map(|(_, c)| *c)
        .collect()
}

/// Per client table (in `CHANNEL_CLIENTS` order), the names its verbs
/// end in (`invoke` of `ipcRenderer.invoke`, `X` of `new X`): a call
/// matches the table only through a verb read from the file's text.
static VERB_NAMES: LazyLock<Vec<Option<regex::bytes::Regex>>> = LazyLock::new(|| {
    CHANNEL_CLIENTS
        .iter()
        .map(|c| {
            let names: Vec<String> = c
                .calls
                .iter()
                .map(|(v, _)| {
                    let v = v.strip_prefix("new ").unwrap_or(v);
                    regex::escape(v.rsplit('.').next().unwrap_or(v))
                })
                .collect();
            (!names.is_empty())
                .then(|| regex::bytes::Regex::new(&names.join("|")).unwrap())
        })
        .collect()
});

/// The length of the longest import prefix of `c` the file carries.
fn matched_prefix(c: &ChannelClient, imports: &[ImportRecord]) -> usize {
    c.detect
        .iter()
        .filter(|p| imports.iter().any(|i| import_has_prefix(&i.path, p)))
        .map(|p| p.len())
        .max()
        .unwrap_or(0)
}

/// `path` is `prefix` or continues it at a segment boundary.
pub fn import_has_prefix(path: &str, prefix: &str) -> bool {
    let path = path.trim().trim_start_matches('\\');
    match path.strip_prefix(prefix) {
        Some("") => true,
        Some(rest) => rest.starts_with(['.', '/', ':', '\\']),
        None => false,
    }
}

/// Record every client call of `clients` in the file.
pub fn collect(
    tree: &tree_sitter::Tree,
    src: &[u8],
    clients: &[&'static ChannelClient],
    facts: &mut FileFacts,
) {
    if clients.is_empty() {
        return;
    }
    let mut out = Vec::new();
    let whole = std::str::from_utf8(src).ok();
    let calls = crate::KindTable::new(&tree.language(), is_call_kind);
    let constructions = crate::KindTable::new(&tree.language(), is_construction_kind);
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        let constructed;
        let verb = if calls.has(node) {
            verb_in(node, src, whole)
        } else if constructions.has(node) {
            constructed = construction_verb(node, src);
            constructed.as_deref()
        } else {
            None
        };
        if let Some(verb) = verb {
            for c in clients {
                if let Some((_, space)) = c.calls.iter().find(|(v, _)| {
                    match v.rsplit_once('.') {
                        // `ipcRenderer.invoke`: the verb, written through a
                        // receiver path ending in the named receiver.
                        Some((recv, name)) => {
                            name == verb
                                && callee_path(node, src).is_some_and(|p| {
                                    p.strip_suffix(*v).is_some_and(|head| {
                                        head.is_empty() || head.ends_with('.')
                                    })
                                })
                                && !recv.is_empty()
                        }
                        None => *v == verb,
                    }
                }) {
                    // The receiver path the verb is called through
                    // (`this.bus` of `this.bus.emit`), empty when bare.
                    let recv = callee_path(node, src)
                        .and_then(|p| {
                            p.strip_suffix(verb)
                                .and_then(|h| h.strip_suffix('.'))
                                .map(str::to_string)
                        })
                        .unwrap_or_default();
                    // An emitter's `emit` is a method: never a bare
                    // function, nor Vue's `this.$emit`.
                    if c.protocol == "event-emitter"
                        && (recv.is_empty()
                            || recv.ends_with('$')
                            || recv.contains(['(', ')', '[', '"', '\'', '`']))
                    {
                        break;
                    }
                    let key = match c.key {
                        ChannelKeyArg::FirstString => first_arg_nameof(node, src)
                            .or_else(|| registrar::string_arg_of(node, src))
                            .or_else(|| constant_key(node, src))
                            .unwrap_or_default(),
                        ChannelKeyArg::NameOrFirstString => key_of(node, src),
                        ChannelKeyArg::Receiver => {
                            receiver_key(node, src, verb).unwrap_or_default()
                        }
                        ChannelKeyArg::Field(field) => {
                            field_key(node, src, field).unwrap_or_default()
                        }
                        ChannelKeyArg::OwnerMember => {
                            owner_member_key(node, src, verb).unwrap_or_default()
                        }
                        ChannelKeyArg::Keyed(k) => registrar::arguments_of(node)
                            .and_then(|a| registrar::keyed_in(a, src, 0, &[k]))
                            .or_else(|| registrar::string_arg_of(node, src))
                            .or_else(|| constant_key(node, src))
                            .unwrap_or_default(),
                        ChannelKeyArg::ArgType => arg_type(node, src).unwrap_or_default(),
                    };
                    if valid_key(&key) {
                        out.push(ViewRef {
                            kind: CALL_KIND.into(),
                            name: key,
                            site_line: node.start_position().row as u32 + 1,
                            site_byte: node.start_byte() as u32,
                            detail: format!(
                                "protocol={}\nspace={space}\ncall={verb}\nrecv={recv}",
                                c.protocol
                            ),
                        });
                    }
                    break;
                }
            }
        }
        crate::push_named_children(&mut stack, node, &mut cursor);
    }
    facts.view_refs.extend(out);
}

/// `new X` of a construction (`new InvokeCommand({…})`), matched by
/// client tables writing the verb that way.
fn construction_verb(node: Node, src: &[u8]) -> Option<String> {
    let ty = match node.kind() {
        "new_expression" => node.child_by_field_name("constructor")?,
        "object_creation_expression" => node.child_by_field_name("type")?,
        _ => return None,
    };
    let t = std::str::from_utf8(&src[ty.byte_range()]).ok()?;
    let t = t.split('<').next().unwrap_or(t).trim();
    let last = t.rsplit(['.', ':']).next()?;
    (!last.is_empty()).then(|| format!("new {last}"))
}

/// `ViewRef::kind` of a Phoenix socket's topic route (`channel
/// "room:*", AppWeb.RoomChannel`): the pattern, `module=` in the detail.
pub const TOPIC_KIND: &str = "channel-topic";

/// Whether a JS/TS file may hold a subscription-scoped client call
/// ([`collect_realtime`]).
pub fn realtime_applies(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"subscriptions.create")
        || has(b".perform(")
        || has(b".channel(")
        || has(b"pushEvent")
}

/// A subscription a JS client opens: an ActionCable
/// `consumer.subscriptions.create({ channel: "ChatChannel" }, …)` or a
/// Phoenix `socket.channel("room:lobby", …)`.
struct Subscription {
    range: std::ops::Range<usize>,
    /// The channel class (ActionCable) or topic (Phoenix).
    name: String,
    /// The variable or field it is stored in, last segment.
    bound: Option<String>,
}

/// Client calls that name their server only through a subscription the
/// same file opens, recorded as `channel-call` view refs:
///
/// - ActionCable: `subscription.perform("speak")` is key
///   `ChatChannel#speak`, the channel being the subscription whose
///   `create` call holds the `perform`, or that is stored in the
///   receiver's name, or the file's only one; else (a subscription
///   handed in from elsewhere) `#speak`.
/// - Phoenix channels: `channel.push("new_msg")` on a variable bound to a
///   `socket.channel("room:lobby")` of the file is key `#new_msg` with
///   `topic=room:lobby` in the detail. Any other `push` is not read.
/// - LiveView hooks: `this.pushEvent("inc")` / `pushEventTo(el, "inc")`
///   is key `#inc`.
pub fn collect_realtime(tree: &tree_sitter::Tree, src: &[u8], facts: &mut FileFacts) {
    let mut calls = Vec::new();
    let call_kinds = crate::KindTable::new(&tree.language(), is_call_kind);
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if call_kinds.has(node) {
            calls.push(node);
        }
        crate::push_named_children(&mut stack, node, &mut cursor);
    }
    let mut cables = Vec::new();
    let mut topics = Vec::new();
    for &c in &calls {
        let Some(path) = callee_path(c, src) else {
            continue;
        };
        if path.ends_with("subscriptions.create") {
            let name = registrar::arguments_of(c)
                .and_then(|a| registrar::keyed_in(a, src, 0, &["channel"]))
                .or_else(|| registrar::string_arg_of(c, src));
            if let Some(name) = name.filter(|n| valid_key(n)) {
                cables.push(Subscription {
                    range: c.byte_range(),
                    name,
                    bound: bound_name(c, src),
                });
            }
        } else if path.ends_with(".channel") {
            // A computed topic (`socket.channel(topic, {})`) is recorded
            // empty: which channel it joins is unknown.
            topics.push(Subscription {
                range: c.byte_range(),
                name: registrar::string_arg_of(c, src)
                    .filter(|t| valid_key(t))
                    .unwrap_or_default(),
                bound: bound_name(c, src),
            });
        }
    }
    let mut out = Vec::new();
    for &c in &calls {
        let Some(verb) = verb_of(c, src) else {
            continue;
        };
        let path = callee_path(c, src).unwrap_or_default();
        let recv = path
            .strip_suffix(verb)
            .and_then(|h| h.strip_suffix('.'))
            .unwrap_or("");
        let recv_last = recv.rsplit('.').next().unwrap_or("");
        let (protocol, key, topic) = match verb {
            "perform" if !recv.is_empty() => {
                let Some(action) = registrar::string_arg_of(c, src) else {
                    continue;
                };
                let at = c.start_byte();
                let channel = cables
                    .iter()
                    .filter(|s| s.range.start <= at && at < s.range.end)
                    .min_by_key(|s| s.range.len())
                    .or_else(|| {
                        let named: Vec<_> = cables
                            .iter()
                            .filter(|s| s.bound.as_deref() == Some(recv_last))
                            .collect();
                        (named.len() == 1).then(|| named[0])
                    })
                    .or_else(|| (cables.len() == 1).then(|| &cables[0]))
                    .map_or("", |s| s.name.as_str());
                ("actioncable", format!("{channel}#{action}"), None)
            }
            // `subscription.send(data)` reaches the channel's `receive`.
            "send" if !recv.is_empty() => {
                let at = c.start_byte();
                let Some(sub) = cables
                    .iter()
                    .find(|s| s.bound.as_deref() == Some(recv_last))
                    .or_else(|| {
                        cables
                            .iter()
                            .filter(|s| {
                                recv == "this" && s.range.start <= at && at < s.range.end
                            })
                            .min_by_key(|s| s.range.len())
                    })
                else {
                    continue;
                };
                ("actioncable", format!("{}#receive", sub.name), None)
            }
            "push" if !recv.is_empty() => {
                let Some(sub) = topics
                    .iter()
                    .find(|s| s.bound.as_deref() == Some(recv_last))
                else {
                    continue;
                };
                let Some(event) = registrar::string_arg_of(c, src) else {
                    continue;
                };
                (
                    "phoenix-channel",
                    format!("#{event}"),
                    Some(sub.name.as_str()),
                )
            }
            "pushEvent" | "pushEventTo" => {
                let nth = usize::from(verb == "pushEventTo");
                let Some(event) = nth_string_arg(c, src, nth) else {
                    continue;
                };
                ("liveview", format!("#{event}"), None)
            }
            _ => continue,
        };
        if key.len() < 2 || !valid_key(&key) {
            continue;
        }
        let mut detail = format!("protocol={protocol}\nspace=event\ncall={verb}");
        if protocol == "actioncable" {
            detail = format!("protocol={protocol}\nspace=action\ncall={verb}");
        }
        if let Some(t) = topic {
            detail.push_str(&format!("\ntopic={t}"));
        }
        out.push(ViewRef {
            kind: CALL_KIND.into(),
            name: key,
            site_line: c.start_position().row as u32 + 1,
            site_byte: c.start_byte() as u32,
            detail,
        });
    }
    facts.view_refs.extend(out);
}

/// The `n`th string-literal argument of `call` (0-based), counting
/// arguments, not only strings.
fn nth_string_arg(call: Node, src: &[u8], n: usize) -> Option<String> {
    let args = registrar::arguments_of(call)?;
    let mut cursor = args.walk();
    let arg = args.named_children(&mut cursor).nth(n)?;
    registrar::string_within(arg, src)
}

/// The variable or field a call's value is stored in, last segment:
/// `const chat = …`, `this.channel = …`, `{ chat: … }`.
fn bound_name(call: Node, src: &[u8]) -> Option<String> {
    let mut n = call;
    // `await x`, `(x)`, `x as T`, `x!`.
    while let Some(p) = n.parent() {
        if matches!(
            p.kind(),
            "await_expression"
                | "parenthesized_expression"
                | "as_expression"
                | "satisfies_expression"
                | "non_null_expression"
        ) {
            n = p;
        } else {
            break;
        }
    }
    let p = n.parent()?;
    let target = match p.kind() {
        "variable_declarator" => p.child_by_field_name("name")?,
        "assignment_expression" => p.child_by_field_name("left")?,
        "pair"
        | "public_field_definition"
        | "field_definition"
        | "property_signature" => p
            .child_by_field_name("key")
            .or_else(|| p.child_by_field_name("name"))?,
        _ => return None,
    };
    let text = target.utf8_text(src).ok()?;
    let last = text.rsplit('.').next()?.trim();
    (!last.is_empty()
        && last
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$'))
    .then(|| last.to_string())
}

/// `phx-*` attributes whose value names a LiveView event.
const PHX_EVENT_ATTRS: &[&str] = &[
    "click",
    "click-away",
    "capture-click",
    "submit",
    "change",
    "blur",
    "focus",
    "keydown",
    "keyup",
    "window-keydown",
    "window-keyup",
    "window-blur",
    "window-focus",
    "viewport-top",
    "viewport-bottom",
    "auto-recover",
];

/// Whether an Elixir file or template may hold LiveView bindings.
pub fn phx_bindings_apply(src: &[u8]) -> bool {
    let has = |n: &[u8]| src.windows(n.len()).any(|w| w == n);
    has(b"phx-") || has(b"JS.push(")
}

/// LiveView events a template sends (`phx-click="inc"`, `phx-submit`,
/// …, `JS.push("inc")`), read from the template's own text `raw` (a
/// `.heex` file, or the `~H` sigils of an `.ex` file), recorded as
/// `channel-call` view refs keyed `#inc` at the matching line of
/// `converted`, the text the grammar parsed (line for line).
pub fn collect_phx_bindings(raw: &[u8], converted: &[u8], facts: &mut FileFacts) {
    let Ok(text) = std::str::from_utf8(raw) else {
        return;
    };
    let same = raw.len() == converted.len();
    let mut line_starts = vec![0usize];
    line_starts.extend(
        converted
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i + 1),
    );
    let mut out = Vec::new();
    let mut push = |at: usize, event: &str, how: &str| {
        if !valid_key(event)
            || !event
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':' | '.' | '/'))
        {
            return;
        }
        let line = text[..at].matches('\n').count();
        let byte = if same {
            at
        } else {
            line_starts.get(line).copied().unwrap_or(0)
        };
        out.push(ViewRef {
            kind: CALL_KIND.into(),
            name: format!("#{event}"),
            site_line: line as u32 + 1,
            site_byte: byte as u32,
            detail: format!("protocol=liveview\nspace=event\ncall={how}\nscope=template"),
        });
    };
    let mut from = 0;
    while let Some(i) = text[from..].find("phx-").map(|i| i + from) {
        from = i + 4;
        if text[..i]
            .chars()
            .next_back()
            // `[phx-click="x"]` is a test's CSS selector, not a binding.
            .is_some_and(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '['))
        {
            continue;
        }
        let rest = &text[from..];
        let name_len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .unwrap_or(rest.len());
        let attr = &rest[..name_len];
        if !PHX_EVENT_ATTRS.contains(&attr) {
            continue;
        }
        let after = rest[name_len..].trim_start();
        let Some(v) = after.strip_prefix('=').map(str::trim_start) else {
            continue;
        };
        let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        let Some(end) = v[1..].find(q) else { continue };
        push(i, &v[1..1 + end], &format!("phx-{attr}"));
    }
    let mut from = 0;
    while let Some(i) = text[from..].find("JS.push(").map(|i| i + from) {
        from = i + 8;
        let v = text[from..].trim_start();
        let Some(q) = v.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        let Some(end) = v[1..].find(q) else { continue };
        push(i, &v[1..1 + end], "JS.push");
    }
    facts.view_refs.extend(out);
}

/// A Phoenix socket's topic routes, `channel "room:*", AppWeb.RoomChannel`,
/// recorded as [`TOPIC_KIND`] view refs.
pub fn collect_phoenix_topics(src: &[u8], facts: &mut FileFacts) {
    let Ok(text) = std::str::from_utf8(src) else {
        return;
    };
    if !text.contains("Phoenix.Socket") {
        return;
    }
    let mut at = 0;
    for (n, line) in text.split('\n').enumerate() {
        let start = at;
        at += line.len() + 1;
        let Some(rest) = line.trim_start().strip_prefix("channel") else {
            continue;
        };
        let rest = rest.trim_start_matches(['(', ' ']);
        let Some(r) = rest.strip_prefix('"') else {
            continue;
        };
        let Some(end) = r.find('"') else { continue };
        let pattern = &r[..end];
        let Some(m) = r[end + 1..].trim_start().strip_prefix(',') else {
            continue;
        };
        let module: String = m
            .trim_start()
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
            .collect();
        if pattern.is_empty() || !module.starts_with(|c: char| c.is_ascii_uppercase()) {
            continue;
        }
        facts.view_refs.push(ViewRef {
            kind: TOPIC_KIND.into(),
            name: pattern.to_string(),
            site_line: n as u32 + 1,
            site_byte: start as u32,
            detail: format!("protocol=phoenix-channel\nmodule={module}"),
        });
    }
}

pub(crate) fn is_call(node: Node) -> bool {
    is_call_kind(node.kind())
}

/// [`is_call`] by kind name, for a [`crate::KindTable`].
pub(crate) fn is_call_kind(k: &str) -> bool {
    (k.contains("call") && k != "call_suffix")
        || k == "method_invocation"
        || k == "invocation_expression"
}

/// The kinds [`construction_verb`] reads.
fn is_construction_kind(k: &str) -> bool {
    k == "new_expression" || k == "object_creation_expression"
}

/// The called method or function's own name: the trailing identifier of
/// the callee as written (`client.call_tool` → `call_tool`).
pub(crate) fn verb_of<'s>(call: Node, src: &'s [u8]) -> Option<&'s str> {
    verb_in(call, src, None)
}

/// `src[range]` as text. `whole` is the file already validated as UTF-8
/// (once, by the caller): a range not on character boundaries is `None`,
/// exactly as validating the slice itself would be, without revisiting
/// its bytes. A call chain's callee holds every inner call's arguments,
/// so validating each callee alone is quadratic in the chain.
pub(crate) fn slice_text<'s>(
    src: &'s [u8],
    whole: Option<&'s str>,
    range: std::ops::Range<usize>,
) -> Option<&'s str> {
    match whole {
        Some(w) => w.get(range),
        None => std::str::from_utf8(&src[range]).ok(),
    }
}

/// [`verb_of`] reading the callee through [`slice_text`].
pub(crate) fn verb_in<'s>(
    call: Node,
    src: &'s [u8],
    whole: Option<&'s str>,
) -> Option<&'s str> {
    let callee = registrar::callee_of(call)?;
    let text = slice_text(src, whole, callee.byte_range())?.trim_end();
    let text = text.split('<').next().unwrap_or(text).trim_end();
    let start = text
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map(|(i, _)| i)?;
    let verb = &text[start..];
    (!verb.is_empty()).then_some(verb)
}

/// The callee as a dotted path, whitespace dropped and `?.`, `->`, `::`
/// read as `.` (`window.electron?.ipcRenderer.invoke`,
/// `this->client->CallTool`). Java and PHP keep the receiver in an
/// `object` field beside the name.
pub(crate) fn callee_path(call: Node, src: &[u8]) -> Option<String> {
    callee_path_with(call, src, &["?.", "->", "::"])
}

/// [`callee_path`] reading only the separators in `seps` as `.`.
fn callee_path_with(call: Node, src: &[u8], seps: &[&str]) -> Option<String> {
    let text = |n: Node| {
        std::str::from_utf8(&src[n.byte_range()])
            .ok()
            .map(str::to_string)
    };
    let raw = match (
        call.child_by_field_name("object")
            .or_else(|| call.child_by_field_name("receiver")),
        call.child_by_field_name("name")
            .or_else(|| call.child_by_field_name("method")),
    ) {
        (Some(o), Some(n)) if call.child_by_field_name("function").is_none() => {
            format!("{}.{}", text(o)?, text(n)?)
        }
        _ => text(registrar::callee_of(call)?)?,
    };
    let mut p: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    for sep in seps {
        p = p.replace(sep, ".");
    }
    Some(p)
}

/// The receiver `verb` is called on, last plain segment: calls along
/// the path (`.set(wait: 1)`) are skipped, a `::` path is kept whole.
fn receiver_key(call: Node, src: &[u8], verb: &str) -> Option<String> {
    // `::` stays: `ActivityPub::DeliveryWorker` is one constant.
    let path = callee_path_with(call, src, &["?.", "->"])?;
    let recv = path.strip_suffix(verb)?.strip_suffix('.')?;
    let seg = recv
        .split('.')
        .rev()
        .find(|s| !s.contains(['(', ')', '[', ']']) && !s.is_empty())?;
    let seg = seg.trim_start_matches("::");
    (seg.chars()
        .all(|c| c.is_alphanumeric() || c == '_' || c == ':')
        && !matches!(seg, "self" | "this" | "cls"))
    .then(|| seg.to_string())
}

/// The type of `call`'s first argument, last segment: a construction
/// (`new Shipped(…)`, `new Shipped { … }`, Kotlin `Shipped(…)`), or a
/// variable declared with a type (`Shipped e`, `e: Shipped`) or assigned
/// a construction earlier in the function (`var e = new Shipped(…)`).
fn arg_type(call: Node, src: &[u8]) -> Option<String> {
    let args = registrar::arguments_of(call)?;
    let mut cursor = args.walk();
    let mut first = args.named_children(&mut cursor).next()?;
    // C#'s `argument`, Kotlin's `value_argument` wrap the expression.
    while matches!(first.kind(), "argument" | "value_argument")
        && first.named_child_count() >= 1
    {
        first = first.named_child(first.named_child_count() as u32 - 1)?;
    }
    let text = std::str::from_utf8(&src[first.byte_range()]).ok()?.trim();
    if let Some(t) = constructed_type(text) {
        return Some(t);
    }
    let var = text;
    if var.is_empty() || !var.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let mut scope = call.parent()?;
    while !(scope.kind().contains("function")
        || scope.kind().contains("method")
        || scope.kind().contains("constructor")
        || scope.kind() == "lambda")
    {
        scope = scope.parent()?;
    }
    let body = std::str::from_utf8(&src[scope.start_byte()..call.start_byte()]).ok()?;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = None;
    let mut from = 0;
    while let Some(i) = body[from..].find(var).map(|i| i + from) {
        from = i + var.len();
        if body[..i].chars().next_back().is_some_and(word)
            || body[from..].chars().next().is_some_and(word)
        {
            continue;
        }
        let before = body[..i].trim_end();
        let after = body[from..].trim_start();
        // `var e = new Shipped(…)` / `val e = Shipped(…)`.
        if let Some(rhs) = after.strip_prefix('=').filter(|r| !r.starts_with('='))
            && let Some(t) = constructed_type(rhs.split([';', '\n']).next().unwrap_or(""))
        {
            found = Some(t);
            continue;
        }
        // Kotlin `e: Shipped`.
        if let Some(rest) = after.strip_prefix(':') {
            let t: String = rest.trim_start().chars().take_while(|c| word(*c)).collect();
            if t.starts_with(|c: char| c.is_ascii_uppercase()) {
                found = Some(t);
            }
            continue;
        }
        // Java / C# `Shipped e`.
        if after.starts_with(['=', ';', ',', ')']) {
            let t: String = before
                .chars()
                .rev()
                .take_while(|c| word(*c) || *c == '.')
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let t = t.rsplit('.').next().unwrap_or("");
            if t.starts_with(|c: char| c.is_ascii_uppercase()) && t != "var" {
                found = Some(t.to_string());
            }
        }
    }
    found
}

/// `new a.Shipped<T>(…)` / `new Shipped { … }` / `Shipped(…)` →
/// `Shipped`: a capitalized type, generics dropped.
fn constructed_type(text: &str) -> Option<String> {
    let t = text.trim();
    let t = t.strip_prefix("new ").map(str::trim_start).unwrap_or(t);
    let end = t.find(['(', '{', '<']).unwrap_or(t.len());
    let path = t[..end].trim();
    if end == t.len()
        || path.is_empty()
        || !path
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
    {
        return None;
    }
    let last = path.rsplit('.').next()?;
    last.starts_with(|c: char| c.is_ascii_uppercase())
        .then(|| last.to_string())
}

fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 256 && !key.contains('\n')
}

/// Node kinds a key may sit inside: argument wrappers, options objects,
/// constructors, struct literals and builder calls.
const KEY_CONTAINERS: &[&str] = &[
    "argument",
    "arguments",
    "argument_list",
    "value_argument",
    "value_arguments",
    "keyword_argument",
    "pair",
    "object",
    "dictionary",
    "hash",
    "object_creation_expression",
    "new_expression",
    "struct_expression",
    "field_initializer_list",
    "field_initializer",
    "composite_literal",
    "literal_value",
    "literal_element",
    "keyed_element",
    "unary_expression",
    "reference_expression",
    "call",
    "call_expression",
    "method_invocation",
    "invocation_expression",
    "field_expression",
    "member_access_expression",
    "navigation_expression",
    "call_suffix",
];

/// The key of a call whose first argument names a string constant the
/// file declares (`const NotificationEvent = "Notification"`, `public
/// const string Ev = "Ev";`, an enum member `Ev = "ev"`): the constant's
/// value, when every declaration of that name in the file agrees.
fn constant_key(call: Node, src: &[u8]) -> Option<String> {
    let args = registrar::arguments_of(call)?;
    let mut cursor = args.walk();
    let mut first = args.named_children(&mut cursor).next()?;
    // C#'s `argument` wraps the expression.
    if first.kind() == "argument" && first.named_child_count() == 1 {
        first = first.named_child(0)?;
    }
    let text = std::str::from_utf8(&src[first.byte_range()]).ok()?.trim();
    if let Some(name) = nameof_target(text) {
        return Some(name.to_string());
    }
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '$')
        || text.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let name = text.rsplit('.').next()?;
    string_constant(std::str::from_utf8(src).ok()?, name)
}

/// The method a first argument `nameof(m)` names (C#'s
/// `CallActivityAsync(nameof(SayHello), "x")`), ahead of any string
/// argument after it.
fn first_arg_nameof(call: Node, src: &[u8]) -> Option<String> {
    let args = registrar::arguments_of(call)?;
    let mut cursor = args.walk();
    let first = args.named_children(&mut cursor).next()?;
    let t = std::str::from_utf8(&src[first.byte_range()]).ok()?.trim();
    nameof_target(t).map(str::to_string)
}

/// `m` of a C# `nameof(m)` / `nameof(T.m)`.
fn nameof_target(text: &str) -> Option<&str> {
    let inner = text.strip_prefix("nameof")?.trim_start();
    let inner = inner.strip_prefix('(')?.strip_suffix(')')?.trim();
    let last = inner.rsplit('.').next()?.trim();
    (!last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some(last)
}

/// The statement holding `call`: the outermost expression around it
/// below the enclosing block.
fn statement_of(call: Node) -> Node {
    let mut cur = call;
    for _ in 0..10 {
        let Some(p) = cur.parent() else { break };
        let k = p.kind();
        if k.contains("block")
            || k.contains("body")
            || matches!(
                k,
                "program" | "module" | "source_file" | "compilation_unit" | "statements"
            )
        {
            break;
        }
        cur = p;
        if k.ends_with("statement") || k.ends_with("declaration") {
            break;
        }
    }
    cur
}

/// The function, method or closure holding `node`.
fn function_of(node: Node) -> Option<Node> {
    let mut scope = node.parent()?;
    while !(scope.kind().contains("function")
        || scope.kind().contains("method")
        || scope.kind() == "func_literal"
        || scope.kind() == "lambda")
    {
        scope = scope.parent()?;
    }
    Some(scope)
}

/// The values `text` gives the field `field` (see `ChannelKeyArg::Field`),
/// in order: `Field: "x"`, `field="x"`, `'Field' => 'x'`, `.field("x")`,
/// `withField("x")`, `Field: aws.String("x")`, `Field = CONST`.
fn field_values(text: &str, field: &str, file: &str) -> Vec<String> {
    let bytes = text.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if !word(bytes[i]) || (i > 0 && word(bytes[i - 1])) {
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() && word(bytes[i]) {
            i += 1;
        }
        let ident = &text[start..i];
        let norm: String = ident
            .chars()
            .filter(|c| *c != '_')
            .flat_map(char::to_lowercase)
            .collect();
        let norm = norm.strip_prefix("with").unwrap_or(&norm);
        if norm != field {
            continue;
        }
        let rest = text[i..].trim_start_matches(['"', '\'']).trim_start();
        let Some(r) = ["=>", ":", "=", "("]
            .iter()
            .find_map(|sep| rest.strip_prefix(sep))
        else {
            continue;
        };
        if r.starts_with(['=', ':']) {
            continue;
        }
        let mut r = r.trim_start();
        for wrap in ["aws.String(", "String(", "Some(", "&"] {
            if let Some(x) = r.strip_prefix(wrap) {
                r = x.trim_start();
            }
        }
        if let Some(v) = quoted(r) {
            if !v.contains(['$', '{', '}', '%']) {
                out.push(v);
            }
            continue;
        }
        let id: String = r
            .chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
            .collect();
        let id = id.rsplit('.').next().unwrap_or("");
        if !id.is_empty()
            && !id.starts_with(|c: char| c.is_ascii_digit())
            && let Some(v) = string_constant(file, id)
        {
            out.push(v);
        }
    }
    out
}

/// The function an ARN or qualified name names: `x` of
/// `arn:aws:lambda:us-east-1:1:function:x:live` or `x:live`.
fn lambda_name(v: &str) -> String {
    let v = v.trim();
    let v = match v.find(":function:") {
        Some(i) => &v[i + ":function:".len()..],
        None => v,
    };
    v.split(':').next().unwrap_or(v).to_string()
}

/// The key of a `ChannelKeyArg::Field` call.
fn field_key(call: Node, src: &[u8], field: &str) -> Option<String> {
    let file = std::str::from_utf8(src).ok()?;
    let stmt = statement_of(call);
    let here = &file[stmt.byte_range()];
    if let Some(v) = field_values(here, field, file).into_iter().next() {
        return Some(lambda_name(&v));
    }
    let scope = function_of(call)?;
    let before = file.get(scope.start_byte()..stmt.start_byte())?;
    let mut vals = field_values(before, field, file);
    vals.sort();
    vals.dedup();
    (vals.len() == 1).then(|| lambda_name(&vals[0]))
}

/// The name of the class declaring `node`, innermost first.
pub(crate) fn enclosing_class(node: Node, src: &[u8]) -> Option<String> {
    let mut cur = node.parent()?;
    loop {
        let k = cur.kind();
        if (k.contains("class") || k.contains("struct") || k == "object_declaration")
            && !k.contains("body")
            && let Some(n) = cur.child_by_field_name("name")
        {
            return Some(std::str::from_utf8(&src[n.byte_range()]).ok()?.to_string());
        }
        cur = cur.parent()?;
    }
}

/// The key of a `ChannelKeyArg::OwnerMember` call.
fn owner_member_key(call: Node, src: &[u8], verb: &str) -> Option<String> {
    let args = registrar::arguments_of(call)?;
    let mut cursor = args.walk();
    let mut found: Option<(Option<String>, String)> = None;
    for arg in args.named_children(&mut cursor) {
        let a = if arg.kind() == "argument" && arg.named_child_count() == 1 {
            arg.named_child(0)?
        } else {
            arg
        };
        let t = std::str::from_utf8(&src[a.byte_range()]).ok()?.trim();
        if t.starts_with(['"', '\'', '@', '$'])
            && let Some(s) = registrar::string_within(a, src)
        {
            found = Some((None, s));
            break;
        }
        if let Some(n) = nameof_target(t) {
            found = Some((None, n.to_string()));
            break;
        }
        let segs: Vec<&str> = t.split('.').map(str::trim).collect();
        if segs.len() >= 2
            && let Some(i) = segs.iter().position(|s| *s == "MethodName")
            && i + 2 == segs.len()
        {
            let owner = (i > 0).then(|| segs[i - 1].to_string());
            found = Some((owner, segs[i + 1].to_string()));
            break;
        }
    }
    let (owner, name) = found?;
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let owner = match owner {
        Some(o) => o,
        None => {
            let path = callee_path(call, src).unwrap_or_default();
            let recv = path.strip_suffix(verb).unwrap_or("").trim_end_matches('.');
            if recv.is_empty() || recv == "this" || recv == "self" {
                enclosing_class(call, src).unwrap_or_else(|| "*".into())
            } else {
                "*".into()
            }
        }
    };
    Some(format!("{owner}.{name}"))
}

/// The string every `name = "…"` / `name: T = "…"` declaration in `text`
/// assigns, if they agree.
pub(crate) fn string_constant(text: &str, name: &str) -> Option<String> {
    if name.is_empty() {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut found: Option<String> = None;
    let mut from = 0;
    while let Some(i) = text[from..].find(name).map(|i| i + from) {
        from = i + name.len();
        if text[..i].chars().next_back().is_some_and(word)
            || text[from..].chars().next().is_some_and(word)
        {
            continue;
        }
        let mut rest = text[from..].trim_start_matches([' ', '\t']);
        // Go's `Users string = "/users"`.
        if let Some(r) = rest.strip_prefix("string ") {
            rest = r.trim_start_matches([' ', '\t']);
        }
        if let Some(r) = rest.strip_prefix(':') {
            // A type annotation, to the `=` on the same line.
            let line = r.split('\n').next().unwrap_or("");
            let Some(eq) = line.find('=') else { continue };
            rest = &r[eq..];
        }
        let Some(r) = rest.strip_prefix('=') else {
            continue;
        };
        if r.starts_with(['=', '>']) {
            continue;
        }
        let r = r.trim_start_matches([' ', '\t']);
        let Some(q) = r.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) else {
            continue;
        };
        let body = &r[1..];
        let Some(end) = body.find(q) else { continue };
        let value = &body[..end];
        if value.contains(['\n', '\\']) || (q == '`' && value.contains("${")) {
            continue;
        }
        match &found {
            Some(v) if v != value => return None,
            _ => found = Some(value.to_string()),
        }
    }
    found
}

/// The string the member `key` of the object literal `object` is set to
/// (`const ROUTES = { users: "/users" }`), when every such literal in
/// `text` agrees. Members of nested objects do not count.
pub(crate) fn object_constant(text: &str, object: &str, key: &str) -> Option<String> {
    if object.is_empty() {
        return None;
    }
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut found: Option<String> = None;
    let mut from = 0;
    while let Some(i) = text[from..].find(object).map(|i| i + from) {
        from = i + object.len();
        if text[..i].chars().next_back().is_some_and(word) {
            continue;
        }
        let rest = text[from..].trim_start();
        // A type annotation, to the `=` on the same line.
        let rest = match rest.strip_prefix(':') {
            Some(r) => match r.lines().next().and_then(|l| l.find('=')) {
                Some(eq) => &r[eq..],
                None => continue,
            },
            None => rest,
        };
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let rest = rest.strip_prefix("Object.freeze(").unwrap_or(rest);
        let Some(body) = rest.trim_start().strip_prefix('{') else {
            continue;
        };
        let mut depth = 0usize;
        // Whether a member name may start here, and the name just read.
        let mut start = true;
        let mut chars = body.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '{' | '[' | '(' => depth += 1,
                '}' | ']' | ')' if depth == 0 => break,
                '}' | ']' | ')' => depth -= 1,
                ',' => start = true,
                '/' if body[at..].starts_with("//") => {
                    while chars.next_if(|(_, c)| *c != '\n').is_some() {}
                }
                '"' | '\'' | '`' => {
                    let Some(end) = body[at + 1..].find(c) else {
                        break;
                    };
                    let end = at + 1 + end;
                    while chars.next_if(|(j, _)| *j <= end).is_some() {}
                    if depth == 0 && start && &body[at + 1..end] == key {
                        found = member_value(&body[end + 1..], found)?;
                    }
                    start = false;
                }
                c if word(c) => {
                    let mut end = at + c.len_utf8();
                    while let Some((j, c)) = chars.next_if(|(_, c)| word(*c)) {
                        end = j + c.len_utf8();
                    }
                    if depth == 0 && start && &body[at..end] == key {
                        found = member_value(&body[end..], found)?;
                    }
                    start = false;
                }
                _ => {}
            }
        }
    }
    found
}

/// The string literal after a member's `:`, folded into what other
/// literals said: `None` when it disagrees or is no plain string.
#[allow(clippy::option_option)]
fn member_value(rest: &str, found: Option<String>) -> Option<Option<String>> {
    let v = rest.trim_start().strip_prefix(':')?.trim_start();
    let q = v.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let value = &v[1..][..v[1..].find(q)?];
    if value.contains(['\n', '\\']) || (q == '`' && value.contains("${")) {
        return None;
    }
    found
        .is_none_or(|f| f == value)
        .then(|| Some(value.to_string()))
}

fn key_of(call: Node, src: &[u8]) -> String {
    let name = registrar::name_arg_of(call, src);
    if !name.is_empty() {
        return name;
    }
    if let Some(s) = registrar::string_arg_of(call, src) {
        return s;
    }
    let Some(args) = registrar::arguments_of(call) else {
        return String::new();
    };
    let mut cursor = args.walk();
    let list: Vec<Node> = args.named_children(&mut cursor).collect();
    for arg in &list {
        if let Some(s) = nested_key(*arg, src, 0) {
            return s;
        }
    }
    for arg in &list {
        let var = if arg.kind() == "identifier" {
            Some(*arg)
        } else if arg.named_child_count() == 1 {
            arg.named_child(0).filter(|n| n.kind() == "identifier")
        } else {
            None
        };
        if let Some(v) = var
            && let Ok(name) = v.utf8_text(src)
            && let Some(s) = key_through_variable(call, name, src)
        {
            return s;
        }
    }
    constant_key(call, src).unwrap_or_default()
}

fn nested_key(node: Node, src: &[u8], depth: u8) -> Option<String> {
    // A Rust `T { name: "x".into() }` is six levels down.
    if depth > 6 {
        return None;
    }
    if let Some(s) = registrar::string_within(node, src) {
        return Some(s);
    }
    if !KEY_CONTAINERS.contains(&node.kind()) {
        return None;
    }
    if let Some(s) = registrar::keyed_name_in(node, src, 0) {
        return Some(s);
    }
    let mut cursor = node.walk();
    let kids: Vec<Node> = node.named_children(&mut cursor).collect();
    kids.into_iter().find_map(|k| nested_key(k, src, depth + 1))
}

/// `v.Params.Name = "x"`, `v.name = "x"` or `v := T{Name: "x"}` /
/// `v = T(name="x")` written in the function holding `call`, before it.
fn key_through_variable(call: Node, var: &str, src: &[u8]) -> Option<String> {
    let mut scope = call.parent()?;
    while !(scope.kind().contains("function")
        || scope.kind().contains("method")
        || scope.kind() == "func_literal"
        || scope.kind() == "lambda")
    {
        scope = scope.parent()?;
    }
    let body = std::str::from_utf8(&src[scope.start_byte()..call.start_byte()]).ok()?;
    let mut found = None;
    for line in body.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix(var) else {
            continue;
        };
        if rest.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
            continue;
        }
        // `v.….name = "x"`
        if let Some(eq) = rest.find('=') {
            let lhs = rest[..eq].trim_end_matches([':', ' ']);
            let rhs = rest[eq + 1..].trim();
            let last = lhs.rsplit('.').next().unwrap_or("");
            if lhs.starts_with('.') && last.eq_ignore_ascii_case("name") {
                if let Some(s) = quoted(rhs) {
                    found = Some(s);
                }
                continue;
            }
            // `v := T{Name: "x"}` / `v = T(name="x")`
            if lhs.is_empty() || lhs.trim().is_empty() {
                if let Some(s) = keyed_in_text(rhs) {
                    found = Some(s);
                }
            }
        }
    }
    found
}

fn quoted(s: &str) -> Option<String> {
    let s = s.trim_start();
    let q = s.chars().next().filter(|c| matches!(c, '"' | '\'' | '`'))?;
    let inner = &s[1..];
    let end = inner.find(q)?;
    let v = &inner[..end];
    (!v.is_empty()).then(|| v.to_string())
}

/// `Name: "x"` / `name="x"` / `name: "x"` inside an initializer's text.
fn keyed_in_text(s: &str) -> Option<String> {
    let lower = s.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find("name") {
        let at = from + i;
        from = at + 4;
        if at > 0
            && lower[..at]
                .chars()
                .last()
                .is_some_and(|c| c.is_alphanumeric() || c == '_')
        {
            continue;
        }
        let rest = s[at + 4..].trim_start();
        let rest = rest
            .strip_prefix(':')
            .or_else(|| rest.strip_prefix('='))
            .map(str::trim_start);
        if let Some(r) = rest
            && let Some(v) = quoted(r)
        {
            return Some(v);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evidence_free_tables_need_their_receiver_written() {
        let electron = |src: &[u8]| {
            clients_for("javascript", &[], src)
                .iter()
                .any(|c| c.protocol == "electron-ipc")
        };
        assert!(electron(b"window.electron.ipcRenderer.invoke('x')"));
        assert!(!electron(b"window.electron.invoke('x')"));
        assert!(!electron(b"window.electron.IPCRENDERER.invoke('x')"));
        // The receiver alone is not enough: no verb of the table written.
        assert!(!electron(b"const r = window.electron.ipcRenderer;"));
    }

    #[test]
    fn tables_apply_only_where_a_verb_is_written() {
        let emitter = |src: &[u8]| {
            clients_for("typescript", &[], src)
                .iter()
                .any(|c| c.protocol == "event-emitter")
        };
        assert!(emitter(b"bus.emit('x')"));
        assert!(!emitter(b"bus.on('x', f)"));
    }

    #[test]
    fn import_prefix_is_segment_wise() {
        assert!(import_has_prefix("mcp", "mcp"));
        assert!(import_has_prefix("mcp.client.session", "mcp"));
        assert!(import_has_prefix(
            "@modelcontextprotocol/sdk/client/index.js",
            "@modelcontextprotocol/sdk"
        ));
        assert!(!import_has_prefix("mcpx", "mcp"));
    }

    #[test]
    fn keyed_text_reads_go_and_python_initializers() {
        assert_eq!(
            keyed_in_text(r#"mcp.CallToolParams{Name: "add"}"#).as_deref(),
            Some("add")
        );
        assert_eq!(
            keyed_in_text(r#"Req(name="x", tool_name="y")"#).as_deref(),
            Some("x")
        );
        assert_eq!(keyed_in_text(r#"T{ToolName: "y"}"#), None);
    }

    #[test]
    fn string_constants() {
        let cs = "public const string NotificationEvent = \"Notification\";";
        assert_eq!(
            string_constant(cs, "NotificationEvent").as_deref(),
            Some("Notification")
        );
        let ts = "export const EV: string = 'ev';\nenum M { Ev = \"x\" }";
        assert_eq!(string_constant(ts, "EV").as_deref(), Some("ev"));
        assert_eq!(string_constant(ts, "Ev").as_deref(), Some("x"));
        assert_eq!(string_constant("a = 'x'; a = 'y';", "a"), None);
        assert_eq!(string_constant("if (a == 'x') {}", "a"), None);
        assert_eq!(string_constant("ab = 'x'", "a"), None);
        let go = "const (\n\tUsers string = \"/u\"\n)";
        assert_eq!(string_constant(go, "Users").as_deref(), Some("/u"));
        let js =
            "const R: Map = { a: '/a', // b: '/no'\n  in: { b: '/deep' }, 'b': \"/b\" };";
        assert_eq!(object_constant(js, "R", "a").as_deref(), Some("/a"));
        assert_eq!(object_constant(js, "R", "b").as_deref(), Some("/b"));
        assert_eq!(object_constant(js, "R", "c"), None);
        let two = "x.R = { a: '/a' }; const R = { a: '/z' };";
        assert_eq!(object_constant(two, "R", "a"), None);
        // `.a` names no object.
        assert_eq!(object_constant(two, "", "a"), None);
        assert_eq!(string_constant(two, ""), None);
    }
}
