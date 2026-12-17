//! Message-queue producers and consumers, recorded as view refs for
//! `cgg_resolve::frameworks::channels`.
//!
//! Which calls count is the table `cgg_core::frameworks::rules::QUEUE_APIS`:
//! per language and library (Kafka, RabbitMQ/AMQP, JMS, SQS, BullMQ,
//! NATS, Temporal, RQ), the import evidence a file must carry and the
//! producer and consumer calls, annotations and struct literals with
//! where each keeps its key. A producer is a `channel-call` view ref like
//! any client call; a consumer is a `channel-serve` view ref naming its
//! keys and its handler:
//!
//! * `handler=<name>`: a function passed by name (`consume("q", onMsg)`),
//!   bound by the linker to that callable of the file, else the nearest
//!   of that name;
//! * `handler_span=<start>:<end>`: an inline closure, the annotated
//!   declaration or a marked member: the outermost callable inside it;
//! * neither: the callable holding the call (a poll loop's `subscribe`).
//!
//! A key is a string, each string of a list, a string inside a
//! constructor or call around it (`new ProducerRecord<>("t", v)`,
//! `"t".into()`), or a constant: the value the file assigns it when it
//! does, and also `$NAME`, so a producer and a consumer that both name
//! one constant meet even when it is declared in a third file. Only
//! constant-shaped names (`ORDERS_TOPIC`, `Topics.Orders`) are read that
//! way; a variable names nothing. Placeholders (`${kafka.topic}`) and
//! interpolated strings record nothing.
//!
//! A side channel like every view ref: no call resolver reads it.

use std::collections::BTreeMap;

use cgg_core::FileFacts;
use cgg_core::facts::{ImportRecord, ViewRef};
use cgg_core::frameworks::rules::{
    LAST_ARG, NO_ARG, QUEUE_APIS, QueueApi, QueueHandler, QueueKey, QueueRole,
    queue_space,
};
use tree_sitter::Node;

use crate::channels::{CALL_KIND, import_has_prefix, is_call};
use crate::plugins::registrar;

/// `ViewRef::kind` of a consumer.
pub const SERVE_KIND: &str = "channel-serve";

/// Marks the qualifier of a function key among the keys (`qual=`).
const QUAL_MARK: &str = "\u{1}";

/// Most keys one site records.
const MAX_KEYS: usize = 8;

/// The queue APIs a file of `language` carrying `imports` may use.
pub fn apis_for(language: &str, imports: &[ImportRecord]) -> Vec<&'static QueueApi> {
    QUEUE_APIS
        .iter()
        .filter(|a| a.language == language)
        .filter(|a| {
            a.detect
                .iter()
                .any(|p| imports.iter().any(|i| import_has_prefix(&i.path, p)))
        })
        .collect()
}

/// Record every producer and consumer of `apis` in the file.
pub fn collect(
    tree: &tree_sitter::Tree,
    src: &[u8],
    apis: &[&'static QueueApi],
    facts: &mut FileFacts,
) {
    if apis.is_empty() {
        return;
    }
    let text = std::str::from_utf8(src).unwrap_or("");
    let cx = Cx {
        src,
        text,
        receivers: receiver_queues(tree, src, text, apis),
    };
    // Consumers that are also entries in this file
    // (`rules::QUEUE_ENTRY_CONSUMERS`): `(protocol, verb) -> rule id`.
    let entry_consumers: Vec<(&str, &str, &str)> =
        cgg_core::frameworks::rules::QUEUE_ENTRY_CONSUMERS
            .iter()
            .filter(|(_, _, prefixes, _)| {
                prefixes
                    .iter()
                    .any(|p| facts.imports.iter().any(|i| import_has_prefix(&i.path, p)))
            })
            .map(|(protocol, verb, _, rule)| (*protocol, *verb, *rule))
            .collect();
    let mut out = Vec::new();
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if let Some(verb) = verb_of(node, src) {
            for api in apis {
                let mut done = false;
                for call in api.calls.iter().filter(|c| c.verb == verb) {
                    if done {
                        break;
                    }
                    let keys = keys_of(&cx, node, call.key);
                    if keys.is_empty() {
                        continue;
                    }
                    done = true;
                    let space = queue_space(api.protocol);
                    match call.role {
                        QueueRole::Produce => {
                            let mut detail = format!(
                                "protocol={}\nspace={space}\ncall={}",
                                api.protocol,
                                verb.trim_start_matches('@')
                            );
                            for alt in &keys[1..] {
                                match alt.strip_prefix(QUAL_MARK) {
                                    Some(q) => {
                                        detail.push_str("\nqual=");
                                        detail.push_str(q);
                                    }
                                    None => {
                                        detail.push_str("\nalt=");
                                        detail.push_str(alt);
                                    }
                                }
                            }
                            out.push(ViewRef {
                                kind: CALL_KIND.into(),
                                name: keys[0].clone(),
                                site_line: node.start_position().row as u32 + 1,
                                site_byte: node.start_byte() as u32,
                                detail,
                            });
                        }
                        QueueRole::Consume(h) => {
                            let handlers = handlers_of(&cx, node, h);
                            // An annotation applies to a method or to a
                            // class: the other reading records nothing.
                            if handlers.is_empty() {
                                done = false;
                                continue;
                            }
                            for handler in handlers {
                                let mut detail =
                                    format!("protocol={}\nspace={space}", api.protocol);
                                for k in &keys {
                                    detail.push_str("\nkey=");
                                    detail.push_str(k);
                                }
                                match handler {
                                    Handler::Name(n) => {
                                        detail.push_str("\nhandler=");
                                        detail.push_str(&n);
                                    }
                                    Handler::Span(s, e) => {
                                        detail
                                            .push_str(&format!("\nhandler_span={s}:{e}"));
                                    }
                                    Handler::Enclosing => {}
                                }
                                if let Some((_, _, rule)) =
                                    entry_consumers.iter().find(|(p, v, _)| {
                                        *p == api.protocol && *v == call.verb
                                    })
                                {
                                    detail.push_str(&format!(
                                        "\nframework={rule}\nkind=queue"
                                    ));
                                }
                                out.push(ViewRef {
                                    kind: SERVE_KIND.into(),
                                    name: keys[0].clone(),
                                    site_line: node.start_position().row as u32 + 1,
                                    site_byte: node.start_byte() as u32,
                                    detail,
                                });
                            }
                        }
                    }
                }
            }
        }
        cursor.reset(node);
        let kids: Vec<Node> = node.named_children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    facts.view_refs.extend(out);
}

struct Cx<'a> {
    src: &'a [u8],
    text: &'a str,
    /// Queue objects by the name they are bound to (`emails`,
    /// `reportQueue`): their keys.
    receivers: BTreeMap<String, Vec<String>>,
}

fn node_text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

fn is_annotation(n: Node) -> bool {
    match n.kind() {
        "annotation" | "marker_annotation" | "decorator" => true,
        // C#'s; Python's `attribute` is a member access.
        "attribute" => n.parent().is_some_and(|p| p.kind() == "attribute_list"),
        _ => false,
    }
}

/// The verb a node is matched under: a call's or constructor's own
/// name, `@Name` for an annotation, `{Type}` for a struct literal.
fn verb_of(node: Node, src: &[u8]) -> Option<String> {
    if is_annotation(node) {
        let name = annotation_name(node, src)?;
        return Some(format!("@{name}"));
    }
    if node.kind() == "composite_literal" {
        let ty = node.child_by_field_name("type")?;
        let t = node_text(ty, src);
        return Some(format!("{{{}}}", clean_name(t)?));
    }
    let callee = match node.kind() {
        "new_expression" => node.child_by_field_name("constructor"),
        "object_creation_expression" => node
            .child_by_field_name("type")
            .or_else(|| registrar::callee_of(node)),
        _ if is_call(node) => registrar::callee_of(node),
        _ => None,
    }?;
    clean_name(node_text(callee, src)).map(str::to_string)
}

/// The last plain segment of a callee or type as written, generic
/// arguments dropped: `this.kafkaTemplate.send` → `send`,
/// `sarama.ProducerMessage` → `ProducerMessage`, `Worker<T>` → `Worker`.
fn clean_name(t: &str) -> Option<&str> {
    let t = t.split('<').next().unwrap_or(t).trim_end();
    let t = t.trim_start_matches(['&', '*']);
    let start = t
        .char_indices()
        .rev()
        .take_while(|(_, c)| c.is_alphanumeric() || *c == '_')
        .last()
        .map(|(i, _)| i)?;
    let v = &t[start..];
    (!v.is_empty() && !v.starts_with(|c: char| c.is_ascii_digit())).then_some(v)
}

/// An annotation's or decorator's name, last segment.
fn annotation_name<'s>(node: Node, src: &'s [u8]) -> Option<&'s str> {
    if let Some(n) = node.child_by_field_name("name") {
        return clean_name(node_text(n, src));
    }
    let mut c = node.walk();
    let inner = node.named_children(&mut c).next()?;
    let callee = match inner.kind() {
        "call_expression" | "call" => registrar::callee_of(inner)?,
        "constructor_invocation" => inner.named_child(0)?,
        _ => inner,
    };
    clean_name(node_text(callee, src))
}

/// The argument list of a call, constructor or annotation.
fn arg_list(node: Node) -> Option<Node> {
    if is_annotation(node) {
        if let Some(a) = node.child_by_field_name("arguments") {
            return Some(a);
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if matches!(
                k.kind(),
                "attribute_argument_list" | "annotation_argument_list"
            ) {
                return Some(k);
            }
            if matches!(
                k.kind(),
                "call_expression" | "call" | "constructor_invocation"
            ) {
                return registrar::arguments_of(k);
            }
        }
        return None;
    }
    if node.kind() == "composite_literal" {
        return node.child_by_field_name("body");
    }
    registrar::arguments_of(node)
}

/// Keyed-slot node kinds: `name=value`, `name: value`, `name = value`.
const KEYED_KINDS: &[&str] = &[
    "keyword_argument",
    "pair",
    "value_argument",
    "element_value_pair",
    "argument",
    "attribute_argument",
    "named_argument",
    "labeled_argument",
    "keyed_element",
];

/// Containers whose pairs a keyword may sit in (an options object).
const OPTION_KINDS: &[&str] = &["object", "dictionary", "hash", "literal_value"];

/// The arguments of a call: `(keyword, value)` pairs, positional ones
/// with no keyword.
fn args_of<'t>(node: Node<'t>, src: &[u8]) -> Vec<(Option<String>, Node<'t>)> {
    let Some(list) = arg_list(node) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut c = list.walk();
    for a in list.named_children(&mut c) {
        if a.kind().contains("comment") {
            continue;
        }
        out.push(split_keyed(a, src));
    }
    out
}

fn split_keyed<'t>(a: Node<'t>, src: &[u8]) -> (Option<String>, Node<'t>) {
    if KEYED_KINDS.contains(&a.kind()) && a.named_child_count() >= 2 {
        let mut c = a.walk();
        let parts: Vec<Node> = a.named_children(&mut c).collect();
        let key = a
            .child_by_field_name("name")
            .or_else(|| a.child_by_field_name("key"))
            .unwrap_or(parts[0]);
        let value = a
            .child_by_field_name("value")
            .or_else(|| a.child_by_field_name("right"))
            .unwrap_or(parts[parts.len() - 1]);
        if key.id() != value.id() {
            let k = node_text(key, src)
                .trim()
                .trim_end_matches([':', '='])
                .trim()
                .trim_start_matches(':');
            let k = registrar::unquote(k);
            if !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || c == '_') {
                return (Some(k), value);
            }
        }
    }
    (None, unwrap(a))
}

/// A value with its wrappers removed: argument nodes, parentheses,
/// `&x`, `await x`.
fn unwrap(mut n: Node) -> Node {
    for _ in 0..4 {
        let single = n.named_child_count() == 1;
        if single
            && matches!(
                n.kind(),
                "argument"
                    | "value_argument"
                    | "literal_element"
                    | "parenthesized_expression"
                    | "unary_expression"
                    | "reference_expression"
                    | "await"
                    | "await_expression"
                    | "attribute_argument"
                    | "element_value"
            )
            && let Some(k) = n.named_child(0)
        {
            n = k;
        } else {
            break;
        }
    }
    n
}

/// The value passed under one of `keys` (also inside a positional
/// options object), else at `index`.
fn arg_value<'t>(
    node: Node<'t>,
    src: &[u8],
    keys: &[&str],
    index: u8,
) -> Option<Node<'t>> {
    let args = args_of(node, src);
    for (k, v) in &args {
        if let Some(k) = k
            && keys.iter().any(|w| w.eq_ignore_ascii_case(k))
        {
            return Some(*v);
        }
    }
    if !keys.is_empty() {
        for (k, v) in &args {
            if k.is_none() && OPTION_KINDS.contains(&v.kind()) {
                let mut c = v.walk();
                for p in v.named_children(&mut c) {
                    if let (Some(k), val) = split_keyed(p, src)
                        && keys.iter().any(|w| w.eq_ignore_ascii_case(&k))
                    {
                        return Some(val);
                    }
                }
            }
        }
    }
    let positional: Vec<Node> = args
        .iter()
        .filter(|(k, _)| k.is_none())
        .map(|(_, v)| *v)
        .collect();
    match index {
        NO_ARG => None,
        LAST_ARG => positional.last().copied(),
        i => positional.get(i as usize).copied(),
    }
}

fn keys_of(cx: &Cx, node: Node, key: QueueKey) -> Vec<String> {
    let mut out = Vec::new();
    match key {
        QueueKey::Arg(keys, index) => {
            if let Some(v) = arg_value(node, cx.src, keys, index) {
                value_keys(cx, v, 0, &mut out);
            }
        }
        QueueKey::RoutingKey => {
            let positional: Vec<Node> = args_of(node, cx.src)
                .into_iter()
                .filter(|(k, _)| k.is_none())
                .map(|(_, v)| v)
                .collect();
            if positional.len() >= 3 {
                value_keys(cx, positional[1], 0, &mut out);
                if out.is_empty() {
                    value_keys(cx, positional[0], 0, &mut out);
                }
            } else if positional.len() == 2 {
                value_keys(cx, positional[0], 0, &mut out);
            }
        }
        QueueKey::Receiver => {
            if let Some(recv) = receiver_name(node, cx.src)
                && let Some(keys) = cx.receivers.get(recv)
            {
                out.extend(keys.iter().cloned());
            }
        }
        QueueKey::Function(keys, index) => {
            if let Some(v) = arg_value(node, cx.src, keys, index)
                && let Some((f, qual)) = function_key(v, cx.src)
            {
                out.push(f);
                if let Some(q) = qual {
                    out.push(format!("{QUAL_MARK}{q}"));
                }
            }
        }
        QueueKey::Field(field) => {
            if let Some(body) = arg_list(node) {
                let mut c = body.walk();
                for el in body.named_children(&mut c) {
                    if let (Some(k), v) = split_keyed(el, cx.src)
                        && k == field
                    {
                        value_keys(cx, unwrap(v), 0, &mut out);
                    }
                }
            }
        }
    }
    out.dedup();
    out.truncate(MAX_KEYS);
    out
}

/// Calls whose arguments are all elements of one list.
const LIST_FACTORIES: &[&str] = &[
    "of",
    "asList",
    "singletonList",
    "singleton",
    "listOf",
    "setOf",
    "arrayOf",
    "mutableListOf",
    "List",
    "Set",
    "vec",
];

/// Calls that turn their argument into a string: `String::from("t")`,
/// `String.valueOf("t")`.
const STRING_WRAPPERS: &[&str] =
    &["from", "valueOf", "new", "to_string", "to_owned", "into"];

/// Node kinds holding a list of values.
const LIST_KINDS: &[&str] = &[
    "array",
    "list",
    "tuple",
    "set",
    "array_initializer",
    "element_value_array_initializer",
    "collection_literal",
    "array_creation_expression",
    "implicit_array_creation_expression",
    "initializer_expression",
    "collection_expression",
    "array_expression",
    "literal_value",
    "token_tree",
];

/// The keys a value names, appended to `out`.
fn value_keys(cx: &Cx, v: Node, depth: u8, out: &mut Vec<String>) {
    if depth > 4 || out.len() >= MAX_KEYS {
        return;
    }
    let v = unwrap(v);
    let kind = v.kind();
    if let Some(s) = registrar::string_within(v, cx.src) {
        let raw = node_text(v, cx.src).trim_start();
        let interpolated = raw.starts_with(['f', 'F'])
            && raw[1..].starts_with(['"', '\''])
            || s.contains(['{', '\n', '%'])
            || s.contains("#{");
        if !interpolated && !s.trim().is_empty() && !s.contains(char::is_whitespace) {
            out.push(s);
        }
        return;
    }
    // Rust `vec!["a"]`.
    if kind == "macro_invocation" {
        let mut c = v.walk();
        for k in v.named_children(&mut c) {
            if k.kind() == "token_tree" {
                value_keys(cx, k, depth + 1, out);
            }
        }
        return;
    }
    if LIST_KINDS.contains(&kind) {
        let mut c = v.walk();
        for el in v.named_children(&mut c) {
            value_keys(cx, el, depth + 1, out);
        }
        return;
    }
    if is_annotation(v) {
        // `@Queue("q")`, `@QueueBinding(value = @Queue("q"), key = "rk")`.
        for (k, a) in args_of(v, cx.src) {
            if k.as_deref()
                .is_none_or(|k| matches!(k, "value" | "name" | "queues" | "key"))
            {
                value_keys(cx, a, depth + 1, out);
            }
        }
        return;
    }
    if is_call(v) || matches!(kind, "new_expression" | "object_creation_expression") {
        // `"t".into()`, `"t".to_string()`: the string the call is made on.
        if let Some(callee) = registrar::callee_of(v) {
            let recv = callee
                .child_by_field_name("object")
                .or_else(|| callee.child_by_field_name("value"))
                .or_else(|| callee.child_by_field_name("receiver"))
                .or_else(|| v.child_by_field_name("receiver"))
                .or_else(|| v.child_by_field_name("object"));
            if let Some(r) = recv
                && registrar::string_within(r, cx.src).is_some()
            {
                value_keys(cx, r, depth + 1, out);
                return;
            }
        }
        let name = verb_of(v, cx.src).unwrap_or_default();
        let args = args_of(v, cx.src);
        if LIST_FACTORIES.contains(&name.as_str()) {
            for (_, a) in args {
                value_keys(cx, a, depth + 1, out);
            }
        } else if (matches!(kind, "new_expression" | "object_creation_expression")
            || STRING_WRAPPERS.contains(&name.as_str())
            || name.starts_with(|c: char| c.is_ascii_uppercase()))
            && let Some((_, a)) = args.first()
        {
            // A construction (`new ProducerRecord<>("t", v)`, Kotlin
            // `ProducerRecord("t", v)`) or a string conversion; any other
            // call (`any(…)`, `getTopic(…)`) computes its value.
            value_keys(cx, *a, depth + 1, out);
        }
        return;
    }
    // A constant: its value in the file, and its name.
    let text = node_text(v, cx.src).trim();
    if text.is_empty()
        || !text.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '$' | '>' | '-')
        })
    {
        return;
    }
    let segs: Vec<&str> = text
        .split(['.', ':', '>', '-'])
        .filter(|s| !s.is_empty())
        .collect();
    let Some(name) = segs.last().copied() else {
        return;
    };
    let qualifier = segs.len().checked_sub(2).map(|i| segs[i]);
    let all_caps = name.len() >= 2
        && name.chars().any(|c| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    // `Topics.ORDERS`, `QueueName.Emails`; never `Foo.class`.
    let typed = name.starts_with(|c: char| c.is_ascii_uppercase())
        && qualifier.is_some_and(|q| {
            q.starts_with(|c: char| c.is_ascii_uppercase()) && !matches!(q, "Self")
        });
    // A bare name the file assigns one string (`const ordersSubject =
    // "orders"`) is read as that string; only a constant-shaped name
    // also keys by its name.
    let constant = all_caps || typed;
    if (constant || segs.len() == 1)
        && let Some(value) = crate::channels::string_constant(cx.text, name)
    {
        out.push(value);
    }
    if constant {
        out.push(format!("${name}"));
    }
}

/// The function an argument names: `f`, `acts.f` (`f`),
/// `Workflow.run` (kept whole: a capitalized owner), `"mod.f"` (`f`).
///
/// With it, the lowercase qualifier dropped (`acts` of `acts.f`, a
/// package or a variable).
fn function_key(v: Node, src: &[u8]) -> Option<(String, Option<String>)> {
    let v = unwrap(v);
    if let Some(s) = registrar::string_within(v, src) {
        let last = s.rsplit(['.', ':']).next().unwrap_or(&s);
        return (!last.is_empty()
            && last.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| (last.to_string(), None));
    }
    let text = node_text(v, src).trim();
    if text.is_empty()
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '&' | '*'))
    {
        return None;
    }
    let text = text.trim_start_matches(['&', '*']);
    let segs: Vec<&str> = text.split(['.', ':']).filter(|s| !s.is_empty()).collect();
    let name = *segs.last()?;
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    match segs.len().checked_sub(2).map(|i| segs[i]) {
        Some(owner)
            if owner.starts_with(|c: char| c.is_ascii_uppercase())
                && !owner.chars().all(|c| c.is_ascii_uppercase() || c == '_') =>
        {
            Some((format!("{owner}.{name}"), None))
        }
        Some(q) => Some((name.to_string(), Some(q.to_string()))),
        None => Some((name.to_string(), None)),
    }
}

/// The receiver a call is made on, last segment (`this.reportQueue.add`
/// → `reportQueue`).
fn receiver_name<'s>(call: Node, src: &'s [u8]) -> Option<&'s str> {
    let callee = registrar::callee_of(call)?;
    let recv = callee
        .child_by_field_name("object")
        .or_else(|| callee.child_by_field_name("operand"))
        .or_else(|| call.child_by_field_name("receiver"))
        .or_else(|| call.child_by_field_name("object"))?;
    let t = node_text(recv, src).trim();
    let last = t.rsplit(['.', ':', '>']).next().unwrap_or(t);
    let last = last.trim_start_matches(['@', '$']);
    (!last.is_empty() && last.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some(last)
}

/// Queue objects the file builds or injects through the APIs'
/// `queue_ctors`, by the name each is bound to.
fn receiver_queues(
    tree: &tree_sitter::Tree,
    src: &[u8],
    text: &str,
    apis: &[&'static QueueApi],
) -> BTreeMap<String, Vec<String>> {
    let ctors: Vec<&str> = apis
        .iter()
        .flat_map(|a| a.queue_ctors.iter().copied())
        .collect();
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if ctors.is_empty() {
        return out;
    }
    let cx = Cx {
        src,
        text,
        receivers: BTreeMap::new(),
    };
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if let Some(verb) = verb_of(node, src) {
            let verb = verb.trim_start_matches('@');
            if ctors.contains(&verb)
                && let Some(bound) = bound_name(node, src)
            {
                let mut keys = Vec::new();
                if let Some(v) = arg_value(node, src, &["name", "queueName"], 0) {
                    value_keys(&cx, v, 0, &mut keys);
                }
                if !keys.is_empty() {
                    let e = out.entry(bound).or_default();
                    for k in keys {
                        if !e.contains(&k) {
                            e.push(k);
                        }
                    }
                }
            }
        }
        cursor.reset(node);
        let kids: Vec<Node> = node.named_children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
    }
    out
}

/// The name a construction or injection is bound to: the variable,
/// field, property or parameter it initializes.
fn bound_name(node: Node, src: &[u8]) -> Option<String> {
    let mut cur = node;
    for _ in 0..4 {
        let p = cur.parent()?;
        let name = match p.kind() {
            "variable_declarator"
            | "public_field_definition"
            | "field_definition"
            | "property_declaration"
            | "short_var_declaration" => p
                .child_by_field_name("name")
                .or_else(|| p.child_by_field_name("property"))
                .or_else(|| p.child_by_field_name("left")),
            "assignment" | "assignment_expression" | "augmented_assignment" => {
                p.child_by_field_name("left")
            }
            "required_parameter" | "optional_parameter" => {
                p.child_by_field_name("pattern")
            }
            _ => None,
        };
        if let Some(n) = name {
            let t = node_text(n, src).trim();
            let last = t.rsplit(['.', ':', '>']).next().unwrap_or(t);
            let last = last.trim_start_matches(['@', '$']);
            return (!last.is_empty()
                && last.chars().all(|c| c.is_alphanumeric() || c == '_'))
            .then(|| last.to_string());
        }
        // Through `await`, parentheses and decorator lists only.
        if !matches!(
            p.kind(),
            "await_expression"
                | "await"
                | "parenthesized_expression"
                | "decorator"
                | "expression_list"
                | "call"
                | "accessibility_modifier"
        ) && !is_annotation(p)
        {
            return None;
        }
        cur = p;
    }
    None
}

enum Handler {
    Name(String),
    Span(u32, u32),
    Enclosing,
}

fn handlers_of(cx: &Cx, node: Node, h: QueueHandler) -> Vec<Handler> {
    match h {
        QueueHandler::Enclosing => vec![Handler::Enclosing],
        QueueHandler::Arg(keys, index) => {
            // A Ruby block is the trailing handler.
            if index == LAST_ARG
                && let Some(b) = node.child_by_field_name("block")
            {
                return vec![Handler::Span(b.start_byte() as u32, b.end_byte() as u32)];
            }
            let v = arg_value(node, cx.src, keys, index);
            vec![
                v.and_then(|v| handler_value(v, cx.src, 0))
                    .unwrap_or(Handler::Enclosing),
            ]
        }
        QueueHandler::Declaration => match declaration_of(node) {
            Some(d) if !is_class(d) => {
                vec![Handler::Span(d.start_byte() as u32, d.end_byte() as u32)]
            }
            _ => Vec::new(),
        },
        QueueHandler::Members { markers, methods } => {
            let class = if is_annotation(node) {
                declaration_of(node).filter(|d| is_class(*d))
            } else {
                enclosing_class(node)
            };
            let Some(class) = class else {
                return Vec::new();
            };
            let mut out = Vec::new();
            members(class, cx.src, markers, methods, 0, &mut out);
            out
        }
    }
}

fn handler_value(v: Node, src: &[u8], depth: u8) -> Option<Handler> {
    let v = unwrap(v);
    if registrar::is_closure(v) {
        return Some(Handler::Span(v.start_byte() as u32, v.end_byte() as u32));
    }
    if is_call(v) && depth < 2 {
        // `micro.HandlerFunc(f)`, `bind(f)`: the wrapped function.
        let (_, a) = args_of(v, src).into_iter().next()?;
        return handler_value(a, src, depth + 1);
    }
    let text = node_text(v, src).trim();
    let last = text.rsplit(['.', ':', '>']).next().unwrap_or(text);
    let last = last.trim_start_matches(['&', '*', '@', '$']);
    (!last.is_empty()
        && last.chars().all(|c| c.is_alphanumeric() || c == '_')
        && !last.starts_with(|c: char| c.is_ascii_digit())
        && registrar::string_within(v, src).is_none())
    .then(|| Handler::Name(last.to_string()))
}

fn is_class(n: Node) -> bool {
    let k = n.kind();
    k.contains("class") || k == "object_declaration" || k == "module"
}

/// The declaration an annotation sits on.
fn declaration_of(ann: Node) -> Option<Node> {
    let mut cur = ann.parent()?;
    for _ in 0..3 {
        let k = cur.kind();
        if k == "decorated_definition" {
            return cur.child_by_field_name("definition");
        }
        // TS `@Processor("q") export class …`.
        if k == "export_statement" {
            return cur.child_by_field_name("declaration");
        }
        if k.ends_with("_declaration")
            || k.ends_with("_definition")
            || k == "class"
            || k == "function_item"
        {
            return Some(cur);
        }
        cur = cur.parent()?;
    }
    None
}

fn enclosing_class(n: Node) -> Option<Node> {
    let mut cur = n.parent()?;
    loop {
        if is_class(cur) && !cur.kind().contains("body") {
            return Some(cur);
        }
        cur = cur.parent()?;
    }
}

/// The members of `class` (its body, one level of nesting through
/// declaration wrappers) marked with one of `markers` or named one of
/// `methods`.
fn members(
    node: Node,
    src: &[u8],
    markers: &[&str],
    methods: &[&str],
    depth: u8,
    out: &mut Vec<Handler>,
) {
    if depth > 3 {
        return;
    }
    let mut c = node.walk();
    for k in node.named_children(&mut c) {
        let kind = k.kind();
        if kind.contains("method")
            || kind.contains("function")
            || kind == "decorated_definition"
        {
            let decl = if kind == "decorated_definition" {
                k.child_by_field_name("definition").unwrap_or(k)
            } else {
                k
            };
            let name = decl
                .child_by_field_name("name")
                .map(|n| node_text(n, src).trim())
                .unwrap_or("");
            let marked = !markers.is_empty() && has_marker(k, src, markers);
            if marked || methods.contains(&name) {
                out.push(Handler::Span(k.start_byte() as u32, k.end_byte() as u32));
            }
            continue;
        }
        if kind.contains("body") || kind == "body_statement" || kind == "block" {
            members(k, src, markers, methods, depth + 1, out);
        }
    }
}

/// Whether a member declaration carries one of `markers` as an
/// annotation or decorator (in its own modifiers, or just before it).
fn has_marker(decl: Node, src: &[u8], markers: &[&str]) -> bool {
    let mut stack = vec![decl];
    while let Some(n) = stack.pop() {
        if is_annotation(n) {
            if let Some(name) = annotation_name(n, src)
                && markers.contains(&name)
            {
                return true;
            }
            continue;
        }
        if n.id() != decl.id()
            && !matches!(n.kind(), "modifiers" | "decorator" | "annotation")
            && !n.kind().ends_with("modifiers")
        {
            continue;
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    // TS writes a member's decorators as siblings before it.
    let mut prev = decl.prev_named_sibling();
    while let Some(p) = prev {
        if !is_annotation(p) {
            break;
        }
        if annotation_name(p, src).is_some_and(|n| markers.contains(&n)) {
            return true;
        }
        prev = p.prev_named_sibling();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The view refs `collect` records for `src`, one line each.
    fn refs(
        language: &str,
        lang: tree_sitter::Language,
        src: &str,
        imports: &[&str],
    ) -> Vec<String> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&lang).unwrap();
        let tree = p.parse(src, None).unwrap();
        let imports: Vec<ImportRecord> = imports
            .iter()
            .map(|i| ImportRecord {
                scope: None,
                kind: "import".into(),
                path: i.to_string(),
                alias: String::new(),
                site_line: 1,
                site_byte: 0,
            })
            .collect();
        let apis = apis_for(language, &imports);
        let mut facts = FileFacts::default();
        collect(&tree, src.as_bytes(), &apis, &mut facts);
        facts
            .view_refs
            .iter()
            .map(|v| format!("{} {} {}", v.kind, v.name, v.detail.replace('\n', " ")))
            .collect()
    }

    #[test]
    fn nestjs_processor_and_injected_queue() {
        let src = r#"import { Processor, WorkerHost, InjectQueue } from "@nestjs/bullmq";
@Processor("reports")
export class ReportProcessor extends WorkerHost {
  async process(job: any) { return job; }
}
export class ReportService {
  constructor(@InjectQueue("reports") private reportQueue: Queue) {}
  async go() { await this.reportQueue.add("monthly", {}); }
}
"#;
        let r = refs(
            "typescript",
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            src,
            &["@nestjs/bullmq"],
        );
        assert!(
            r.iter().any(|l| l.starts_with("channel-serve reports")),
            "{r:#?}"
        );
        assert!(
            r.iter().any(|l| l.starts_with("channel-call reports")),
            "{r:#?}"
        );
    }

    #[test]
    fn names() {
        assert_eq!(clean_name("this.kafkaTemplate.send"), Some("send"));
        assert_eq!(
            clean_name("sarama.ProducerMessage"),
            Some("ProducerMessage")
        );
        assert_eq!(clean_name("Worker<Job>"), Some("Worker"));
        assert_eq!(clean_name("&kafka.Message"), Some("Message"));
    }
}
