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
/// linker also makes the handler an entry of that framework.
pub const SERVE_KIND: &str = "channel-serve";

/// The protocols' client tables that apply to a file of `language`
/// carrying `imports`, with source `src`: one of the table's import
/// prefixes, or — for a table with none, whose every call names its
/// receiver — one of those receivers in the text.
pub fn clients_for(
    language: &str,
    imports: &[ImportRecord],
    src: &[u8],
) -> Vec<&'static ChannelClient> {
    let matched = CHANNEL_CLIENTS
        .iter()
        .filter(|c| c.language == language)
        .filter(|c| {
            if c.detect.is_empty() {
                // Bare verbs with no evidence (Celery `delay`): the key
                // itself must name a handler the tree declares.
                c.calls.iter().any(|(v, _)| match v.rsplit_once('.') {
                    Some((recv, _)) => {
                        let r = recv.as_bytes();
                        src.windows(r.len()).any(|w| w == r)
                    }
                    None => true,
                })
            } else {
                matched_prefix(c, imports) > 0
            }
        })
        .collect::<Vec<_>>();
    // Of one protocol's tables, only the most specific import applies: a
    // `Microsoft.AspNetCore.SignalR.Client` file is a client, not a hub,
    // though it also carries the hub's prefix.
    let best = |protocol: &str| {
        matched
            .iter()
            .filter(|c| c.protocol == protocol)
            .map(|c| matched_prefix(c, imports))
            .max()
            .unwrap_or(0)
    };
    matched
        .iter()
        .filter(|c| matched_prefix(c, imports) == best(c.protocol))
        .copied()
        .collect()
}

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
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        let verb = if is_call(node) {
            verb_of(node, src).map(str::to_string)
        } else {
            construction_verb(node, src)
        };
        if let Some(verb) = verb.as_deref() {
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
                    };
                    if valid_key(&key) {
                        out.push(ViewRef {
                            kind: CALL_KIND.into(),
                            name: key,
                            site_line: node.start_position().row as u32 + 1,
                            site_byte: node.start_byte() as u32,
                            detail: format!(
                                "protocol={}\nspace={space}\ncall={verb}",
                                c.protocol
                            ),
                        });
                    }
                    break;
                }
            }
        }
        cursor.reset(node);
        let kids: Vec<Node> = node.named_children(&mut cursor).collect();
        stack.extend(kids.into_iter().rev());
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

pub(crate) fn is_call(node: Node) -> bool {
    let k = node.kind();
    (k.contains("call") && k != "call_suffix")
        || k == "method_invocation"
        || k == "invocation_expression"
}

/// The called method or function's own name: the trailing identifier of
/// the callee as written (`client.call_tool` → `call_tool`).
pub(crate) fn verb_of<'s>(call: Node, src: &'s [u8]) -> Option<&'s str> {
    let callee = registrar::callee_of(call)?;
    let text = std::str::from_utf8(&src[callee.byte_range()])
        .ok()?
        .trim_end();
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
    }
}
