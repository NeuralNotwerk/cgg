//! Registrar-call argument capture — the shape-B/C/E extraction step.
//!
//! A framework hands control to user code in ways that are not calls.
//! Three of the six shapes in the design put the handler in *argument
//! position* of a registration call:
//!
//! ```text
//! app.get("/users", listUsers)          // B — callable passed by name
//! app.get("/users", (req, res) => {})   // C — inline closure
//! Route::get('/users', 'C@index')       // E — a string names the target
//! ```
//!
//! In all three the interesting facts are the same: which call this was
//! (`app.get`), what identity it carries (`"/users"`), and what sits in
//! the remaining argument slots. This module extracts exactly that, for
//! any tree-sitter grammar, and emits it as [`RefRecord`]s carrying the
//! [`VALUE_REF_HINT`] / [`STRING_REF_HINT`] sentinels.
//!
//! **It knows nothing about frameworks.** It cannot: deciding that
//! `app.get` is a route and `logger.get` is not requires knowing which
//! packages the file imports, which is a whole-project question. So this
//! pass is deliberately over-eager and the framework rule engine in
//! `cgg-resolve::frameworks` does the gating. An ungated record here is
//! inert — value refs already never reach the unresolved buckets, and
//! string refs never become edges at all.

use cgg_core::{HandlerFactory, RefRecord, STRING_REF_HINT, VALUE_REF_HINT};
use tree_sitter::Node;

/// Node kinds holding an argument list, across the grammars cgg links.
const ARG_LIST_KINDS: &[&str] = &[
    "arguments",
    "argument_list",
    "argument_list_with_parens",
    "parenthesized_expression",
    "value_arguments",
];

/// Node kinds that are a bare reference to something nameable.
const IDENT_KINDS: &[&str] = &[
    "identifier",
    // JS/TS `{ onStart }`: the value is the function of that name.
    "shorthand_property_identifier",
    "scoped_identifier",
    "qualified_identifier",
    "field_expression",
    "member_expression",
    // C# `Handlers.List` (a method group through its type). PHP's
    // `$o->p` is the same kind and reads a property: see
    // `collect_value_refs`.
    "member_access_expression",
    "selector_expression",
    "attribute",
    "name",
    "qualified_name",
    "simple_identifier",
    "navigation_expression",
    "constant",
    "scope_resolution",
    "variable_name",
    "class_constant_access_expression",
    "reference_expression",
    "symbol",
    "simple_symbol",
    "hash",
    "pair",
    "keyword_argument",
    "array_creation_expression",
    "array",
    "list",
];

/// Node kinds that are a string literal.
const STRING_KINDS: &[&str] = &[
    "string",
    "string_literal",
    "interpreted_string_literal",
    "raw_string_literal",
    "encapsed_string",
    "string_content",
    "char_literal",
    "verbatim_string_literal",
    "line_str_text",
    "line_string_literal",
    "template_string",
    "quoted_attribute_value",
];

/// Node kinds that are a call.
const CALL_KINDS: &[&str] = &[
    "call_expression",
    "call",
    "method_invocation",
    "invocation_expression",
    "function_call_expression",
    "method_call",
    "scoped_call_expression",
    // Lua.
    "function_call",
];

/// Node kinds that are an anonymous function written in place.
const CLOSURE_KINDS: &[&str] = &[
    "arrow_function",
    "function_expression",
    // JS/TS `async function* () {}` as a value.
    "generator_function",
    "function",
    "lambda",
    "lambda_expression",
    "closure_expression",
    "anonymous_function",
    "anonymous_function_creation_expression",
    "func_literal",
    "block",
    "do_block",
    "lambda_literal",
];

/// Second-to-last segment of a dotted path: `views.SiteView.as_view`
/// -> `SiteView`.
fn qualifier_of(path: &str) -> Option<&str> {
    let cut = path.rfind(['.', ':', '>'])?;
    let head = path[..cut].trim_end_matches([':', '-', '.', '>']);
    let seg = last_segment(head);
    (!seg.is_empty()).then_some(seg)
}

/// How far to follow a chain of handler wrappers before giving up.
const MAX_WRAPPER_DEPTH: u8 = 3;

/// The call `call` is the callee of, when it is: `app.route("/x")` in
/// `app.route("/x")(view)`.
pub(crate) fn curried_outer<'t>(call: Node<'t>) -> Option<Node<'t>> {
    let parent = call.parent()?;
    (is_kind(parent, CALL_KINDS)
        && callee_of(parent).is_some_and(|c| c.id() == call.id()))
    .then_some(parent)
}

/// Whether `call`'s callee is itself a call to a registrar verb (a
/// curried registration), read from the inner callee as written with its
/// whitespace dropped.
pub(crate) fn curried_inner_admits(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    source: &[u8],
) -> bool {
    let Some(inner) = callee_of(call).filter(|c| is_kind(*c, CALL_KINDS)) else {
        return false;
    };
    let Some(text) = callee_of(inner).and_then(|c| c.utf8_text(source).ok()) else {
        return false;
    };
    let context: String = text.split_whitespace().collect();
    admits_in(ctx, &context, source)
}

/// The callee of a call node, across the grammars cgg links.
pub(crate) fn callee_of<'t>(call: Node<'t>) -> Option<Node<'t>> {
    for f in ["function", "method", "name"] {
        if let Some(n) = call.child_by_field_name(f) {
            return Some(n);
        }
    }
    call.named_child(0)
}

fn is_kind(node: Node, set: &[&str]) -> bool {
    set.contains(&node.kind())
}

/// Unquote a string literal node's text. Handles `"`, `'`, backticks,
/// and Rust/Python raw prefixes; returns the inner text unchanged if no
/// recognisable quoting is present.
pub(crate) fn unquote(raw: &str) -> String {
    let s = raw.trim();
    // Drop a leading literal prefix: r"", b"", f"", u"", rb"", @"".
    // Only when a quote actually follows it — otherwise the token is a
    // bare identifier and must come back unchanged.
    let s = match s.find(['"', '\'', '`']) {
        Some(q)
            if q > 0
                && s[..q]
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '@' || c == '#') =>
        {
            &s[q..]
        }
        _ => s,
    };
    let bytes = s.as_bytes();
    if bytes.len() >= 2 {
        let first = bytes[0];
        if matches!(first, b'"' | b'\'' | b'`') && bytes[bytes.len() - 1] == first {
            return s[1..s.len() - 1].to_string();
        }
    }
    s.to_string()
}

/// Last `.`/`::`/`->`/`/`-separated segment of a dotted path.
pub(crate) fn last_segment(path: &str) -> &str {
    let p = path.trim();
    let cut = p
        .rfind("::")
        .map(|i| i + 2)
        .into_iter()
        .chain(p.rfind(['.', '/', '>', '\\']).map(|i| i + 1))
        .max();
    // A chain split across lines (`angular.\n  module('m').\n  component`)
    // leaves the line break and indent in front of the segment.
    match cut {
        Some(i) if i < p.len() => p[i..].trim_start(),
        _ => p,
    }
}

/// Whether a call written as `context` passes the registrar gate.
///
/// A test harness's block verb counts only called bare or chained off
/// another of its verbs (`it(…)`, `test.describe.only(…)`): `re.test(s)`
/// in a test file is a regex, not a test.
pub(crate) fn admits(ctx: &crate::ExtractCtx<'_>, context: &str) -> bool {
    let verb = last_segment(context);
    if !ctx.is_registrar_verb(verb)
        || ctx.verb_needs_its_receiver(context)
        || ctx.verb_is_bare_only(context)
    {
        return false;
    }
    if !ctx.is_harness_only_verb(verb) {
        return true;
    }
    crate::written_as_harness_call(ctx.language, context)
}

/// [`admits`], and for a JS/TS verb only evidence-gated rules use
/// (`rules::registrars_need_mint_evidence`), the file carries one such
/// rule's evidence ([`mint_evidence_ok`]).
pub(crate) fn admits_in(
    ctx: &crate::ExtractCtx<'_>,
    context: &str,
    source: &[u8],
) -> bool {
    admits(ctx, context)
        && mint_evidence_ok(ctx.language, context, source, ctx.mint_evidence())
}

/// The registrar wrapper `call` calls, when `context` is the registrar it
/// was read as.
pub(crate) fn through_wrapper<'a>(
    ctx: &crate::ExtractCtx<'a>,
    call: Node,
    source: &[u8],
    context: &str,
) -> Option<&'a crate::WrapperTarget> {
    ctx.wrappers?;
    let callee = callee_of(call)?.utf8_text(source).ok()?;
    let callee: String = callee.split_whitespace().collect();
    // Go `NewTool[In, Out](…)`.
    let callee = match callee.split_once('[') {
        Some((head, _)) if callee.ends_with(']') => head,
        _ => &callee,
    };
    ctx.wrapper_target(callee, call.start_byte() as u32)
        .filter(|t| t.registrar == context)
}

/// The record of a call of `target`, spanning `node`
/// ([`crate::WRAPPER_SITE_KIND`]).
pub(crate) fn wrapper_site(
    target: &crate::WrapperTarget,
    node: Node,
) -> cgg_core::ViewRef {
    cgg_core::ViewRef {
        kind: crate::WRAPPER_SITE_KIND.to_string(),
        name: target.registrar.clone(),
        site_line: (node.start_position().row as u32) + 1,
        site_byte: node.start_byte() as u32,
        detail: format!("{}:{}", node.end_byte(), target.site),
    }
}

/// [`admits_in`] for `call`, whose registrar's evidence is the wrapper's
/// file's when it calls one.
pub(crate) fn admits_call(
    ctx: &crate::ExtractCtx<'_>,
    context: &str,
    call: Node,
    source: &[u8],
) -> bool {
    admits_in(ctx, context, source)
        || (through_wrapper(ctx, call, source, context).is_some() && admits(ctx, context))
}

/// The rules of `language` whose verbs every user is evidence-gated,
/// keyed by the lowercased verb. Empty outside JS/TS and Go.
fn evidence_gated_verbs(
    language: &str,
) -> Option<&'static Vec<(String, Vec<&'static cgg_core::frameworks::rules::RuleSpec>)>> {
    use cgg_core::frameworks::{TrustKind, rules};
    #[allow(clippy::type_complexity)]
    static BY_LANG: std::sync::OnceLock<
        std::collections::HashMap<
            &'static str,
            Vec<(String, Vec<&'static rules::RuleSpec>)>,
        >,
    > = std::sync::OnceLock::new();
    BY_LANG
        .get_or_init(|| {
            let mut users: std::collections::HashMap<
                (&'static str, String),
                Vec<&'static rules::RuleSpec>,
            > = std::collections::HashMap::new();
            for spec in rules::SPECS {
                if spec.kind == TrustKind::Test {
                    continue;
                }
                for v in spec.registrars {
                    let v = cgg_core::frameworks::split_registrar_slot(v).0;
                    let verb = v
                        .rsplit(['.', ':'])
                        .next()
                        .unwrap_or(v)
                        .to_ascii_lowercase();
                    let e = users.entry((spec.language, verb)).or_default();
                    if !e.iter().any(|r| r.id == spec.id) {
                        e.push(spec);
                    }
                }
            }
            let mut out: std::collections::HashMap<_, Vec<_>> =
                std::collections::HashMap::new();
            for ((lang, verb), rs) in users {
                if rs.iter().all(|r| {
                    rules::registrars_need_mint_evidence(r.id, r.language)
                        || lang == "go"
                            && rules::verbs_need_file_evidence(r.id, lang)
                                .iter()
                                .any(|v| v.eq_ignore_ascii_case(&verb))
                }) {
                    out.entry(lang).or_default().push((verb, rs));
                }
            }
            out
        })
        .get(language)
}

/// Whether `context`'s verb may register in this file: true unless every
/// JS/TS or Go rule using the verb needs evidence, and then only when the file
/// quotes one of their `detect` specifiers (`from 'fastify'`,
/// `require("@hapi/hapi")`) or the call's receiver is named by one
/// (`fastify.register(…)`).
///
/// Which specifiers the file quotes is worked out once per file through
/// `memo` (every gated rule of the language at once); without one, each
/// call works it out again.
pub(crate) fn mint_evidence_ok(
    language: &str,
    context: &str,
    source: &[u8],
    memo: Option<&crate::MintEvidence>,
) -> bool {
    let Some(gated) = evidence_gated_verbs(language) else {
        return true;
    };
    let verb = last_segment(context).to_ascii_lowercase();
    let Some((_, users)) = gated.iter().find(|(v, _)| *v == verb) else {
        return true;
    };
    let root = context
        .split(['.', '?', '('])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let scan = || quoted_specifiers(gated, source);
    let local;
    let quoted: &[&str] = match memo {
        Some(m) => m.get_or_init(scan),
        None => {
            local = scan();
            &local
        }
    };
    users
        .iter()
        .any(|r| r.detect.iter().any(|d| root == *d || quoted.contains(d)))
}

/// Go's conversions of a function to a job (`cron.FuncJob(f)`): what a
/// registration holding one runs is `f`.
const GO_JOB_ADAPTERS: &[&str] = &["cron.FuncJob"];

/// The functions converted to jobs inside an argument of a registration
/// with no route (`c.Schedule(s, cron.FuncJob(f))`,
/// `cron.NewChain(…).Then(cron.FuncJob(f))`).
fn converted_jobs<'t>(arg: Node<'t>, source: &[u8], depth: u8, out: &mut Vec<Node<'t>>) {
    if !is_kind(arg, CALL_KINDS) || depth >= MAX_WRAPPER_DEPTH {
        return;
    }
    let adapter = callee_of(arg)
        .and_then(|c| c.utf8_text(source).ok())
        .is_some_and(|c| GO_JOB_ADAPTERS.contains(&c.trim()));
    let Some(args) = arguments_of(arg) else {
        return;
    };
    let mut c = args.walk();
    for a in args.named_children(&mut c) {
        if adapter {
            out.push(a);
        } else {
            converted_jobs(a, source, depth + 1, out);
        }
    }
}

/// The `detect` specifiers of the evidence-gated rules in `gated` that
/// `source` quotes (`'fastify`, `"@hapi/hapi`, a template literal,
/// Deno's `"npm:fastify@5"`).
fn quoted_specifiers(
    gated: &[(String, Vec<&'static cgg_core::frameworks::rules::RuleSpec>)],
    source: &[u8],
) -> Vec<&'static str> {
    let text = String::from_utf8_lossy(source);
    let mut out: Vec<&'static str> = Vec::new();
    for (_, users) in gated {
        for r in users {
            for d in r.detect {
                if !out.contains(d)
                    && ["'", "\"", "`", "npm:", "jsr:"]
                        .iter()
                        .any(|q| text.contains(&format!("{q}{d}")))
                {
                    out.push(d);
                }
            }
        }
    }
    out
}

/// Whether a call to a verb of [`cgg_core::frameworks::rules::NAMED_REGISTRATION_VERBS`]
/// has its framework's shape: a string first argument, or (for the
/// module-chained verbs) a callee chained off `.module(…)`. Every other
/// verb passes.
pub(crate) fn named_registration_ok(
    language: &str,
    context: &str,
    call: Node,
    source: &[u8],
) -> bool {
    // Registrar verbs are admitted case-insensitively, so `Component({…})`
    // reaches here as the verb `component`.
    let verb = last_segment(context).to_ascii_lowercase();
    let verb = verb.as_str();
    for (langs, named, chained) in cgg_core::frameworks::rules::NAMED_REGISTRATION_VERBS {
        if !langs.contains(&language) {
            continue;
        }
        if chained.contains(&verb) {
            return context.contains(".module(");
        }
        if named.contains(&verb) {
            let first = arguments_of(call).and_then(|a| {
                let mut c = a.walk();
                a.named_children(&mut c).next()
            });
            return first.is_some_and(|f| {
                matches!(f.kind(), "string" | "template_string")
                    && !unquote(f.utf8_text(source).unwrap_or("")).is_empty()
            });
        }
    }
    true
}

/// Find the argument-list node of a call.
pub(crate) fn arguments_of<'t>(call: Node<'t>) -> Option<Node<'t>> {
    for f in ["arguments", "argument_list", "parameters"] {
        if let Some(n) = call.child_by_field_name(f) {
            return Some(n);
        }
    }
    let mut cursor = call.walk();
    let found = call
        .named_children(&mut cursor)
        .find(|c| is_kind(*c, ARG_LIST_KINDS) || c.kind() == "call_suffix")?;
    // Swift hangs the argument list, and any trailing closure, off a
    // `call_suffix`.
    if found.kind() == "call_suffix" {
        let mut c = found.walk();
        return found
            .named_children(&mut c)
            .find(|n| n.kind() == "value_arguments");
    }
    Some(found)
}

/// The most arguments a registration that hands off an inline handler
/// takes. MCP's `server.tool(name, description, schema, annotations,
/// handler)` and the Claude Agent SDK's `tool(name, description, schema,
/// handler, extras)` pass five; a call with more is a computation, not a
/// registration.
const MAX_REGISTRATION_ARGS: usize = 6;

/// Whether a call has the shape of a registration that hands off an
/// inline handler: `verb("identity", ...closure)` or `verb(closure)`.
///
/// The gate on synthesizing a name for an anonymous handler. Naming
/// *every* anonymous callback would mint a node for every `.map(x =>
/// …)` and every promise chain in the tree — a large cost paid on every
/// run for a signal only a framework rule can use.
///
/// The leading string used to be **required**, which cost three whole
/// platforms: `Deno.serve((req) => …)`, Firebase's
/// `onRequest((req, res) => …)` and Express middleware `app.use(fn)`
/// carry no route, and every one of them enumerated nothing. The string
/// was never what made this safe — the *caller's* verb gate is, and
/// `describe`, `it`, `map`, `then` and `setTimeout` are not registrar
/// verbs in any rule. So a closure alone is now enough, and the route
/// comes back empty rather than absent.
pub(crate) fn is_registration_shape(call: Node, source: &[u8]) -> Option<String> {
    let args = arguments_of(call)?;
    let mut cursor = args.walk();
    let named: Vec<Node> = args.named_children(&mut cursor).collect();
    if named.len() > MAX_REGISTRATION_ARGS {
        return None;
    }
    let route = string_within(*named.first()?, source).unwrap_or_default();
    // A closure sitting in an options object counts as handed off, the
    // same as one in argument position — `app.http("name", { handler:
    // async () => … })` is a registration by any reading.
    // When there is no route string the closure can be argument zero
    // (`Deno.serve(handler)`), so scan every slot rather than skipping
    // the first.
    let scan_from = if route.is_empty() { 0 } else { 1 };
    let has_closure = named.iter().skip(scan_from).any(|n| {
        is_kind(*n, CLOSURE_KINDS)
            || (n.kind() == "object" && {
                let mut found = Vec::new();
                options_handlers(*n, 0, &mut found);
                !found.is_empty()
            })
            // An AngularJS dependency-injection array: `['$http', fn]`;
            // hapi's array of route objects.
            || (n.kind() == "array" && {
                let mut ac = n.walk();
                n.named_children(&mut ac).any(|e| {
                    is_closure(e)
                        || (e.kind() == "object" && {
                            let mut found = Vec::new();
                            options_handlers(e, 0, &mut found);
                            !found.is_empty()
                        })
                })
            })
    });
    if !has_closure && trailing_block(call).is_none() {
        return None;
    }
    Some(route)
}

/// A trailing `do … end` / `{ … }` block, which Ruby's grammar hangs off
/// the call's `block` field rather than putting in its argument list.
///
/// Sinatra writes every route this way — `get "/x" do … end` — so
/// without this the handler is not in argument position and the whole
/// framework enumerates nothing.
pub(crate) fn trailing_block<'t>(call: Node<'t>) -> Option<Node<'t>> {
    let b = call.child_by_field_name("block")?;
    is_kind(b, CLOSURE_KINDS).then_some(b)
}

/// Every inline closure a registration call hands off: argument-position
/// ones, ones inside an options object, and the trailing block.
///
/// The options-object form is not an edge case. Azure Functions' v4
/// model writes every handler as
/// `app.http("name", { handler: async (req, ctx) => … })`, and a whole
/// runtime enumerating nothing is what looking only at argument
/// position costs. One level deep: a closure nested further than that
/// is not the thing being registered.
pub(crate) fn inline_closures<'t>(call: Node<'t>) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    if let Some(args) = arguments_of(call) {
        let mut cursor = args.walk();
        for arg in args.named_children(&mut cursor) {
            if is_closure(arg) {
                out.push(arg);
                continue;
            }
            // An options object's handlers.
            if arg.kind() == "object" {
                options_handlers(arg, 0, &mut out);
            }
            // An AngularJS dependency-injection array, whose last element
            // is the function: `['$http', function Ctrl($http) {…}]`.
            if arg.kind() == "array" {
                let mut ac = arg.walk();
                for e in arg.named_children(&mut ac) {
                    if is_closure(e) {
                        out.push(e);
                    } else if e.kind() == "object" {
                        // hapi's `server.route([{ path, handler }, …])`.
                        options_handlers(e, 0, &mut out);
                    }
                }
            }
            // Swift's labelled slot (`handler: { … }`).
            if arg.kind() == "value_argument" {
                let mut pc = arg.walk();
                out.extend(arg.named_children(&mut pc).filter(|n| is_closure(*n)));
            }
        }
    }
    out.extend(trailing_block(call));
    // Swift's trailing closures sit in the `call_suffix` beside the
    // argument list: `Lambda.run { … }`.
    let mut c = call.walk();
    for suffix in call
        .named_children(&mut c)
        .filter(|n| n.kind() == "call_suffix")
    {
        let mut sc = suffix.walk();
        for n in suffix.named_children(&mut sc) {
            match n.kind() {
                "lambda_literal" => out.push(n),
                // Kotlin wraps a trailing lambda (and any label on it).
                "annotated_lambda" => {
                    let mut lc = n.walk();
                    out.extend(
                        n.named_children(&mut lc)
                            .filter(|l| l.kind() == "lambda_literal"),
                    );
                }
                _ => {}
            }
        }
    }
    out
}

/// The name a handler written inside a JS/TS options object is minted
/// under: the keys from the registration's argument down to it, rooted at
/// the registration's `name` argument, else its route string when that
/// is one word, else the variable the call is assigned to, else its verb,
/// joined by `.`
/// (`Meteor.methods({ 'tasks.insert'() {} })` -> `methods.tasks.insert`,
/// `createSlice({ name: 'todos', reducers: { added() {} } })` ->
/// `todos.reducers.added`, `Bun.serve({ fetch() {} })` -> `serve.fetch`).
/// The root keeps the name dotted, so it is never a name a call writes.
/// `None` for a closure in argument position, under a computed key or an
/// array element, or under a key that is not a plain name.
pub(crate) fn options_key_path(
    closure: Node,
    call: Node,
    source: &[u8],
    verb: &str,
) -> Option<String> {
    let args = arguments_of(call)?;
    let key_text = |k: Node| -> Option<String> {
        let t = match k.kind() {
            "property_identifier" | "identifier" => k.utf8_text(source).ok()?.to_string(),
            "string" => unquote(k.utf8_text(source).ok()?),
            _ => return None,
        };
        (!t.is_empty()
            && t.len() <= 80
            && !t.contains(|c: char| {
                c.is_whitespace() || c == '`' || c == '"' || c == '\''
            }))
        .then_some(t)
    };
    let mut keys: Vec<String> = Vec::new();
    let mut cur = closure;
    if closure.kind() == "method_definition" {
        keys.push(key_text(closure.child_by_field_name("name")?)?);
    }
    loop {
        let parent = cur.parent()?;
        if parent.id() == args.id() {
            break;
        }
        match parent.kind() {
            "pair" => {
                if parent
                    .child_by_field_name("value")
                    .is_none_or(|v| v.id() != cur.id())
                {
                    return None;
                }
                keys.push(key_text(parent.child_by_field_name("key")?)?);
            }
            // `execute: wrap(async () => …)`: one wrapping call.
            "object" | "arguments" | "call_expression" | "parenthesized_expression" => {}
            _ => return None,
        }
        cur = parent;
    }
    if keys.is_empty() {
        return None;
    }
    keys.reverse();
    let plain =
        |s: &String| !s.is_empty() && s.len() <= 60 && !s.contains(char::is_whitespace);
    // The key a registration is the value of names it too: the Vercel AI
    // SDK's `tools: { getWeather: tool({ execute }) }` is the tool
    // `getWeather`.
    let pair_key = || {
        let up = call.parent().filter(|p| p.kind() == "pair")?;
        up.child_by_field_name("value")
            .filter(|v| v.id() == call.id())?;
        key_text(up.child_by_field_name("key")?)
    };
    let name = Some(name_arg_of(call, source))
        .filter(plain)
        .or_else(|| pair_key().filter(plain))
        .or_else(|| Some(route_of(call, source)).filter(plain))
        .or_else(|| assigned_name(call, source).filter(plain));
    let root = name.unwrap_or_else(|| last_segment(verb).to_string());
    Some(format!("{root}.{}", keys.join(".")))
}

/// The name a JS/TS call's value is bound to: `t1` of `const t1 =
/// tool({…})`, `slice` of `this.slice = createSlice(…)`, through `await`,
/// parentheses and `as`.
fn assigned_name(call: Node, source: &[u8]) -> Option<String> {
    let mut cur = call;
    let mut parent = cur.parent()?;
    while matches!(
        parent.kind(),
        "await_expression"
            | "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
    ) {
        cur = parent;
        parent = cur.parent()?;
    }
    let target = match parent.kind() {
        "variable_declarator" => parent
            .child_by_field_name("value")
            .filter(|v| v.id() == cur.id())
            .and(parent.child_by_field_name("name"))?,
        "assignment_expression" => parent
            .child_by_field_name("right")
            .filter(|v| v.id() == cur.id())
            .and(parent.child_by_field_name("left"))?,
        _ => return None,
    };
    if !matches!(target.kind(), "identifier" | "member_expression") {
        return None;
    }
    let text = target.utf8_text(source).ok()?.trim();
    let name = last_segment(text);
    (!name.is_empty()).then(|| name.to_string())
}

/// The handlers a JS/TS options object hands off, in source order.
///
/// A handler is written as a closure value (`handler: async () => …`),
/// as method shorthand (`async execute() {}`, `async *execute() {}`),
/// through one wrapping call (`execute: wrap(async () => …)`), or one
/// level further down, in a nested object or an array of objects
/// (`lifecycle: { onStart() {} }`, `functions: [{ func: () => … }]`).
/// Shorthand read as an ordinary object method no rule could reach, so
/// a Vercel AI SDK `tool({ async execute() {} })` read dead with a rule
/// naming `tool`. Deeper nesting is configuration, not the thing being
/// registered.
fn options_handlers<'t>(obj: Node<'t>, depth: u8, out: &mut Vec<Node<'t>>) {
    let mut c = obj.walk();
    for member in obj.named_children(&mut c) {
        match member.kind() {
            "method_definition" => out.push(member),
            "pair" => {
                if let Some(v) = member.child_by_field_name("value") {
                    handler_value(v, depth, out);
                }
            }
            _ => {}
        }
    }
}

/// One options-object value, read as [`options_handlers`] describes.
fn handler_value<'t>(v: Node<'t>, depth: u8, out: &mut Vec<Node<'t>>) {
    if is_closure(v) {
        out.push(v);
        return;
    }
    match v.kind() {
        "call_expression" => {
            if let Some(args) = arguments_of(v) {
                let mut c = args.walk();
                out.extend(args.named_children(&mut c).filter(|a| is_closure(*a)));
            }
        }
        "object" if depth == 0 => options_handlers(v, depth + 1, out),
        "array" if depth == 0 => {
            let mut c = v.walk();
            for el in v.named_children(&mut c) {
                if el.kind() == "object" {
                    options_handlers(el, depth + 1, out);
                } else if is_closure(el) {
                    out.push(el);
                }
            }
        }
        _ => {}
    }
}

/// First string-literal argument of `call`, if any.
pub(crate) fn string_arg_of(call: Node, source: &[u8]) -> Option<String> {
    let args = arguments_of(call)?;
    let mut cursor = args.walk();
    for arg in args.named_children(&mut cursor) {
        if let Some(s) = string_within(arg, source) {
            return Some(s);
        }
    }
    None
}

/// Text of `node` if it is a string literal, or of the single string
/// literal wrapped inside it.
///
/// The wrapper hop matters: PHP wraps every argument in an `argument`
/// node, Ruby wraps content in `string_content`. Without it the route
/// string is invisible and every entry node loses its identity.
pub(crate) fn string_within(node: Node, source: &[u8]) -> Option<String> {
    if is_kind(node, STRING_KINDS) {
        let raw = node.utf8_text(source).ok()?;
        let v = unquote(raw);
        return if v.is_empty() { None } else { Some(v) };
    }
    // A PHP keyed element (`'k' => 'v'`) holds its string in the value.
    if node.kind() == "array_element_initializer" && node.named_child_count() >= 2 {
        return string_within(
            node.named_child((node.named_child_count() - 1) as u32)?,
            source,
        );
    }
    if matches!(
        node.kind(),
        "argument" | "array_element_initializer" | "spread_element" | "value_argument"
    ) {
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            if let Some(s) = string_within(child, source) {
                return Some(s);
            }
        }
    }
    None
}

/// `[UserController::class, 'index']` -> `("UserController", "index")`.
///
/// Laravel 8 replaced the `'Controller@method'` string with this array,
/// and both forms are still in the wild. Pairing them here rather than
/// emitting two unrelated references is what lets the rule engine bind
/// the *right* `index` when a project has a dozen of them.
fn class_method_pair(node: Node, source: &[u8]) -> Option<(String, String)> {
    let mut class_name: Option<String> = None;
    let mut method: Option<String> = None;
    fn scan(
        n: Node,
        source: &[u8],
        class_name: &mut Option<String>,
        method: &mut Option<String>,
        depth: u8,
    ) {
        if depth > 4 {
            return;
        }
        // `[new Searcher(), 'search']`: the object's class.
        if n.kind() == "object_creation_expression" {
            if let Some(class) = php_new_class(n, source) {
                *class_name = Some(class);
            }
            return;
        }
        if (n.kind() == "class_constant_access_expression"
            || n.kind() == "scoped_property_access_expression")
            && let Ok(t) = n.utf8_text(source)
            && let Some(base) = t.trim().strip_suffix("::class")
        {
            // `self::class` / `static::class`: the enclosing class.
            *class_name = match base.trim() {
                "self" | "static" => php_enclosing_class(n, source),
                b => Some(last_segment(b).to_string()),
            };
            return;
        }
        // `[$this, 'm']`: a method of the enclosing class.
        if n.kind() == "variable_name"
            && n.utf8_text(source).is_ok_and(|t| t.trim() == "$this")
        {
            *class_name = php_enclosing_class(n, source);
            return;
        }
        if let Some(s) = string_within(n, source) {
            if method.is_none() {
                *method = Some(s);
            }
            return;
        }
        let mut cursor = n.walk();
        for c in n.named_children(&mut cursor) {
            scan(c, source, class_name, method, depth + 1);
        }
    }
    scan(node, source, &mut class_name, &mut method, 0);
    match (class_name, method) {
        (Some(c), Some(m)) => Some((c, m)),
        _ => None,
    }
}

/// A JS/TS controller tuple: `[UsersController, 'index']` (AdonisJS), or
/// `[RenderHome]` alone, whose action is `handle`. The class is written
/// by name (capitalised), never a lower-case middleware array (`[auth,
/// handler]`).
fn js_controller_tuple(node: Node, source: &[u8]) -> Option<(String, String)> {
    if node.kind() != "array" {
        return None;
    }
    let mut c = node.walk();
    let items: Vec<Node> = node.named_children(&mut c).collect();
    let class = items.first().filter(|n| n.kind() == "identifier")?;
    let class = class.utf8_text(source).ok()?.trim().to_string();
    if !class.starts_with(|c: char| c.is_ascii_uppercase()) {
        return None;
    }
    let method = match items.as_slice() {
        [_] => "handle".to_string(),
        [_, m] if is_kind(*m, STRING_KINDS) => {
            let m = unquote(m.utf8_text(source).ok()?);
            if m.is_empty()
                || !m
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
            {
                return None;
            }
            m
        }
        _ => return None,
    };
    Some((class, method))
}

/// The route of the nearest route object (`object_route`) holding a
/// handler minted inside `call`'s arguments.
pub(crate) fn enclosing_object_route(
    handler: Node,
    call: Node,
    source: &[u8],
) -> Option<String> {
    let mut cur = handler.parent()?;
    while cur.id() != call.id() {
        if let Some(r) = object_route(cur, source) {
            return Some(r);
        }
        cur = cur.parent()?;
    }
    None
}

/// The route a JS/TS route object states: the `path` (hapi) or `url`
/// (Fastify) of `{ method: 'GET', path: '/x', handler }`, a URL path
/// beside a `method`, `handler` or `options` key, behind the one HTTP
/// method the object names (`GET /x`); of several (`method: ['PUT',
/// 'PATCH']`) or any (`'*'`), the path alone.
pub(crate) fn object_route(obj: Node, source: &[u8]) -> Option<String> {
    if obj.kind() != "object" {
        return None;
    }
    let mut path = None;
    let mut method = None;
    let mut routed = false;
    let mut c = obj.walk();
    for pair in obj.named_children(&mut c) {
        if pair.kind() != "pair" {
            continue;
        }
        let Some(key) = pair
            .child_by_field_name("key")
            .and_then(|k| k.utf8_text(source).ok())
            .map(unquote)
        else {
            continue;
        };
        match key.as_str() {
            "path" | "url" => {
                path = pair
                    .child_by_field_name("value")
                    .filter(|v| is_kind(*v, STRING_KINDS))
                    .and_then(|v| v.utf8_text(source).ok())
                    .map(unquote)
                    .filter(|p| p.starts_with('/'));
            }
            "method" => {
                routed = true;
                method = pair
                    .child_by_field_name("value")
                    .filter(|v| is_kind(*v, STRING_KINDS))
                    .and_then(|v| v.utf8_text(source).ok())
                    .map(|v| unquote(v).to_ascii_uppercase())
                    .filter(|m| m != "*" && LEADING_METHOD_TOKENS.contains(&m.as_str()));
            }
            "handler" | "options" => routed = true,
            _ => {}
        }
    }
    let path = path.filter(|_| routed)?;
    Some(match method {
        Some(m) => format!("{m} {path}"),
        None => path,
    })
}

/// Languages that construct an object with a bare call of its type
/// (`Handler()`), where a capitalised callee is a type by convention.
const CALL_CONSTRUCTS: &[&str] = &["python", "kotlin", "swift", "scala", "dart"];

/// The type an expression constructs in place, as written without type
/// arguments: JS/TS `new X()`, Java/C# `new X()`, Java `X.class`, Go
/// `X{}`, PHP `X::class`, a capitalised bare call in
/// [`CALL_CONSTRUCTS`] languages, Ruby `X.new` and Rust `X::new()`.
/// PHP's `new C()` is read separately, as an
/// invokable (`php_new_class`). `None` for anything else, and for an
/// anonymous class (`new X() { … }`, `new class { … }`).
fn constructed_type(
    ctx: &crate::ExtractCtx<'_>,
    node: Node,
    source: &[u8],
) -> Option<String> {
    let lang = ctx.language;
    let ty = match node.kind() {
        "new_expression" if matches!(lang, "javascript" | "typescript") => {
            node.child_by_field_name("constructor")?
        }
        "object_creation_expression" if matches!(lang, "java" | "csharp") => {
            // An anonymous class body is a new type, not `X`.
            let mut c = node.walk();
            if node
                .named_children(&mut c)
                .any(|n| matches!(n.kind(), "class_body" | "initializer_expression"))
                && lang == "java"
            {
                return None;
            }
            node.child_by_field_name("type")?
        }
        // PHP `X::class` (Laravel's `Route::get('/x', Invokable::class)`,
        // `Route::resource('photos', PhotoController::class)`): the class,
        // after the path or name. A lone `X::class` first argument
        // (`->resource(X::class)` of a test client, `->middleware(X::class)`)
        // names no handler.
        "class_constant_access_expression" if lang == "php" => {
            let first_argument = node.parent().is_some_and(|p| {
                p.kind() == "argument"
                    && p.parent().is_some_and(|a| a.kind() == "arguments")
                    && p.prev_named_sibling().is_none()
            });
            if first_argument {
                return None;
            }
            let text = node.utf8_text(source).ok()?.trim();
            let base = text.strip_suffix("::class")?.trim();
            let name = last_segment(base.trim_start_matches('\\'));
            return (!name.is_empty()
                && name.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            .then(|| name.to_string());
        }
        // `X.class`: the type itself handed over.
        "class_literal" if lang == "java" => node.named_child(0)?,
        "composite_literal" if lang == "go" => {
            node.child_by_field_name("type").filter(|t| {
                matches!(
                    t.kind(),
                    "type_identifier" | "qualified_type" | "generic_type"
                )
            })?
        }
        k if is_kind(node, CALL_KINDS) && k != "new_expression" => {
            let callee = callee_of(node)?;
            let text = callee.utf8_text(source).ok()?.trim();
            if CALL_CONSTRUCTS.contains(&lang) {
                let last = last_segment(text);
                if !last.starts_with(|c: char| c.is_ascii_uppercase())
                    || last.chars().all(|c| !c.is_ascii_lowercase())
                {
                    return None;
                }
                callee
            } else if matches!(lang, "ruby" | "rust") {
                let head = text
                    .strip_suffix(".new")
                    .or_else(|| text.strip_suffix("::new"))?;
                if !last_segment(head).starts_with(|c: char| c.is_ascii_uppercase()) {
                    return None;
                }
                return Some(type_name_of(head));
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let text = ty.utf8_text(source).ok()?.trim();
    let name = type_name_of(text);
    (!name.is_empty() && name.starts_with(|c: char| c.is_alphabetic() || c == '_'))
        .then_some(name)
}

/// The first type argument a callee is written with (`ChatHub` of
/// `app.MapHub<ChatHub>`).
fn type_argument(callee: Node) -> Option<Node> {
    let name = callee.child_by_field_name("name").unwrap_or(callee);
    let mut c = name.walk();
    name.named_children(&mut c)
        .find(|n| n.kind() == "type_argument_list")?
        .named_child(0)
}

/// A written type's name: its last path segment, type arguments dropped
/// (`pkg.Acts` -> `Acts`, `Box<T>` -> `Box`, `List[int]` -> `List`).
fn type_name_of(text: &str) -> String {
    let base = text.split(['<', '[', '(']).next().unwrap_or(text).trim();
    last_segment(base).trim_start_matches('*').to_string()
}

/// The name of the PHP class (or trait or enum) `node` sits in.
fn php_enclosing_class(node: Node, source: &[u8]) -> Option<String> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if matches!(
            n.kind(),
            "class_declaration" | "trait_declaration" | "enum_declaration"
        ) {
            let name = n
                .child_by_field_name("name")?
                .utf8_text(source)
                .ok()?
                .trim();
            return (!name.is_empty()).then(|| name.to_string());
        }
        cur = n.parent();
    }
    None
}

/// The JS/TS class a node sits in, by name; `None` in an anonymous class.
fn js_enclosing_class(node: Node, source: &[u8]) -> Option<String> {
    let mut cur = node.parent();
    while let Some(n) = cur {
        if matches!(
            n.kind(),
            "class_declaration" | "abstract_class_declaration" | "class"
        ) {
            let name = n
                .child_by_field_name("name")?
                .utf8_text(source)
                .ok()?
                .trim();
            return (!name.is_empty()).then(|| name.to_string());
        }
        cur = n.parent();
    }
    None
}

/// The class a PHP `new C(…)` constructs, last segment (`new \\App\\C`
/// -> `C`); `None` for `new class { … }` or `new $name`.
fn php_new_class(node: Node, source: &[u8]) -> Option<String> {
    let mut c = node.walk();
    let n = node
        .named_children(&mut c)
        .find(|n| matches!(n.kind(), "name" | "qualified_name"))?;
    let t = n.utf8_text(source).ok()?.trim();
    let class = last_segment(t.trim_start_matches('\\'));
    (!class.is_empty()).then(|| class.to_string())
}

/// Route identity for a call: its own first string argument, or — when
/// it has none — the first string argument of an enclosing call.
///
/// The fallback is what makes axum work. `Router::route("/users",
/// get(list_users))` puts the handler inside `get(...)`, which carries
/// no path of its own; without inheriting the outer call's string the
/// entry node would be an anonymous `get`, and a list of anonymous
/// routes is not an attack-surface map.
fn route_for(call: Node, source: &[u8]) -> String {
    if let Some(s) = route_string_of(call, source) {
        return s;
    }
    let mut cur = call;
    // Two levels is enough for every builder chain in the inventory and
    // keeps an unrelated outer string from being claimed as a route.
    for _ in 0..2 {
        let Some(parent) = enclosing_call(cur) else {
            break;
        };
        if let Some(s) = route_string_of(parent, source) {
            return s;
        }
        cur = parent;
    }
    String::new()
}

/// Whether a JS/TS string names a source file by a relative path
/// (`home/page.tsx`), which no route does.
fn names_js_module(language: &str, s: &str) -> bool {
    matches!(language, "javascript" | "typescript")
        && !s.starts_with('/')
        && !s.contains("://")
        && [".tsx", ".jsx", ".ts", ".js"]
            .iter()
            .any(|e| s.ends_with(e))
}

/// HTTP method names a registration may write before its path: aiohttp's
/// `add_route("GET", "/x", h)` and `web.route("*", "/x", h)`, chi's
/// `Method("GET", "/x", h)`, httprouter's `Handle("GET", "/x", h)`. Upper
/// case only (and `*`, any method): a lower-case first string is as
/// likely a name (`tool("delete", "Delete a file", …)`).
const LEADING_METHOD_TOKENS: &[&str] = &[
    "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "TRACE", "*",
];

/// A call's route string: its first string argument, or the second when
/// the first is an HTTP method ([`LEADING_METHOD_TOKENS`]) and the second
/// is a URL path: the path is the route, not the method.
fn route_string_of(call: Node, source: &[u8]) -> Option<String> {
    let args = arguments_of(call)?;
    // Ruby's `get "/hidden" => "home#hidden"`: the first argument is a
    // pair whose string key is the path and whose value the target.
    if let Some(first) = args.named_child(0)
        && first.kind() == "pair"
        && let Some(key) = first.child_by_field_name("key")
        && is_kind(key, STRING_KINDS)
        && let Some(path) = string_within(key, source)
    {
        return Some(path);
    }
    let mut cursor = args.walk();
    let mut strings = args
        .named_children(&mut cursor)
        .filter_map(|a| string_within(a, source));
    let first = strings.next()?;
    if LEADING_METHOD_TOKENS.contains(&first.as_str())
        && let Some(path) = strings.next().filter(|p| is_url_path(p))
    {
        return Some(path);
    }
    Some(first)
}

/// The URL path among a call's own arguments.
pub(crate) fn path_argument(call: Node, source: &[u8]) -> Option<String> {
    route_string_of(call, source).filter(|p| is_url_path(p))
}

/// A string written as a URL path (`/users/{id}`), the only thing a
/// leading method gives way to: `Route(methods: ['GET', 'POST'])` and
/// `cors_origins="*", cors_methods=["get"]` keep their first string.
fn is_url_path(s: &str) -> bool {
    s.starts_with('/')
}

/// The HTTP method [`route_string_of`] stepped over, when it did.
fn leading_method_of(call: Node, source: &[u8]) -> Option<String> {
    let args = arguments_of(call)?;
    let mut cursor = args.walk();
    let mut strings = args
        .named_children(&mut cursor)
        .filter_map(|a| string_within(a, source));
    let first = strings.next()?;
    (LEADING_METHOD_TOKENS.contains(&first.as_str())
        && strings.next().is_some_and(|p| is_url_path(&p)))
    .then_some(first)
}

/// The route a chained registration inherits from a registrar call in
/// its receiver: Macaron's `m.Combo("/keys").Get(h).Post(h2)`, a
/// `router.route("/x").get(h)`. Only through registrar verbs, and at
/// most four calls deep.
fn receiver_route(ctx: &crate::ExtractCtx<'_>, call: Node, source: &[u8]) -> String {
    let mut cur = call;
    for _ in 0..4 {
        let Some(callee) = callee_of(cur) else { break };
        let Some(recv) = ["operand", "object", "receiver", "value"]
            .iter()
            .find_map(|f| callee.child_by_field_name(f))
        else {
            break;
        };
        if !recv.kind().contains("call") {
            break;
        }
        let verb = callee_of(recv)
            .and_then(|c| c.utf8_text(source).ok())
            .map(|t| last_segment(t.trim()).to_string())
            .unwrap_or_default();
        let builder = PATH_BUILDER_VERBS.contains(&verb.as_str());
        if verb.is_empty() || !(builder || ctx.is_registrar_verb(&verb)) {
            break;
        }
        if let Some(s) = string_arg_of(recv, source) {
            return s;
        }
        if builder {
            break;
        }
        cur = recv;
    }
    String::new()
}

/// Go's handler type conversions: `http.HandlerFunc(f)` makes `f` a
/// `Handler`, so inside another registration it is `f`, not a
/// registration of its own.
const GO_HANDLER_ADAPTERS: &[&str] = &["http.HandlerFunc"];

fn is_handler_adapter(ctx: &crate::ExtractCtx<'_>, callee: &str) -> bool {
    ctx.language == "go" && GO_HANDLER_ADAPTERS.contains(&callee)
}

/// Calls that only name a path for the registrations chained on them:
/// actix-web's `web::resource("/x").route(…)`/`.to(h)`, tide's
/// `app.at("/x").get(h)`. Their string is the route of a registration
/// whose receiver they are, though no rule registers through them.
pub(crate) const PATH_BUILDER_VERBS: &[&str] = &["resource", "at"];

/// The route of a registration nested in another's arguments whose
/// receiver names the path: actix-web's `web::resource("/x")
/// .route(web::post().to(h))`, where `to(h)` sits inside `route(…)`.
/// Two calls up, never out of a function body.
fn enclosing_receiver_route(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    source: &[u8],
) -> String {
    let mut cur = call;
    for _ in 0..2 {
        let Some(parent) = enclosing_call(cur) else {
            break;
        };
        let verb = callee_of(parent)
            .and_then(|c| c.utf8_text(source).ok())
            .map(|t| last_segment(t.trim()).to_string())
            .unwrap_or_default();
        if !ctx.is_registrar_verb(&verb) {
            break;
        }
        let r = receiver_route(ctx, parent, source);
        if !r.is_empty() {
            return r;
        }
        cur = parent;
    }
    String::new()
}

/// Whether a call's first argument is the empty string (`""`, `''`).
fn first_arg_is_empty_string(call: Node, source: &[u8]) -> bool {
    let Some(args) = arguments_of(call) else {
        return false;
    };
    let Some(mut first) = args.named_child(0) else {
        return false;
    };
    while matches!(first.kind(), "argument" | "value_argument")
        && first.named_child_count() == 1
    {
        let Some(inner) = first.named_child(0) else {
            break;
        };
        first = inner;
    }
    is_kind(first, STRING_KINDS)
        && first
            .utf8_text(source)
            .is_ok_and(|raw| unquote(raw).is_empty())
}

/// The route a registration names through a constant its file declares
/// (`r.GET(usersPath, h)` with `const usersPath = "/users"`,
/// `@app.get(USERS)` with `USERS = "/users"`): the constant's value when
/// every declaration of the name in the file agrees and it is a URL path.
/// A constant of another file is the pipeline's to read
/// ([`crate::ROUTE_CONSTANT_KIND`]). None is read in a minified file: its
/// reused short names are not constants, and a whole-file scan per call
/// there is quadratic.
fn constant_route(call: Node, source: &[u8]) -> Option<String> {
    let text = constant_argument(call, source)?;
    let (owner, name) = match text.rsplit_once(['.', ':']) {
        Some((owner, name)) => (Some(last_segment(owner.trim_end_matches(':'))), name),
        None => (None, text),
    };
    crate::route_constant(text, || {
        crate::route_constant_in(std::str::from_utf8(source).ok()?, owner, name)
    })
}

/// The first argument of `call` when it is written as a constant may be:
/// a name, or a path of them.
fn constant_argument<'s>(call: Node, source: &'s [u8]) -> Option<&'s str> {
    if on_minified_line(call, source) {
        return None;
    }
    let args = arguments_of(call)?;
    let mut first = args.named_child(0)?;
    while matches!(first.kind(), "argument" | "value_argument")
        && first.named_child_count() == 1
    {
        first = first.named_child(0)?;
    }
    let text = first.utf8_text(source).ok()?.trim();
    // A `$`-sigil name is a variable (PHP, Perl), never a constant.
    if text.is_empty()
        || text.starts_with(|c: char| c.is_ascii_digit() || c == '$')
        || !text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '.' || c == '$' || c == ':')
    {
        return None;
    }
    (!text.ends_with(['.', ':'])).then_some(text)
}

/// Whether `call` sits on a line longer than [`crate::MINIFIED_LINE_BYTES`],
/// reading at most that many bytes each way.
fn on_minified_line(call: Node, source: &[u8]) -> bool {
    let at = call.start_byte().min(source.len());
    let limit = crate::MINIFIED_LINE_BYTES;
    let back = source[at.saturating_sub(limit)..at]
        .iter()
        .rev()
        .position(|&b| b == b'\n')
        .unwrap_or(limit.min(at));
    let ahead = source[at..(at + limit).min(source.len())]
        .iter()
        .position(|&b| b == b'\n')
        .unwrap_or(limit.min(source.len() - at));
    back + ahead >= limit
}

/// The route identity a call carries, for plugins that do their own
/// argument walking and only need this part.
pub(crate) fn route_of(call: Node, source: &[u8]) -> String {
    let verb = callee_of(call)
        .and_then(|c| c.utf8_text(source).ok())
        .map(|t| last_segment(t.trim()).to_ascii_lowercase())
        .unwrap_or_default();
    if cgg_core::frameworks::rules::HTTP_ROUTE_VERBS.contains(&verb.as_str())
        && first_arg_is_empty_string(call, source)
    {
        return "/".to_string();
    }
    let r = route_for(call, source);
    if !r.is_empty() {
        return r;
    }
    builder_route(call, source)
        .or_else(|| {
            let mut cur = call;
            for _ in 0..2 {
                cur = enclosing_call(cur)?;
                if let Some(r) = builder_route(cur, source) {
                    return Some(r);
                }
            }
            None
        })
        .or_else(|| {
            cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                .contains(&verb.as_str())
                .then(|| constant_route(call, source))
                .flatten()
        })
        .unwrap_or_default()
}

/// The path a [`PATH_BUILDER_VERBS`] call in `call`'s receiver names
/// (`web::resource("/x").to(h)`), through the route verbs chained before
/// this one (tide's `app.at("/x").get(list).post(add)`).
fn builder_route(call: Node, source: &[u8]) -> Option<String> {
    let mut cur = call;
    for _ in 0..8 {
        let callee = callee_of(cur)?;
        let recv = ["operand", "object", "receiver", "value"]
            .iter()
            .find_map(|f| callee.child_by_field_name(f))?;
        if !recv.kind().contains("call") {
            return None;
        }
        // The callee's own name: its text holds the whole chain.
        let verb = callee_of(recv)?.utf8_text(source).ok()?;
        let verb = last_segment(verb.trim());
        if PATH_BUILDER_VERBS.contains(&verb) {
            return string_arg_of(recv, source);
        }
        if !cgg_core::frameworks::rules::HTTP_ROUTE_VERBS.contains(&verb) {
            return None;
        }
        cur = recv;
    }
    None
}

/// The [`crate::ROUTE_CONSTANT_KIND`] record of a handler call that takes
/// its path from a constant of the call around it: axum's
/// `.route(paths::USERS, get(users))`.
pub(crate) fn enclosing_route_constant(
    call: Node,
    source: &[u8],
    context: &str,
) -> Option<cgg_core::ViewRef> {
    let mut cur = call;
    for _ in 0..2 {
        cur = enclosing_call(cur)?;
        let verb = callee_of(cur)?.utf8_text(source).ok()?;
        let named = arguments_of(cur).is_some_and(|a| a.named_child_count() > 1);
        if named
            && cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                .contains(&last_segment(verb.trim()))
            && let Some(constant) = constant_argument(cur, source)
        {
            let route = constant_route(cur, source).unwrap_or_default();
            return Some(route_constant_ref(cur, constant, context, &route));
        }
    }
    None
}

fn route_constant_ref(
    call: Node,
    constant: &str,
    context: &str,
    route: &str,
) -> cgg_core::ViewRef {
    cgg_core::ViewRef {
        kind: crate::ROUTE_CONSTANT_KIND.to_string(),
        name: constant.to_string(),
        site_line: (call.start_position().row as u32) + 1,
        site_byte: call.start_byte() as u32,
        detail: format!("{}\n{context}\n{route}", call.end_byte()),
    }
}

/// Nearest enclosing call expression, stopping at any function body so
/// we never traverse out of the expression we are describing.
fn enclosing_call<'t>(node: Node<'t>) -> Option<Node<'t>> {
    let mut cur = node.parent()?;
    loop {
        if cur.kind().contains("call") || cur.kind() == "method_invocation" {
            return Some(cur);
        }
        if is_kind(cur, CLOSURE_KINDS)
            || cur.kind().contains("function_definition")
            || cur.kind().contains("function_declaration")
            || cur.kind() == "function_item"
            || cur.kind() == "method_declaration"
        {
            return None;
        }
        cur = cur.parent()?;
    }
}

/// Capture the argument slots of a registration-shaped call.
///
/// `context` is the callee as written (`app.get`, `Route::get`,
/// `HandleFunc`); it lands on every emitted record so the framework rule
/// engine can ask which call this was. Returns an empty vector for calls
/// with no reference-shaped or string-shaped arguments, which is the
/// overwhelming majority — this pass adds records only where a handoff
/// could plausibly be happening.
pub(crate) fn capture(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    source: &[u8],
    context: &str,
) -> Captured {
    let mut captured = Captured::default();
    let out = &mut captured.refs;
    let fac = &mut captured.factories;
    // Only calls whose verb some framework rule could match. Without
    // this gate every `foo(x)` in the tree pays for an argument scan and
    // contributes an inert record — measured on TypeORM that was the
    // whole of a 74% slowdown.
    if !admits_call(ctx, context, call, source)
        || !named_registration_ok(ctx.language, context, call, source)
    {
        return captured;
    }
    let _s = cgg_core::profile::span("extract::registrar-capture");
    let Some(args) = arguments_of(call) else {
        return captured;
    };
    if let Some(slots) = cgg_core::frameworks::rules::callback_slots(
        ctx.language,
        last_segment(context.trim()),
    ) {
        // A method of that name is the program's own.
        if call.kind() == "function_call_expression" {
            capture_callback_slots(ctx, args, source, context, slots, &mut captured);
        }
        return captured;
    }
    if let Some(target) = through_wrapper(ctx, call, source, context) {
        let whole = curried_outer(call).unwrap_or(call);
        captured.view_refs.push(wrapper_site(target, whole));
    }
    // C# `app.MapHub<ChatHub>("/chat")`: the hub is the type argument.
    if cgg_core::frameworks::rules::registrars_take_type_arguments(ctx.language)
        .contains(&last_segment(context.trim()))
        && let Some(arg) = callee_of(call).and_then(type_argument)
        && let Ok(text) = arg.utf8_text(source)
    {
        out.push(RefRecord {
            slot: cgg_core::QUALIFIER_SLOT.to_string(),
            ..value_record(
                &type_name_of(text),
                (arg.start_position().row as u32) + 1,
                arg.start_byte() as u32,
                context,
                &route_for(call, source),
            )
        });
    }
    // `app.UseMiddleware(typeof(Audit))`: so is a type literal's.
    if cgg_core::frameworks::rules::registrars_take_type_arguments(ctx.language)
        .contains(&last_segment(context.trim()))
        && let Some(first) = args.named_child(0)
        && let Ok(text) = first.utf8_text(source)
        && let Some(ty) = text
            .trim()
            .strip_prefix("typeof(")
            .and_then(|t| t.strip_suffix(')'))
    {
        out.push(RefRecord {
            slot: cgg_core::QUALIFIER_SLOT.to_string(),
            ..value_record(
                &type_name_of(ty),
                (first.start_position().row as u32) + 1,
                first.start_byte() as u32,
                context,
                "",
            )
        });
        return captured;
    }
    if matches!(ctx.language, "javascript" | "typescript") {
        let verb = last_segment(context.trim());
        if verb == "resource" {
            captured
                .view_refs
                .extend(resource_actions(call, args, source));
        }
        if cgg_core::frameworks::rules::JS_MODULE_LOADERS.contains(&verb) {
            let mut c = args.walk();
            for arg in args.named_children(&mut c) {
                if let Some(module) = loaded_module(arg, source) {
                    out.push(RefRecord {
                        name: module,
                        receiver_hint: STRING_REF_HINT.to_string(),
                        site_line: (arg.start_position().row as u32) + 1,
                        site_byte: arg.start_byte() as u32,
                        context: context.to_string(),
                        ..RefRecord::default()
                    });
                }
            }
        }
    }
    // `r.Handle("/x", http.HandlerFunc(f))`: the conversion is the
    // handler of the registration around it, which captures `f` itself.
    if is_handler_adapter(ctx, context.trim())
        && enclosing_call(call).is_some_and(|outer| {
            callee_of(outer)
                .and_then(|c| c.utf8_text(source).ok())
                .is_some_and(|t| ctx.is_registrar_verb(last_segment(t.trim())))
        })
    {
        return captured;
    }
    let http_verb = cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
        .contains(&last_segment(context.trim()).to_ascii_lowercase().as_str());
    // `v.GET("", h)`: the empty route is the group's own path (`/` at the
    // top), never a later string.
    let empty_first = http_verb && first_arg_is_empty_string(call, source);
    let mut route = if empty_first {
        "/".to_string()
    } else {
        route_for(call, source)
    };
    if route.is_empty() {
        route = receiver_route(ctx, call, source);
    }
    if route.is_empty() {
        route = enclosing_receiver_route(ctx, call, source);
    }
    if route.is_empty()
        && http_verb
        && let Some(constant) = constant_argument(call, source)
    {
        route = constant_route(call, source).unwrap_or_default();
        // A closure written in place is routed by its plugin, from the
        // call's strings alone; a constant of another file by neither.
        if args.named_child_count() > 1
            && (route.is_empty() || !inline_closures(call).is_empty())
        {
            captured
                .view_refs
                .push(route_constant_ref(call, constant, context, &route));
        }
    }
    // `this.schedule(60, "cleanup")`: the string names a member of the
    // enclosing class, not a route.
    if matches!(ctx.language, "javascript" | "typescript")
        && cgg_core::frameworks::rules::JS_MEMBER_NAMING_CALLS.contains(&context.trim())
    {
        if let Some(class) = js_enclosing_class(call, source) {
            let mut c = args.walk();
            for arg in args.named_children(&mut c) {
                let Some(m) = string_within(arg, source).filter(|m| {
                    m.chars()
                        .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                }) else {
                    continue;
                };
                out.push(RefRecord {
                    name: format!("{class}::{m}"),
                    receiver_hint: STRING_REF_HINT.to_string(),
                    site_line: (arg.start_position().row as u32) + 1,
                    site_byte: arg.start_byte() as u32,
                    context: context.to_string(),
                    ..RefRecord::default()
                });
                break;
            }
        }
        return captured;
    }
    // `add_route("GET", "/x", h)`: the method before the path is neither
    // the route nor a handler string.
    let mut method = leading_method_of(call, source);
    let mut seen_first_string = false;
    let arg_count = {
        let mut c = args.walk();
        args.named_children(&mut c).count()
    };

    // A curried test modifier's own arguments are its table or condition
    // (`it.each([{ send: f }])(…)`, `test.skipIf(c)(…)`), never handlers:
    // only the outer call's are.
    let modifier = matches!(ctx.language, "javascript" | "typescript")
        && cgg_core::frameworks::rules::HARNESS_CHAINED_ONLY
            .contains(&last_segment(context.trim()))
        && curried_outer(call).is_some();
    let mut cursor = args.walk();
    for arg in args.named_children(&mut cursor).filter(|_| !modifier) {
        let line = (arg.start_position().row as u32) + 1;
        let byte = arg.start_byte() as u32;

        if let Some(s) = string_within(arg, source) {
            // The first string is the route itself, already captured;
            // later ones may name the handler (`'photos#index'`).
            //
            // Unless it is the *only* argument: `new Worker('./w.js')`
            // is shape F, where the identity and the target are the same
            // string. Dropping it would leave the worker module with no
            // caller at all — the case where an entire file reads as
            // dead.
            if !seen_first_string && method.as_deref() == Some(s.as_str()) {
                method = None;
                continue;
            }
            if !seen_first_string && (s == route || empty_first) && arg_count > 1 {
                seen_first_string = true;
                // React Router's `layout("mail/layout.tsx", [ … ])`: the
                // one string is the module, whose path is no URL.
                if !names_js_module(ctx.language, &s) {
                    continue;
                }
            }
            out.push(RefRecord {
                property_read: false,
                arg_labels: Vec::new(),
                arg_type: None,
                from_macro_arg: false,
                path_receiver: false,
                dot_call: false,
                arrow: false,
                macro_call: false,
                invocant: false,
                implicit_receiver: false,
                loose_self: false,
                not_def: None,
                arity: None,
                value_ref: false,
                constructs: false,
                paren_less: false,
                typed_receiver: false,
                weak_receiver_type: false,
                name: s,
                receiver_hint: STRING_REF_HINT.to_string(),
                site_line: line,
                site_byte: byte,
                context: context.to_string(),
                route: route.clone(),
                kwargs: Vec::new(),
                retyped_receiver: false,
                receiver_module: None,
                name_arg: String::new(),
                slot: String::new(),
                kotlin: None,
            });
            continue;
        }

        collect_value_refs(ctx, arg, source, context, &route, line, out, fac, 0);
    }
    // A curried registrar (`app.route("/x")(view)`, `mcp.tool()(f)`,
    // `register_for_llm(d)(f)`): the call this one is the callee of takes
    // the handler. Its arguments are captured as this registration's,
    // with this call's route. The outer call's own turn names no callee
    // and captures nothing.
    if let Some(outer) = curried_outer(call)
        && let Some(outer_args) = arguments_of(outer)
    {
        let mut c = outer_args.walk();
        for arg in outer_args.named_children(&mut c) {
            if string_within(arg, source).is_some() {
                continue;
            }
            let line = (arg.start_position().row as u32) + 1;
            collect_value_refs(ctx, arg, source, context, &route, line, out, fac, 0);
        }
    }
    let name = name_arg_of(call, source);
    if !name.is_empty() {
        for r in out.iter_mut().chain(fac.iter_mut().map(|f| &mut f.record)) {
            r.name_arg = name.clone();
        }
    }
    // A module-level function or a method handing one of its own parameters to this
    // registrar is a registrar wrapper: its callers register through it.
    // Not a call of the parameter itself (`handler(ctx, msg)` where some
    // rule's verb is `handler`).
    // A parameter forwarded as the first argument is a key far more
    // often than a handler (`cache.get(key)`, `agent.post(url)`): a
    // wrapper forwards its callback after the path or name.
    // It is handed over as an argument of its own (`app.get(p, h)`,
    // `add_url_rule(p, view_func=f)`), not inside one (`axios.get(url,
    // { params: { id } })`).
    // Not in a minified file: its short names say nothing, and every file
    // calling a wrapper is read a second time (a bundled package manager
    // took 1.8 s of a 6 s run).
    let forwarded = |name: &str| -> bool {
        let Some(args) = arguments_of(call) else {
            return false;
        };
        let mut c = args.walk();
        args.named_children(&mut c).skip(1).any(|a| {
            let v = match a.kind() {
                "keyword_argument" => a.child_by_field_name("value"),
                "argument" => a.named_child(0),
                _ => Some(a),
            };
            v.and_then(|v| v.utf8_text(source).ok())
                .is_some_and(|t| t.trim() == name)
        })
    };
    let bare_value = |r: &RefRecord| {
        r.receiver_hint == VALUE_REF_HINT
            && r.receiver_module.is_none()
            && r.slot != cgg_core::QUALIFIER_SLOT
    };
    if matches!(ctx.language, "python" | "javascript" | "typescript" | "go")
        && out.iter().any(bare_value)
        && !on_minified_line(call, source)
        && let Some((wrapper, params)) = enclosing_wrapper(ctx, call, source)
        && !params.iter().any(|p| {
            p == last_segment(context)
                || context.split(['.', ':']).next() == Some(p.as_str())
        })
        && out
            .iter()
            .any(|r| bare_value(r) && params.contains(&r.name) && forwarded(&r.name))
    {
        captured.view_refs.push(cgg_core::ViewRef {
            kind: crate::REGISTRAR_WRAPPER_KIND.to_string(),
            name: wrapper,
            site_line: (call.start_position().row as u32) + 1,
            site_byte: call.start_byte() as u32,
            detail: context.to_string(),
        });
    }
    captured
}

/// What the calls chained on a JS/TS `resource(…)` leave of its actions
/// ([`crate::RESOURCE_ACTIONS_KIND`]).
fn resource_actions(call: Node, args: Node, source: &[u8]) -> Vec<cgg_core::ViewRef> {
    let mut out = Vec::new();
    let mut cur = call;
    while let Some(outer) = cur
        .parent()
        .filter(|m| {
            m.kind() == "member_expression"
                && m.child_by_field_name("object")
                    .is_some_and(|o| o.id() == cur.id())
        })
        .and_then(|m| m.parent())
        .filter(|c| c.kind() == "call_expression")
    {
        let verb = callee_of(outer)
            .and_then(|f| f.child_by_field_name("property"))
            .and_then(|p| p.utf8_text(source).ok())
            .unwrap_or("");
        let named: Vec<String> = arguments_of(outer)
            .and_then(|a| a.named_child(0))
            .filter(|a| a.kind() == "array")
            .map(|a| {
                let mut c = a.walk();
                a.named_children(&mut c)
                    .filter_map(|s| string_within(s, source))
                    .collect()
            })
            .unwrap_or_default();
        if verb == "apiOnly" || matches!(verb, "only" | "except") && !named.is_empty() {
            out.push(cgg_core::ViewRef {
                kind: crate::RESOURCE_ACTIONS_KIND.to_string(),
                name: verb.to_string(),
                site_line: (outer.start_position().row as u32) + 1,
                site_byte: args.start_byte() as u32,
                detail: std::iter::once(args.end_byte().to_string())
                    .chain(named)
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
        }
        cur = outer;
    }
    out
}

/// The module an argument of a JS/TS module loader names by a computed
/// path, relative to the file: `path.join(__dirname, "a", "w.js")` and
/// `new URL("./w.mjs", import.meta.url)`, one of them held by a variable,
/// or an option's `filename` (Piscina). A literal is the caller's.
fn loaded_module(arg: Node, source: &[u8]) -> Option<String> {
    match arg.kind() {
        "object" => {
            let mut c = arg.walk();
            let value = arg
                .named_children(&mut c)
                .filter(|p| p.kind() == "pair")
                .find(|p| {
                    p.child_by_field_name("key")
                        .and_then(|k| k.utf8_text(source).ok())
                        .is_some_and(|k| unquote(k) == "filename")
                })?
                .child_by_field_name("value")?;
            string_within(value, source)
                .filter(|s| s.starts_with("./") || s.starts_with("../"))
                .or_else(|| module_path(value, source, 0))
        }
        "string" => None,
        _ => module_path(arg, source, 0),
    }
}

fn module_path(node: Node, source: &[u8], depth: u8) -> Option<String> {
    if depth > 3 {
        return None;
    }
    let text = |n: Node| n.utf8_text(source).ok().unwrap_or("").trim().to_string();
    let here = |n: Node| {
        matches!(
            text(n).as_str(),
            "__dirname" | "import.meta.dirname" | "import.meta.dir"
        )
    };
    let below = |rest: &str| {
        let rest = rest.trim_start_matches('/');
        let rest = rest.strip_prefix("./").unwrap_or(rest);
        match rest {
            "" => None,
            up if up.starts_with("../") => Some(up.to_string()),
            _ => Some(format!("./{rest}")),
        }
    };
    match node.kind() {
        // `new URL("./w.js", import.meta.url)`.
        "new_expression" => {
            let args = arguments_of(node)?;
            (text(callee_of(node)?) == "URL"
                && args
                    .named_child(1)
                    .is_some_and(|b| text(b) == "import.meta.url"))
            .then(|| string_within(args.named_child(0)?, source))
            .flatten()
            .filter(|s| !s.contains("://") && !s.starts_with('/'))
            .and_then(|s| below(&s))
        }
        "call_expression" => {
            let args = arguments_of(node)?;
            let first = args.named_child(0)?;
            match last_segment(&text(callee_of(node)?)) {
                "join" | "resolve" if here(first) => {
                    let mut c = args.walk();
                    let parts: Option<Vec<String>> = args
                        .named_children(&mut c)
                        .skip(1)
                        .map(|a| string_within(a, source))
                        .collect();
                    let parts = parts.filter(|p| !p.is_empty())?;
                    if parts.iter().skip(1).any(|p| p.starts_with('/')) {
                        return None;
                    }
                    below(&parts.join("/"))
                }
                // `require.resolve("./w")`.
                "resolve" if args.named_child_count() == 1 => {
                    string_within(first, source)
                        .filter(|s| s.starts_with("./") || s.starts_with("../"))
                }
                "fileURLToPath" | "pathToFileURL" => {
                    module_path(first, source, depth + 1)
                }
                _ => None,
            }
        }
        // `__dirname + "/w.js"`.
        "binary_expression" => {
            let (l, r) = (
                node.child_by_field_name("left")?,
                node.child_by_field_name("right")?,
            );
            (here(l) && text(node.child_by_field_name("operator")?) == "+")
                .then(|| string_within(r, source))
                .flatten()
                .filter(|s| s.starts_with('/'))
                .and_then(|s| below(&s))
        }
        "template_string" => {
            let t = text(node);
            let rest = t.strip_prefix("`${__dirname}/")?.strip_suffix('`')?;
            (!rest.contains("${")).then(|| below(rest)).flatten()
        }
        // `new URL(…).href`, `.pathname`.
        "member_expression" => {
            let prop = text(node.child_by_field_name("property")?);
            matches!(prop.as_str(), "href" | "pathname")
                .then(|| node.child_by_field_name("object"))
                .flatten()
                .and_then(|o| module_path(o, source, depth + 1))
        }
        // A constant declared around the call.
        "identifier" => {
            let name = text(node);
            let mut scope = node.parent();
            while let Some(s) = scope {
                if matches!(s.kind(), "statement_block" | "program") {
                    let mut c = s.walk();
                    for d in s.named_children(&mut c) {
                        let d = match d.kind() {
                            "export_statement" => d.child_by_field_name("declaration"),
                            _ => Some(d),
                        };
                        let Some(d) = d.filter(|d| {
                            d.kind() == "lexical_declaration"
                                && text(*d).starts_with("const")
                        }) else {
                            continue;
                        };
                        let mut dc = d.walk();
                        for v in d.named_children(&mut dc) {
                            if v.child_by_field_name("name")
                                .is_some_and(|n| text(n) == name)
                            {
                                return module_path(
                                    v.child_by_field_name("value")?,
                                    source,
                                    depth + 1,
                                );
                            }
                        }
                    }
                }
                scope = s.parent();
            }
            None
        }
        _ => None,
    }
}

/// The module-level function (`name`) or method (`Class::name`) a
/// registrar call sits in, with its parameter names, in the languages
/// whose wrappers are followed (Python, JS/TS, Go). `None` inside a
/// nested function or a closure, and at module level.
fn enclosing_wrapper(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    source: &[u8],
) -> Option<(String, Vec<String>)> {
    let text = |n: Node| n.utf8_text(source).ok().map(|t| t.trim().to_string());
    let mut cur = call.parent()?;
    let (func, name) = loop {
        match (ctx.language, cur.kind()) {
            ("python", "function_definition") => {
                // The name of a module-level function or of a method.
                let named = |f: Node| -> Option<String> {
                    let mut up = f.parent()?;
                    if up.kind() == "decorated_definition" {
                        up = up.parent()?;
                    }
                    let name = text(f.child_by_field_name("name")?)?;
                    if up.kind() == "module" {
                        return Some(name);
                    }
                    let class = up.parent().filter(|c| c.kind() == "class_definition")?;
                    Some(format!(
                        "{}::{name}",
                        text(class.child_by_field_name("name")?)?
                    ))
                };
                if let Some(name) = named(cur) {
                    break (cur, name);
                }
                // A decorator factory: `def route(path): def deco(f):
                // app.add_url_rule(path, view_func=f)`. The inner
                // function's parameter is the decorated function; the
                // outer one is what a `def` is decorated with.
                let outer = cur.parent().filter(|b| b.kind() == "block")?.parent()?;
                if outer.kind() != "function_definition" {
                    return None;
                }
                break (cur, named(outer)?);
            }
            ("python", "lambda" | "class_definition") => return None,
            (
                "javascript" | "typescript",
                "function_declaration" | "generator_function_declaration",
            ) => {
                let up = cur.parent()?;
                if !matches!(up.kind(), "program" | "export_statement") {
                    return None;
                }
                break (cur, text(cur.child_by_field_name("name")?)?);
            }
            (
                "javascript" | "typescript",
                "arrow_function" | "function_expression" | "function",
            ) => {
                // A class's `addRoute = (p, h) => this.app.get(p, h)`.
                if let Some(field) = cur.parent().filter(|p| {
                    matches!(p.kind(), "public_field_definition" | "field_definition")
                }) {
                    let name = field
                        .child_by_field_name("name")
                        .or_else(|| field.child_by_field_name("property"))?;
                    break (
                        cur,
                        format!("{}::{}", js_class_of(field, source)?, text(name)?),
                    );
                }
                // `const addRoute = (p, h) => app.get(p, h)` at module level.
                let decl = cur.parent().filter(|p| p.kind() == "variable_declarator")?;
                let list = decl.parent()?;
                let top = list.parent()?;
                if !matches!(list.kind(), "lexical_declaration" | "variable_declaration")
                    || !matches!(top.kind(), "program" | "export_statement")
                {
                    return None;
                }
                break (cur, text(decl.child_by_field_name("name")?)?);
            }
            ("javascript" | "typescript", "method_definition") => {
                let name = text(cur.child_by_field_name("name")?)?;
                break (cur, format!("{}::{name}", js_class_of(cur, source)?));
            }
            ("go", "function_declaration") => {
                break (cur, text(cur.child_by_field_name("name")?)?);
            }
            ("go", "method_declaration") => {
                let recv = cur.child_by_field_name("receiver")?.named_child(0)?;
                let ty = text(recv.child_by_field_name("type")?)?;
                let ty = ty.trim_start_matches('*');
                let owner = ty.split('[').next().unwrap_or(ty).trim();
                let name = text(cur.child_by_field_name("name")?)?;
                break (cur, format!("{owner}::{name}"));
            }
            ("go", "func_literal") => return None,
            ("python" | "javascript" | "typescript" | "go", _) => {}
            _ => return None,
        }
        cur = cur.parent()?;
    };
    let params = func.child_by_field_name("parameters")?;
    let mut names = Vec::new();
    let mut c = params.walk();
    for p in params.named_children(&mut c) {
        match p.kind() {
            "identifier" => names.extend(text(p)),
            // Go `h, g http.HandlerFunc`: every name before the type, when
            // the type is a function or names a handler (not
            // `ctx context.Context`, `id string`, `db *gorm.DB`).
            "parameter_declaration" => {
                let handler_typed = p.child_by_field_name("type").is_some_and(|t| {
                    t.kind() == "function_type"
                        || t.utf8_text(source).is_ok_and(|ty| {
                            // `mcp.ToolHandlerFor[In, Out]` without its
                            // type arguments.
                            let ty = ty.split('[').next().unwrap_or(ty);
                            let last = last_segment(ty.trim_start_matches('*'));
                            last.contains("Handler") || last.contains("Func")
                        })
                });
                if !handler_typed {
                    continue;
                }
                let mut pc = p.walk();
                names.extend(p.children_by_field_name("name", &mut pc).filter_map(&text));
            }
            // Python `h: Callable`, `h=None`; JS/TS `h: Handler`, `h = f`.
            _ => {
                let first = p
                    .child_by_field_name("name")
                    .or_else(|| p.child_by_field_name("pattern"))
                    .or_else(|| p.child_by_field_name("left"))
                    .or_else(|| p.named_child(0));
                if let Some(n) = first.filter(|n| n.kind() == "identifier") {
                    names.extend(text(n));
                }
            }
        }
    }
    // `self.app.add_url_rule(…)` calls through the instance, not through a
    // parameter the caller passes.
    if ctx.language == "python"
        && name.contains("::")
        && names
            .first()
            .is_some_and(|n| matches!(n.as_str(), "self" | "cls"))
    {
        names.remove(0);
    }
    (!names.is_empty() && last_segment(&name).len() >= 3).then_some((name, names))
}

/// The name of the class whose body holds the JS/TS member `member`.
fn js_class_of(member: Node, source: &[u8]) -> Option<String> {
    let class = member
        .parent()
        .filter(|b| b.kind() == "class_body")?
        .parent()?;
    let name = class.child_by_field_name("name")?.utf8_text(source).ok()?;
    Some(name.trim().to_string())
}

/// What [`capture`] records for one registration: the handler values and
/// strings (`refs`, extended into `FileFacts::references`) and the calls
/// written as handlers (`factories`, `FileFacts::handler_factories`).
#[derive(Default)]
pub(crate) struct Captured {
    pub(crate) refs: Vec<RefRecord>,
    pub(crate) factories: Vec<HandlerFactory>,
    /// The registrar wrapper the call sits in, if it is one
    /// ([`crate::REGISTRAR_WRAPPER_KIND`]), the one it calls
    /// ([`crate::WRAPPER_SITE_KIND`]), and a route it writes as a constant
    /// ([`crate::ROUTE_CONSTANT_KIND`]).
    pub(crate) view_refs: Vec<cgg_core::ViewRef>,
}

impl Captured {
    /// Hand both parts to the file's facts.
    pub(crate) fn into_facts(self, facts: &mut cgg_core::FileFacts) {
        facts.references.extend(self.refs);
        facts.handler_factories.extend(self.factories);
        facts.view_refs.extend(self.view_refs);
    }
}

/// File-level aliases of a registrar: `const useAction = useCopilotAction
/// as any;` (JS/TS, `as`/`satisfies`/`!`/parentheses peeled), `tool =
/// mcp.tool` (Python). Local name → the registrar as written, for every
/// alias whose target passes the registrar gate, so a call through the
/// alias is captured as a call of the registrar.
pub(crate) fn file_aliases(
    ctx: &crate::ExtractCtx<'_>,
    root: Node,
    source: &[u8],
) -> std::collections::HashMap<String, String> {
    let mut out = std::collections::HashMap::new();
    let mut cursor = root.walk();
    for stmt in root.named_children(&mut cursor) {
        let stmt = if stmt.kind() == "export_statement" {
            match stmt.child_by_field_name("declaration") {
                Some(d) => d,
                None => continue,
            }
        } else {
            stmt
        };
        let mut pairs: Vec<(Node, Node)> = Vec::new();
        match stmt.kind() {
            "lexical_declaration" | "variable_declaration" => {
                let mut c = stmt.walk();
                for d in stmt.named_children(&mut c) {
                    if d.kind() == "variable_declarator"
                        && let (Some(n), Some(v)) = (
                            d.child_by_field_name("name"),
                            d.child_by_field_name("value"),
                        )
                    {
                        pairs.push((n, v));
                    }
                }
            }
            "expression_statement" => {
                if let Some(a) = stmt.named_child(0)
                    && a.kind() == "assignment"
                    && let (Some(n), Some(v)) = (
                        a.child_by_field_name("left"),
                        a.child_by_field_name("right"),
                    )
                {
                    pairs.push((n, v));
                }
            }
            _ => {}
        }
        for (name, mut value) in pairs {
            if name.kind() != "identifier" {
                continue;
            }
            while matches!(
                value.kind(),
                "as_expression"
                    | "satisfies_expression"
                    | "non_null_expression"
                    | "parenthesized_expression"
                    | "type_assertion"
            ) {
                match value.named_child(0) {
                    Some(v) => value = v,
                    None => break,
                }
            }
            if !matches!(
                value.kind(),
                "identifier" | "member_expression" | "attribute"
            ) {
                continue;
            }
            let (Ok(local), Ok(target)) =
                (name.utf8_text(source), value.utf8_text(source))
            else {
                continue;
            };
            if local != target && admits(ctx, target) {
                out.insert(local.to_string(), target.to_string());
            }
        }
    }
    out
}

/// Keys whose string value names what a registration registers, rather
/// than describing it: what a model calls a tool by.
const NAME_KEYS: &[&str] = &["name", "id", "uri"];

/// How deep [`name_arg_of`] looks into option containers: an options
/// object in argument position, and one level of nesting below it
/// (`&mcp.Tool{Name: "x"}` is a unary over a composite literal over its
/// literal value).
const NAME_ARG_DEPTH: u8 = 4;

/// The string a registration call passes under a `name`, `id` or `uri`
/// key — Python `name="x"`, a JS/TS options object `{ name: "x" }`, a
/// Kotlin/Swift/C#/PHP labelled argument, Ruby `name: "x"`, a Go keyed
/// element `Name: "x"` — or empty when it passes none.
///
/// Read by `tool`-kind rules only, through [`RefRecord::name_arg`]: the
/// first string argument names a route, but a tool registration's first
/// string is as often its description or a model id.
pub(crate) fn name_arg_of(call: Node, source: &[u8]) -> String {
    let Some(args) = arguments_of(call) else {
        return String::new();
    };
    keyed_name_in(args, source, 0)
        .or_else(|| keyed_by(call, source))
        .unwrap_or_default()
}

/// The key a registration is the value of: the Vercel AI SDK's `tools: {
/// getWeather: tool({ execute }) }` registers the tool `getWeather`.
fn keyed_by(call: Node, source: &[u8]) -> Option<String> {
    // A JS/TS object's pair (a Python dict's sits in a `dictionary`).
    let pair = call.parent().filter(|p| {
        p.kind() == "pair" && p.parent().is_some_and(|o| o.kind() == "object")
    })?;
    pair.child_by_field_name("value")
        .filter(|v| v.id() == call.id())?;
    let key = pair.child_by_field_name("key")?;
    if !matches!(key.kind(), "property_identifier" | "string") {
        return None;
    }
    let k = unquote(key.utf8_text(source).ok()?);
    (!k.is_empty()
        && k.len() <= 80
        && k.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | '.')))
    .then_some(k)
}

pub(crate) fn keyed_name_in(node: Node, source: &[u8], depth: u8) -> Option<String> {
    keyed_in(node, source, depth, NAME_KEYS)
}

/// [`keyed_name_in`] for the keys `keys` (compared ignoring case).
pub(crate) fn keyed_in(
    node: Node,
    source: &[u8],
    depth: u8,
    keys: &[&str],
) -> Option<String> {
    if depth > NAME_ARG_DEPTH {
        return None;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if let Some(v) = keyed_value(child, source, keys) {
            return Some(v);
        }
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        // Containers only: never into a nested call, a closure body or
        // another statement, where a `name` belongs to something else.
        if matches!(
            child.kind(),
            "object"
                | "dictionary"
                | "hash"
                | "argument"
                | "arguments"
                | "unary_expression"
                | "composite_literal"
                | "literal_value"
                | "literal_element"
                | "object_creation_expression"
                | "anonymous_object_creation_expression"
                | "initializer_expression"
                | "array_creation_expression"
        ) && let Some(v) = keyed_in(child, source, depth + 1, keys)
        {
            return Some(v);
        }
    }
    None
}

/// `key: "value"` / `key="value"` in any grammar's keyed-slot node,
/// when the key is one of [`NAME_KEYS`] (case-insensitively: Go writes
/// `Name`).
fn keyed_value(node: Node, source: &[u8], keys: &[&str]) -> Option<String> {
    if !matches!(
        node.kind(),
        "keyword_argument"
            | "pair"
            | "value_argument"
            | "argument"
            | "keyed_element"
            | "named_argument"
            | "labeled_argument"
            | "assignment_expression"
            | "assignment"
    ) {
        return None;
    }
    let mut cursor = node.walk();
    let parts: Vec<Node> = node.named_children(&mut cursor).collect();
    if parts.len() < 2 {
        return None;
    }
    let key_node = node
        .child_by_field_name("name")
        .or_else(|| node.child_by_field_name("key"))
        .or_else(|| node.child_by_field_name("left"))
        .unwrap_or(parts[0]);
    let key = key_node.utf8_text(source).ok()?;
    let key = unquote(
        key.trim()
            .trim_end_matches([':', '='])
            .trim()
            .trim_start_matches(':'),
    );
    if !keys.iter().any(|k| k.eq_ignore_ascii_case(&key)) {
        return None;
    }
    let value = node
        .child_by_field_name("value")
        .or_else(|| node.child_by_field_name("right"))
        .unwrap_or(parts[parts.len() - 1]);
    if value.id() == key_node.id() {
        return None;
    }
    string_within(value, source).or_else(|| {
        // Go wraps both sides of a keyed element in `literal_element`.
        let inner = value.named_child(0)?;
        (value.named_child_count() == 1)
            .then(|| string_within(inner, source))
            .flatten()
    })
}

/// Value references in the argument slots of an *ordinary* call.
///
/// [`capture`] is gated to verbs some framework rule could match,
/// because computing a route and scanning strings for every call in a
/// tree was measured as the whole of a 74% slowdown on TypeORM. But a
/// function passed as a value is not a framework concern:
/// `callback=_validate_key` in a click decorator,
/// `event.listen(cls, "before_update", cls._updated_at)`,
/// `staticmethod(_lazy_sha1)`, `synonym(descriptor=property(_get, _set))`.
/// No rule registers those verbs, yet each reference is the only thing
/// keeping its target alive. Measured across flask, httpie, black,
/// flaskbb and dispatch, their absence produced 28 of 45 false
/// positives in the dead-code top band.
///
/// So this pass runs ungated but does strictly less than [`capture`]:
/// no route, no string references, value references only. Strings are
/// both what made the registrar path expensive and what makes it
/// framework-specific; a bare identifier in argument position is
/// neither.
pub(crate) fn capture_value_refs(
    ctx: &crate::ExtractCtx<'_>,
    call: Node,
    source: &[u8],
    context: &str,
) -> Vec<RefRecord> {
    // Registrar verbs already went through `capture`, which emits a
    // superset of this. Running both would duplicate every record.
    // So did a curried registration's outer call (`app.route("/x")(v)`),
    // on its inner call's turn.
    if admits_call(ctx, context, call, source) || curried_inner_admits(ctx, call, source)
    {
        return Vec::new();
    }
    let Some(args) = arguments_of(call) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut cursor = args.walk();
    for arg in args.named_children(&mut cursor) {
        // A string in an ordinary call is data, not a handler name.
        // Only the framework rules can tell `'photos#index'` from a
        // log message, and they are not consulted here.
        if string_within(arg, source).is_some() {
            continue;
        }
        let line = (arg.start_position().row as u32) + 1;
        collect_value_refs(
            ctx,
            arg,
            source,
            context,
            "",
            line,
            &mut out,
            &mut Vec::new(),
            0,
        );
    }
    // `collect_value_refs` still mints string refs from inside
    // containers (`[C::class, 'method']`). Those belong to the gated
    // path; drop them so this pass cannot manufacture a routing claim.
    out.retain(|r| r.receiver_hint == VALUE_REF_HINT);
    out
}

/// Value references in a single value position that is not an argument
/// slot — the right-hand side of an assignment, most often.
///
/// A dispatch table (`DAEMONIZED_TASKS = {'check_status': _check_status}`),
/// a class-level filter map (`_FILTERS = {Post: _post_clause}`) or a
/// plain alias (`__setitem__ = _fail`) names its targets somewhere
/// [`capture_value_refs`] never looks, because no call encloses them.
/// Measured on flaskbb, httpie, black and flask these were 6 of the
/// remaining dead-code false positives.
///
/// The caller decides which nodes are value positions; passing a call
/// node here would double-count the callee.
pub(crate) fn capture_value_position(
    ctx: &crate::ExtractCtx<'_>,
    node: Node,
    source: &[u8],
    context: &str,
) -> Vec<RefRecord> {
    let mut out = Vec::new();
    let line = (node.start_position().row as u32) + 1;
    collect_value_refs(
        ctx,
        node,
        source,
        context,
        "",
        line,
        &mut out,
        &mut Vec::new(),
        0,
    );
    out.retain(|r| r.receiver_hint == VALUE_REF_HINT);
    out
}

/// Pull every callable-shaped name out of one argument slot.
///
/// Recurses into nested calls and array/hash literals so `get(handler)`
/// (axum), `[Controller::class, 'method']` (Laravel 8+) and
/// `to: 'photos#index'` (Rails) all give up their payload.
// Eight parameters, one over clippy's threshold, because `ctx` joined the
// recursion's existing walk state. Same rationale as the crate-level allow
// in `cgg/src/lib.rs`: threading it explicitly is what removed the
// process-globals, and bundling the walk state into a struct to satisfy a
// count would put the state back behind an indirection.
#[allow(clippy::too_many_arguments)]
/// The callbacks of a PHP function that takes them in fixed places
/// ([`cgg_core::frameworks::rules::PHP_CALLBACK_SLOTS`]): by position, by
/// a parameter name ending in `callback`, or under a named key of an
/// array it is passed.
fn capture_callback_slots(
    ctx: &crate::ExtractCtx<'_>,
    args: Node,
    source: &[u8],
    context: &str,
    slots: &cgg_core::frameworks::rules::CallbackSlots,
    captured: &mut Captured,
) {
    let mut cursor = args.walk();
    let list: Vec<Node> = args
        .named_children(&mut cursor)
        .filter(|a| a.kind() == "argument")
        .collect();
    let route = slots
        .route
        .and_then(|i| list.get(i))
        .filter(|a| a.child_by_field_name("name").is_none())
        .and_then(|a| string_within(*a, source))
        .unwrap_or_default();
    let mut callbacks: Vec<Node> = Vec::new();
    for (i, arg) in list.iter().enumerate() {
        let takes = match arg.child_by_field_name("name") {
            Some(n) => n.utf8_text(source).is_ok_and(|t| t.ends_with("callback")),
            None => slots.args.contains(&i),
        };
        let Some(value) = arg.named_child((arg.named_child_count().max(1) - 1) as u32)
        else {
            continue;
        };
        if value.kind() == "array_creation_expression" {
            callbacks_under_keys(value, source, slots.keys, 0, &mut callbacks);
        }
        if takes && !is_keyed_array(value) {
            callbacks.push(value);
        }
    }
    for value in callbacks {
        let line = (value.start_position().row as u32) + 1;
        if let Some(name) = string_within(value, source) {
            captured.refs.push(RefRecord {
                receiver_hint: STRING_REF_HINT.to_string(),
                ..value_record(&name, line, value.start_byte() as u32, context, &route)
            });
        } else {
            collect_value_refs(
                ctx,
                value,
                source,
                context,
                &route,
                line,
                &mut captured.refs,
                &mut captured.factories,
                0,
            );
        }
    }
}

/// Whether a PHP array literal holds `key => value` elements.
fn is_keyed_array(value: Node) -> bool {
    let mut c = value.walk();
    value.kind() == "array_creation_expression"
        && value
            .named_children(&mut c)
            .any(|e| e.named_child_count() >= 2)
}

/// The values a PHP array literal, or one nested in it, holds under one of
/// `keys`.
fn callbacks_under_keys<'t>(
    array: Node<'t>,
    source: &[u8],
    keys: &[&str],
    depth: u8,
    out: &mut Vec<Node<'t>>,
) {
    if keys.is_empty() || depth > 6 {
        return;
    }
    let mut c = array.walk();
    for element in array.named_children(&mut c) {
        let n = element.named_child_count();
        if element.kind() != "array_element_initializer" || n < 2 {
            continue;
        }
        let (Some(key), Some(value)) =
            (element.named_child(0), element.named_child((n - 1) as u32))
        else {
            continue;
        };
        if string_within(key, source).is_some_and(|k| keys.contains(&k.as_str())) {
            out.push(value);
        } else if value.kind() == "array_creation_expression" {
            callbacks_under_keys(value, source, keys, depth + 1, out);
        }
    }
}

/// A `VALUE_REF_HINT` record of `name` handed to a registration.
fn value_record(
    name: &str,
    line: u32,
    byte: u32,
    context: &str,
    route: &str,
) -> RefRecord {
    RefRecord {
        name: name.to_string(),
        receiver_hint: VALUE_REF_HINT.to_string(),
        site_line: line,
        site_byte: byte,
        context: context.to_string(),
        route: route.to_string(),
        ..RefRecord::default()
    }
}

/// Python `AGENTS[pick(state)].run`, a method of a dict's entry under a
/// key an expression computes: written with the key as `_`, which any
/// entry may answer.
fn computed_entry_text(language: &str, arg: Node, source: &[u8]) -> Option<String> {
    if language != "python" || arg.kind() != "attribute" {
        return None;
    }
    let entry = arg
        .child_by_field_name("object")
        .filter(|o| o.kind() == "subscript")?;
    let key = entry.child_by_field_name("subscript")?;
    if !matches!(
        key.kind(),
        "call" | "binary_operator" | "conditional_expression" | "attribute" | "subscript"
    ) {
        return None;
    }
    let dict = entry
        .child_by_field_name("value")
        .filter(|v| matches!(v.kind(), "identifier" | "attribute"))?;
    Some(format!(
        "{}[_].{}",
        dict.utf8_text(source).ok()?,
        arg.child_by_field_name("attribute")?
            .utf8_text(source)
            .ok()?
    ))
}

// One over clippy's argument threshold: the handler factories joined the
// records this descent already collected.
#[allow(clippy::too_many_arguments)]
fn collect_value_refs(
    ctx: &crate::ExtractCtx<'_>,
    arg: Node,
    source: &[u8],
    context: &str,
    route: &str,
    line: u32,
    out: &mut Vec<RefRecord>,
    fac: &mut Vec<HandlerFactory>,
    depth: u8,
) {
    let kind = arg.kind();

    // PHP `new LookupTool()` handed over as the handler: an invokable
    // object, which the framework calls through `__invoke`.
    if kind == "object_creation_expression" && ctx.language == "php" {
        if let Some(class) = php_new_class(arg, source) {
            out.push(RefRecord {
                name: format!("{class}::__invoke"),
                receiver_hint: STRING_REF_HINT.to_string(),
                site_line: line,
                site_byte: arg.start_byte() as u32,
                context: context.to_string(),
                route: route.to_string(),
                ..Default::default()
            });
        }
        return;
    }

    // An object constructed in place and handed to a registrar
    // (`app.use("/m", new MessageService())`, `.tools(new X())`,
    // `RegisterActivity(&Acts{})`, `register(Handler())`, `Handler.new`):
    // the framework calls the object's entry methods. Not in an ordinary
    // call's arguments (`capture_value_refs`), where it is data. The type is recorded as a qualifier
    // (`cgg_core::QUALIFIER_SLOT`), read only as an owner whose methods a
    // rule names, never as a callable of its name (a constructor runs
    // once, at registration).
    if admits(ctx, context)
        && let Some(ty) = constructed_type(ctx, arg, source)
    {
        // Go's `&orders.Activities{}`: every package may declare one.
        let package = (ctx.language == "go")
            .then(|| arg.child_by_field_name("type")?.utf8_text(source).ok())
            .flatten()
            .and_then(|t| Some(t.split_once('.')?.0.trim().to_string()));
        out.push(RefRecord {
            slot: cgg_core::QUALIFIER_SLOT.to_string(),
            receiver_module: package,
            ..value_record(&ty, line, arg.start_byte() as u32, context, route)
        });
        return;
    }
    // Go `&Acts{}`: the composite literal is the value.
    if kind == "unary_expression"
        && ctx.language == "go"
        && arg
            .child_by_field_name("operator")
            .is_some_and(|o| o.kind() == "&")
    {
        if let Some(inner) = arg.child_by_field_name("operand") {
            collect_value_refs(ctx, inner, source, context, route, line, out, fac, depth);
        }
        return;
    }
    // Java `Ctl::handle` / `this::handle`: the method named as a value,
    // through its type or receiver like a member reference.
    if kind == "method_reference" {
        let mut c = arg.walk();
        let parts: Vec<Node> = arg.named_children(&mut c).collect();
        if let [head, .., method] = parts.as_slice()
            && method.kind() == "identifier"
        {
            let name = method.utf8_text(source).unwrap_or("").trim();
            let head_text = head.utf8_text(source).unwrap_or("").trim();
            if !name.is_empty() {
                out.push(RefRecord {
                    receiver_module: (!matches!(head.kind(), "this" | "super")
                        && !head_text.is_empty())
                    .then(|| head_text.to_string()),
                    ..value_record(name, line, arg.start_byte() as u32, context, route)
                });
            }
        }
        return;
    }

    // A PHP keyed array element (`'uses' => 'C@m'`, `'callback' =>
    // [C::class, 'm']`): only the value can name a handler; the key is a
    // label, never a target.
    if kind == "array_element_initializer" && arg.named_child_count() >= 2 {
        let Some(value) = arg.named_child((arg.named_child_count() - 1) as u32) else {
            return;
        };
        if let Some(s) = string_within(value, source) {
            out.push(RefRecord {
                receiver_hint: STRING_REF_HINT.to_string(),
                ..value_record(&s, line, value.start_byte() as u32, context, route)
            });
        } else if matches!(
            value.kind(),
            "array_creation_expression" | "class_constant_access_expression"
        ) {
            // `[C::class, 'm']`, `C::class`. A variable (`'message' =>
            // $message`) is data, never a function of its name.
            collect_value_refs(ctx, value, source, context, route, line, out, fac, depth);
        }
        return;
    }

    // Composite argument: descend into the literal containers that hold
    // a target — an array, a keyword pair, PHP's `argument` wrapper.
    //
    // Deliberately NOT into a nested call. The walker visits every call
    // itself, so `get(handler)` inside `.route("/x", …)` is captured on
    // its own turn, with the route inherited upward. Descending here as
    // well would do the same work once per enclosing level — quadratic
    // in the depth of a builder chain, which is exactly where these
    // expressions live.
    if matches!(
        kind,
        "array_creation_expression"
            | "array"
            | "list"
            | "pair"
            // Python's dict/set literals. A dispatch table is the
            // commonest way to name a handler without calling it:
            // `{'check_status': _check_status}`.
            | "dictionary"
            | "set"
            | "hash"
            | "keyword_argument"
            | "tuple"
            | "argument"
            // Swift's labelled argument slot (`handler: f`).
            | "value_argument"
            // A JS/TS options object. `pair` was already here, but
            // nothing descended into the `object` holding the pairs, so
            // every options-bag registration was invisible:
            // `new lambda.Function(this, "Api", { handler: "app.handler" })`
            // is how CDK names every Lambda in a TypeScript stack.
            | "object"
            | "boolean_operator"
            | "parenthesized_expression"
            // Dart `tools: [t]`, and the list literals of Swift, Dart and
            // C# (`[t]`, `new[] { T }`), which hold a tool list as often
            // as an array does.
            | "named_argument"
            | "array_literal"
            | "list_literal"
            | "implicit_array_creation_expression"
            | "initializer_expression"
            | "collection_expression"
    ) {
        // A route object (`server.route({ method, path, handler })`)
        // routes what it holds by its own path.
        let own_route;
        let route = match (route.is_empty()
            && kind == "object"
            && matches!(ctx.language, "javascript" | "typescript"))
        .then(|| object_route(arg, source))
        .flatten()
        {
            Some(r) => {
                own_route = r;
                own_route.as_str()
            }
            None => route,
        };
        // `[C::class, 'method']` is one target, not two loose names.
        // JS/TS: an AdonisJS tuple, a direct argument of a route verb only
        // (`declarations: [AppComponent]` is a list of classes).
        let pair = if matches!(ctx.language, "javascript" | "typescript") {
            let route_verb = cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                .contains(&last_segment(context.trim()).to_ascii_lowercase().as_str());
            (depth == 0 && route_verb)
                .then(|| js_controller_tuple(arg, source))
                .flatten()
        } else {
            class_method_pair(arg, source)
        };
        if let Some((owner, method)) = pair {
            out.push(RefRecord {
                property_read: false,
                arg_labels: Vec::new(),
                arg_type: None,
                from_macro_arg: false,
                path_receiver: false,
                dot_call: false,
                arrow: false,
                macro_call: false,
                invocant: false,
                implicit_receiver: false,
                loose_self: false,
                not_def: None,
                arity: None,
                value_ref: false,
                constructs: false,
                paren_less: false,
                typed_receiver: false,
                weak_receiver_type: false,
                name: format!("{owner}::{method}"),
                receiver_hint: STRING_REF_HINT.to_string(),
                site_line: line,
                site_byte: arg.start_byte() as u32,
                context: context.to_string(),
                route: route.to_string(),
                kwargs: Vec::new(),
                retyped_receiver: false,
                receiver_module: None,
                name_arg: String::new(),
                slot: String::new(),
                kotlin: None,
            });
            return;
        }
        // A keyword or labelled argument (`tools=[t]`, `tools: [t]`):
        // what the value holds was passed under the label. The label's
        // own record (a bare identifier) keeps the reading it always had
        // and no slot, so a slotted rule never takes it.
        let label = slot_label(arg);
        let before = out.len();
        let fac_before = fac.len();
        // An argument's keyword (`on_handoff=` in `on_handoff=on_handoff`,
        // C# `tools:`, Swift/Kotlin/Dart labels) names a parameter, never
        // a function: only the value it labels is a reference. A `pair`'s
        // key stays (a Python dict may key by a function).
        let keyword = label.filter(|_| {
            matches!(
                kind,
                "keyword_argument" | "argument" | "value_argument" | "named_argument"
            )
        });
        let mut cursor = arg.walk();
        for child in arg.named_children(&mut cursor) {
            if keyword.is_some_and(|k| k.id() == child.id()) {
                continue;
            }
            if let Some(s) = string_within(child, source) {
                out.push(RefRecord {
                    property_read: false,
                    arg_labels: Vec::new(),
                    arg_type: None,
                    from_macro_arg: false,
                    path_receiver: false,
                    dot_call: false,
                    arrow: false,
                    macro_call: false,
                    invocant: false,
                    implicit_receiver: false,
                    loose_self: false,
                    not_def: None,
                    arity: None,
                    value_ref: false,
                    constructs: false,
                    paren_less: false,
                    typed_receiver: false,
                    weak_receiver_type: false,
                    name: s,
                    receiver_hint: STRING_REF_HINT.to_string(),
                    site_line: line,
                    site_byte: child.start_byte() as u32,
                    context: context.to_string(),
                    route: route.to_string(),
                    kwargs: Vec::new(),
                    retyped_receiver: false,
                    receiver_module: None,
                    name_arg: String::new(),
                    slot: String::new(),
                    kotlin: None,
                });
            } else {
                collect_value_refs(
                    ctx, child, source, context, route, line, out, fac, depth,
                );
            }
        }
        // The outermost label wins: `Agent(tools=[{"f": f}])` passed `f`
        // under `tools`.
        if let Some(l) = label {
            let slot = slot_text(l, source);
            let at = l.start_byte() as u32;
            if !slot.is_empty() {
                for r in out[before..]
                    .iter_mut()
                    .chain(fac[fac_before..].iter_mut().map(|f| &mut f.record))
                    .filter(|r| r.site_byte != at && r.slot != cgg_core::QUALIFIER_SLOT)
                {
                    r.slot.clone_from(&slot);
                }
            }
        }
        return;
    }

    // `a = b = _f`: tree-sitter nests the second assignment on the right
    // of the first, and only its right-hand side is a value.
    if kind == "assignment" {
        if let Some(rhs) = arg.child_by_field_name("right") {
            collect_value_refs(ctx, rhs, source, context, route, line, out, fac, depth);
        }
        return;
    }

    // `f = a if c else b`: only capture consequence (child 0) and
    // alternative (child 2), NOT the condition — `asgi` in
    // `DummyResourceAsync() if asgi else DummyResource()` is a bare
    // name, not a callable.
    if kind == "conditional_expression" {
        let mut cursor = arg.walk();
        for (i, child) in arg.named_children(&mut cursor).enumerate() {
            if i == 1 {
                continue; // skip the condition
            }
            if let Some(s) = string_within(child, source) {
                out.push(RefRecord {
                    property_read: false,
                    arg_labels: Vec::new(),
                    arg_type: None,
                    from_macro_arg: false,
                    path_receiver: false,
                    dot_call: false,
                    arrow: false,
                    macro_call: false,
                    invocant: false,
                    implicit_receiver: false,
                    loose_self: false,
                    not_def: None,
                    arity: None,
                    value_ref: false,
                    constructs: false,
                    paren_less: false,
                    typed_receiver: false,
                    weak_receiver_type: false,
                    name: s,
                    receiver_hint: STRING_REF_HINT.to_string(),
                    site_line: line,
                    site_byte: child.start_byte() as u32,
                    context: context.to_string(),
                    route: route.to_string(),
                    kwargs: Vec::new(),
                    retyped_receiver: false,
                    receiver_module: None,
                    name_arg: String::new(),
                    slot: String::new(),
                    kotlin: None,
                });
            } else {
                collect_value_refs(
                    ctx, child, source, context, route, line, out, fac, depth,
                );
            }
        }
        return;
    }

    // A handler wrapped in a helper: `r.Get("/x",
    // chain.ToHandlerFunc(ctrl.Handle()))`. The wrapper is a call, and
    // the walker's own visit to it contributes nothing — `capture` bails
    // on a verb no framework registers — so descending here is not the
    // double work the comment above warns about. Registrar verbs are
    // still left alone; those are captured on their own turn.
    //
    // Only the innermost callee is the handler. Recursing first and
    // emitting this call's own name only when the recursion found
    // nothing is what distinguishes `ToHandlerFunc` (a wrapper, to be
    // skipped) from `ctrl.Handle` (the target).
    if is_kind(arg, CALL_KINDS) {
        // `ctl.m.bind(ctl)` / `this.m.bind(this)` (JS/TS,
        // `cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS`): the bound
        // function is the adapter's object, whatever it is bound to and
        // whether or not the registration carries a route. Reading the
        // bound object (`ctl`) as the handler, as the wrapper descent
        // below would, lost `m`.
        if matches!(ctx.language, "javascript" | "typescript")
            && let Some(func) = arg.child_by_field_name("function")
            && func.kind() == "member_expression"
            && func.child_by_field_name("property").is_some_and(|p| {
                p.utf8_text(source).is_ok_and(|t| {
                    cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS.contains(&t.trim())
                })
            })
            && let Some(bound) = func.child_by_field_name("object")
        {
            collect_value_refs(
                ctx,
                bound,
                source,
                context,
                route,
                line,
                out,
                fac,
                depth + 1,
            );
            return;
        }
        // Only inside a call that carries a route. A registrar verb on
        // its own proves nothing: Django's ORM is `Model.objects.get(...)`
        // and `.filter(...)`, and `get`/`filter` are route verbs too, so
        // an ungated descent walked every ORM call in the tree. On netbox
        // that produced ~95,000 references that bound to nothing. A
        // wrapped handler always sits beside the path it is registered
        // at, so requiring the route costs no real case and removes the
        // false ones.
        let callee = callee_of(arg)
            .map(|n| n.utf8_text(source).unwrap_or("").trim().to_string())
            .unwrap_or_default();
        // An ALL-CAPS wrapper is a cast macro (`G_CALLBACK(cb)`,
        // `G_SOURCE_FUNC(cb)`): it names no function of its own, and it
        // wraps the handler whether or not the registration carries a
        // route (`g_idle_add(G_SOURCE_FUNC(cb), data)`).
        let macro_wrapper = is_macro_name(&callee);
        // Express-style middleware built by a factory (`app.use(auth())`,
        // `app.use(makeLogger(opts))`) carries no route: the call may
        // still build the handler. Recorded as a factory only, top-level
        // arguments only, with no descent into its own arguments.
        if route.is_empty()
            && depth == 0
            && !macro_wrapper
            && !callee.is_empty()
            && matches!(ctx.language, "javascript" | "typescript")
            && last_segment(context.trim()) == "use"
        {
            fac.push(HandlerFactory {
                record: value_record(
                    last_segment(&callee),
                    line,
                    arg.start_byte() as u32,
                    context,
                    route,
                ),
                end_byte: arg.end_byte() as u32,
            });
            return;
        }
        if route.is_empty() && ctx.language == "go" {
            let mut jobs = Vec::new();
            converted_jobs(arg, source, depth, &mut jobs);
            for f in jobs {
                collect_value_refs(
                    ctx,
                    f,
                    source,
                    context,
                    route,
                    line,
                    out,
                    fac,
                    depth + 1,
                );
            }
            return;
        }
        if (route.is_empty() && !macro_wrapper) || depth >= MAX_WRAPPER_DEPTH {
            return;
        }
        if callee.is_empty() {
            return;
        }
        // The call may build the handler: `app.get("/x", makeHandler(db))`
        // registers whatever `makeHandler` returns. Whether it does is
        // settled after resolution (the call must bind one in-tree
        // function that returns a function), so record every such call,
        // a registrar-named one too (`run()`), and let the framework
        // pass decide. A cast macro names no function.
        if !route.is_empty() && !macro_wrapper {
            fac.push(HandlerFactory {
                record: value_record(
                    last_segment(&callee),
                    line,
                    arg.start_byte() as u32,
                    context,
                    route,
                ),
                end_byte: arg.end_byte() as u32,
            });
        }
        if ctx.is_registrar_verb(last_segment(&callee))
            && !is_handler_adapter(ctx, &callee)
        {
            return;
        }
        let before = out.len();
        if let Some(inner) = arguments_of(arg) {
            let mut cursor = inner.walk();
            for child in inner.named_children(&mut cursor) {
                collect_value_refs(
                    ctx,
                    child,
                    source,
                    context,
                    route,
                    line,
                    out,
                    fac,
                    depth + 1,
                );
            }
        }
        if out.len() == before && !macro_wrapper {
            out.push(RefRecord {
                property_read: false,
                arg_labels: Vec::new(),
                arg_type: None,
                from_macro_arg: false,
                path_receiver: false,
                dot_call: false,
                arrow: false,
                macro_call: false,
                invocant: false,
                implicit_receiver: false,
                loose_self: false,
                not_def: None,
                arity: None,
                value_ref: false,
                constructs: false,
                paren_less: false,
                typed_receiver: false,
                weak_receiver_type: false,
                name: last_segment(&callee).to_string(),
                receiver_hint: VALUE_REF_HINT.to_string(),
                site_line: line,
                site_byte: arg.start_byte() as u32,
                context: context.to_string(),
                route: route.to_string(),
                kwargs: Vec::new(),
                retyped_receiver: false,
                receiver_module: None,
                name_arg: String::new(),
                slot: String::new(),
                kotlin: None,
            });
            // `SiteView.as_view()` is a class adapter: the callable the
            // framework ends up invoking is a *method of the qualifier*,
            // not `as_view` itself, and cgg has no node for a type to
            // point at. Emit the qualifier too and let the rule engine
            // try it as an owner.
            //
            // Only when the registration carries a route. Without that
            // gate this fires on every wrapped call in the tree: on
            // `black` it emitted ~2,400 module-level references that
            // bound to nothing, inflating the unresolved-call count from
            // 575 to 3,009 and costing ~25% of the run. A qualifier is
            // only ever useful when there is a route to attach its
            // handler to.
            if !route.is_empty()
                && let Some(owner) = qualifier_of(&callee)
            {
                out.push(RefRecord {
                    property_read: false,
                    arg_labels: Vec::new(),
                    arg_type: None,
                    from_macro_arg: false,
                    path_receiver: false,
                    dot_call: false,
                    arrow: false,
                    macro_call: false,
                    invocant: false,
                    implicit_receiver: false,
                    loose_self: false,
                    not_def: None,
                    arity: None,
                    value_ref: false,
                    constructs: false,
                    paren_less: false,
                    typed_receiver: false,
                    weak_receiver_type: false,
                    name: owner.to_string(),
                    receiver_hint: VALUE_REF_HINT.to_string(),
                    site_line: line,
                    site_byte: arg.start_byte() as u32,
                    context: context.to_string(),
                    route: route.to_string(),
                    kwargs: Vec::new(),
                    retyped_receiver: false,
                    receiver_module: None,
                    name_arg: String::new(),
                    // `this.m.bind(this)` hands over `m` itself: the
                    // qualifier is the handler, not an owner.
                    slot: if callee.rsplit('.').next().is_some_and(|m| {
                        cgg_core::stdlib::JS_FUNCTION_VALUE_ADAPTERS.contains(&m)
                    }) {
                        String::new()
                    } else {
                        cgg_core::QUALIFIER_SLOT.to_string()
                    },
                    kotlin: None,
                });
            }
        }
        return;
    }

    // C-family: `&handler` and `(GSourceFunc) handler` hand over the
    // function itself (`esp_event_handler_register(…, &on_event, …)`,
    // `g_idle_add((GSourceFunc) tick, …)`). Java and C# casts read the
    // same: a cast's operand is the value.
    if kind == "pointer_expression"
        && arg
            .child_by_field_name("operator")
            .is_some_and(|o| o.kind() == "&")
    {
        if let Some(inner) = arg.child_by_field_name("argument") {
            collect_value_refs(ctx, inner, source, context, route, line, out, fac, depth);
        }
        return;
    }
    if kind == "cast_expression" {
        if let Some(inner) = arg.child_by_field_name("value") {
            collect_value_refs(ctx, inner, source, context, route, line, out, fac, depth);
        }
        return;
    }

    if !is_kind(arg, IDENT_KINDS) {
        return;
    }
    // C-family `obj->cb` / `menu.find_usage` reads a field (a function
    // pointer at most), never names a function; only C++'s `this->f`
    // can name a (static) member function.
    if kind == "field_expression"
        && cgg_core::same_family(ctx.language, "c")
        && arg
            .child_by_field_name("argument")
            .is_none_or(|o| o.kind() != "this")
    {
        return;
    }
    // Only C#'s shape (`expression`.`name`) names a member that can be a
    // method group; PHP's (`object`->`name`) is a property read.
    if kind == "member_access_expression"
        && arg.child_by_field_name("expression").is_none()
    {
        return;
    }
    let Ok(text) = arg.utf8_text(source) else {
        return;
    };
    let computed_entry = computed_entry_text(ctx.language, arg, source);
    let text = computed_entry.as_deref().unwrap_or(text).trim();
    if text.is_empty() || text.len() > 200 {
        return;
    }
    // A reference has to look like one. Anything with an operator or a
    // space in it is an expression, not a name.
    if text.contains(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '{' | '}' | '+' | '=' | '|')
    }) {
        return;
    }
    let simple = last_segment(text).trim_start_matches(&[':', '&', '$'][..]);
    if simple.is_empty() || !simple.starts_with(|c: char| c.is_alphabetic() || c == '_') {
        return;
    }
    // The qualifier the handler was written through (`user` of
    // `user.SignIn`, Go's package): same-named handlers of several
    // packages are told apart by it (issue #16). A self reference names
    // no module.
    let qualifier = text
        .trim_start_matches(&[':', '&', '$'][..])
        .strip_suffix(simple)
        .map(|q| q.trim_end_matches(['.', ':', '\\', '>', '-']))
        .filter(|q| {
            !q.is_empty()
                && !matches!(*q, "this" | "self" | "Self" | "static" | "cls" | "super")
        })
        .map(str::to_string);
    out.push(RefRecord {
        property_read: false,
        arg_labels: Vec::new(),
        arg_type: None,
        from_macro_arg: false,
        path_receiver: false,
        dot_call: false,
        arrow: false,
        macro_call: false,
        invocant: false,
        implicit_receiver: false,
        loose_self: false,
        not_def: None,
        arity: None,
        value_ref: false,
        constructs: false,
        paren_less: false,
        typed_receiver: false,
        weak_receiver_type: false,
        name: simple.to_string(),
        receiver_hint: VALUE_REF_HINT.to_string(),
        site_line: line,
        site_byte: arg.start_byte() as u32,
        context: context.to_string(),
        route: route.to_string(),
        kwargs: Vec::new(),
        retyped_receiver: false,
        receiver_module: qualifier,
        name_arg: String::new(),
        slot: String::new(),
        kotlin: None,
    });
}

/// The label of a keyword or labelled argument, or of an options-object
/// member: Python `keyword_argument`, C#/PHP `argument` (`tools: x`),
/// Swift `value_argument` (`tools: x`), Kotlin `value_argument`
/// (`tools = x`), Dart `named_argument`, a JS/TS or Python `pair` key, a
/// JS/TS method shorthand's name.
fn slot_label<'t>(node: Node<'t>) -> Option<Node<'t>> {
    match node.kind() {
        "keyword_argument" | "argument" | "method_definition" => {
            node.child_by_field_name("name")
        }
        "pair" => node.child_by_field_name("key"),
        "value_argument" => node.child_by_field_name("name").or_else(|| {
            // Kotlin writes the label first, then an `=` token.
            let mut c = node.walk();
            let named_eq = node
                .children(&mut c)
                .any(|t| !t.is_named() && t.kind() == "=");
            if named_eq { node.named_child(0) } else { None }
        }),
        "named_argument" => {
            let mut c = node.walk();
            node.named_children(&mut c).find(|n| n.kind() == "label")
        }
        _ => None,
    }
}

/// A label's keyword: quotes, a Ruby symbol's `:` and a Dart label's
/// trailing `:` dropped.
fn slot_text(label: Node, source: &[u8]) -> String {
    let t = label.utf8_text(source).unwrap_or("").trim();
    let t = unquote(t.trim_end_matches(':').trim_start_matches(':').trim());
    if t.chars().all(|c| c.is_alphanumeric() || c == '_') {
        t
    } else {
        String::new()
    }
}

/// The slot an inline handler minted from `call` was passed under: the
/// outermost label between the closure and the call (`tool({ execute:
/// wrap(async () => …) })` and `tool({ async execute() {} })` give
/// `execute`, Swift `Agent(handler: { … })` gives `handler`). Empty for
/// a positional closure or a trailing block.
pub(crate) fn handler_slot(closure: Node, call: Node, source: &[u8]) -> String {
    let mut slot = String::new();
    let mut cur = Some(closure);
    while let Some(n) = cur {
        if n.id() == call.id() {
            break;
        }
        if let Some(l) = slot_label(n) {
            let t = slot_text(l, source);
            if !t.is_empty() {
                slot = t;
            }
        }
        cur = n.parent();
    }
    slot
}

/// Whether a callee is written as a C preprocessor macro: an ALL-CAPS
/// identifier with at least one letter (`G_CALLBACK`, `G_SOURCE_FUNC`).
fn is_macro_name(callee: &str) -> bool {
    !callee.is_empty()
        && callee.chars().any(|c| c.is_ascii_uppercase())
        && callee
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// Whether a node is an inline anonymous function.
pub(crate) fn is_closure(node: Node) -> bool {
    is_kind(node, CLOSURE_KINDS)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Capture the first call to `Agent` in `src` as a registrar call.
    fn agent_slots(lang: tree_sitter::Language, src: &str) -> Vec<(String, String)> {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&lang).unwrap();
        let tree = p.parse(src, None).unwrap();
        fn find<'t>(n: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
            if is_kind(n, CALL_KINDS) || n.kind() == "object_creation_expression" {
                let callee = n
                    .child_by_field_name("type")
                    .or_else(|| callee_of(n))
                    .and_then(|c| c.utf8_text(src).ok());
                if callee == Some("Agent") {
                    return Some(n);
                }
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            kids.into_iter().find_map(|k| find(k, src))
        }
        let call = find(tree.root_node(), src.as_bytes()).expect("a call to Agent");
        let verbs: std::collections::HashSet<String> = ["agent".to_string()].into();
        let ctx = crate::ExtractCtx::new(false, &verbs);
        capture(&ctx, call, src.as_bytes(), "Agent")
            .refs
            .into_iter()
            .filter(|r| r.receiver_hint == VALUE_REF_HINT)
            .map(|r| (r.name, r.slot))
            .collect()
    }

    #[test]
    fn keyword_arguments_carry_their_slot() {
        let want = |got: Vec<(String, String)>, lang: &str| {
            let has = |n: &str, s: &str| got.iter().any(|(a, b)| a == n && b == s);
            assert!(has("t", "tools"), "{lang}: {got:?}");
            assert!(has("p", "prompt"), "{lang}: {got:?}");
            assert!(has("model", ""), "{lang}: {got:?}");
            assert!(
                !got.iter()
                    .any(|(n, s)| (n == "tools" || n == "prompt") && !s.is_empty()),
                "{lang}: a keyword's own record is passed under no slot: {got:?}"
            );
        };
        want(
            agent_slots(
                tree_sitter_python::LANGUAGE.into(),
                "Agent(model, tools=[t], prompt=p)\n",
            ),
            "python",
        );
        want(
            agent_slots(
                tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
                "Agent(model, { tools: [t], prompt: p });\n",
            ),
            "typescript",
        );
        want(
            agent_slots(
                tree_sitter_swift::LANGUAGE.into(),
                "let a = Agent(model, tools: [t], prompt: p)\n",
            ),
            "swift",
        );
        want(
            agent_slots(
                tree_sitter_c_sharp::LANGUAGE.into(),
                "class C { void M() { var a = Agent(model, tools: new[] { t }, prompt: p); } }\n",
            ),
            "csharp",
        );
        want(
            agent_slots(
                tree_sitter_kotlin_sg::LANGUAGE.into(),
                "val a = Agent(model, tools = t, prompt = p)\n",
            ),
            "kotlin",
        );
        want(
            agent_slots(
                tree_sitter_dart::LANGUAGE.into(),
                "var a = Agent(model, tools: [t], prompt: p);\n",
            ),
            "dart",
        );
    }

    /// The route and records of the first call to `name` in `src`.
    fn routes_of(
        lang: tree_sitter::Language,
        src: &str,
        name: &str,
    ) -> (String, Vec<String>) {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&lang).unwrap();
        let tree = p.parse(src, None).unwrap();
        fn find<'t>(n: Node<'t>, src: &[u8], name: &str) -> Option<Node<'t>> {
            if is_kind(n, CALL_KINDS)
                && callee_of(n)
                    .and_then(|c| c.utf8_text(src).ok())
                    .is_some_and(|t| last_segment(t) == name)
            {
                return Some(n);
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            kids.into_iter().find_map(|k| find(k, src, name))
        }
        let call = find(tree.root_node(), src.as_bytes(), name).expect("the call");
        let verbs: std::collections::HashSet<String> = [name.to_ascii_lowercase()].into();
        let ctx = crate::ExtractCtx::new(false, &verbs);
        let recs = capture(&ctx, call, src.as_bytes(), name).refs;
        let route = recs.first().map(|r| r.route.clone()).unwrap_or_default();
        (route, recs.into_iter().map(|r| r.name).collect())
    }

    #[test]
    fn a_leading_http_method_is_not_the_route() {
        let py = || -> tree_sitter::Language { tree_sitter_python::LANGUAGE.into() };
        // aiohttp: the path after the method is the route, and neither
        // string is taken for a handler.
        let (route, names) =
            routes_of(py(), "r.add_route('GET', '/d', d)\n", "add_route");
        assert_eq!(route, "/d");
        assert_eq!(names, vec!["d".to_string()]);
        let (route, _) = routes_of(py(), "web.route('*', '/f', f)\n", "route");
        assert_eq!(route, "/f");
        // A lone method string stays the route; so does a lower-case
        // first string, which is as likely a name as a method.
        let (route, _) = routes_of(py(), "r.add_route('GET', h)\n", "add_route");
        assert_eq!(route, "GET");
        let (route, _) =
            routes_of(py(), "s.tool('delete', 'Delete a file', h)\n", "tool");
        assert_eq!(route, "delete");
        // Only a URL path takes the route from a leading method.
        let (route, _) = routes_of(py(), "r.route('GET', 'POST', h)\n", "route");
        assert_eq!(route, "GET");
        let (route, _) = routes_of(py(), "f.on_request('*', 'get')\n", "on_request");
        assert_eq!(route, "*");
        // Go: chi's `Method("GET", "/x", h)`.
        let (route, _) = routes_of(
            tree_sitter_go::LANGUAGE.into(),
            "package m\nfunc f() { r.Method(\"GET\", \"/x\", h) }\n",
            "Method",
        );
        assert_eq!(route, "/x");
    }

    #[test]
    fn unquote_strips_every_quoting_style() {
        assert_eq!(unquote("\"/users\""), "/users");
        assert_eq!(unquote("'/users'"), "/users");
        assert_eq!(unquote("r\"/users\""), "/users");
        assert_eq!(unquote("`/users`"), "/users");
        assert_eq!(unquote("f\"/users\""), "/users");
        // Not a quoted literal — returned unchanged.
        assert_eq!(unquote("handler"), "handler");
    }

    #[test]
    fn last_segment_handles_every_path_joiner() {
        assert_eq!(last_segment("views.index"), "index");
        assert_eq!(last_segment("a::b::c"), "c");
        assert_eq!(last_segment("App\\Http\\C"), "C");
        assert_eq!(last_segment("bare"), "bare");
        // Trailing separator must not produce an empty segment.
        assert_eq!(last_segment("a."), "a.");
    }

    /// `name_arg_of` on the first call of `src` whose callee text is
    /// `callee`.
    fn name_arg(lang: tree_sitter::Language, src: &str, callee: &str) -> String {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&lang).unwrap();
        let tree = p.parse(src, None).unwrap();
        fn find<'t>(n: Node<'t>, src: &[u8], callee: &str) -> Option<Node<'t>> {
            if is_kind(n, CALL_KINDS)
                && callee_of(n).and_then(|c| c.utf8_text(src).ok()) == Some(callee)
            {
                return Some(n);
            }
            let mut c = n.walk();
            for ch in n.named_children(&mut c) {
                if let Some(f) = find(ch, src, callee) {
                    return Some(f);
                }
            }
            None
        }
        let call = find(tree.root_node(), src.as_bytes(), callee).expect("call");
        name_arg_of(call, src.as_bytes())
    }

    // The tool's name sits under a `name`/`id`/`uri` key in every
    // registration shape; a description or the first positional string
    // never fills it, and a `name` inside a nested call is not this
    // call's.
    #[test]
    fn name_arg_reads_the_keyed_name_of_a_registration() {
        let py = tree_sitter_python::LANGUAGE.into();
        assert_eq!(
            name_arg(
                py,
                "mcp.add_tool(f, description='Look up', name='kb_lookup')\n",
                "mcp.add_tool"
            ),
            "kb_lookup"
        );
        let py = tree_sitter_python::LANGUAGE.into();
        assert_eq!(
            name_arg(py, "mcp.add_tool(f, 'Look up')\n", "mcp.add_tool"),
            ""
        );
        let py = tree_sitter_python::LANGUAGE.into();
        assert_eq!(
            name_arg(py, "reg(f, meta=build(name='inner'))\n", "reg"),
            "",
            "a nested call's name is not this registration's"
        );
        let js = tree_sitter_javascript::LANGUAGE.into();
        assert_eq!(
            name_arg(
                js,
                "const t = tool({ name: 'search', description: 'Find', execute: async (q) => q });",
                "tool"
            ),
            "search"
        );
        let ts = tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into();
        assert_eq!(
            name_arg(
                ts,
                "createTool({ id: 'weather', execute: async () => 1 });",
                "createTool"
            ),
            "weather"
        );
        let go = tree_sitter_go::LANGUAGE.into();
        assert_eq!(
            name_arg(
                go,
                "package m\nfunc f() { s.AddTool(&mcp.Tool{Name: \"greet\"}, h) }\n",
                "s.AddTool"
            ),
            "greet"
        );
        let rb = tree_sitter_ruby::LANGUAGE.into();
        assert_eq!(
            name_arg(
                rb,
                "server.define_tool(name: \"echo\", description: \"x\")\n",
                "define_tool"
            ),
            "echo"
        );
    }
}
