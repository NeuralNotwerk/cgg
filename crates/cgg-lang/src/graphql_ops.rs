//! GraphQL operations and resolvers, recorded as view refs for the
//! channel linker (`cgg_resolve::frameworks::{graphql, channels}`).
//!
//! **Client side.** An operation document's root fields, with its
//! operation type, are its keys (`query { users }` → `Query.users`;
//! aliases read through, root fragments of the same document followed).
//! Documents are read from:
//!
//! * JS/TS `gql`/`graphql` tagged templates and `gql(…)`/`graphql(…)`
//!   calls (Apollo, urql, Relay, graphql-request, codegen's client preset);
//! * Python `gql("…")` calls and module-level strings holding an
//!   operation (`QUERY = """query { … }"""`);
//! * `.graphql`/`.gql` files' named operations.
//!
//! A document inside a function is a `channel-call` (protocol `graphql`,
//! space `field`) at the document. A document assigned to a name is a
//! `graphql-doc` (name: the const, or the operation's name in a `.graphql`
//! file; `op=`, `kind=`, `keys=`) and reaches the server where it is used:
//! a `graphql-use` records an identifier handed to a call whose name says
//! it runs an operation (`useQuery(GET_USERS)`, `client.query({ query:
//! Q })`, `post_graphql(Q)`), a codegen hook (`useGetUsersQuery()`), or an
//! Apollo Kotlin/Java/Swift operation class (`GetUsersQuery()`).
//! [`settle_uses`] turns each use into `channel-call`s once every file is
//! read: by const name (the same file's first, else the nearest
//! declaring file's), else by operation name.
//!
//! **Server side.** JS/TS resolver maps (`{ Query: { users: fn } }`) are
//! `graphql-resolver` records (`fnbyte=` an inline resolver, minted as a
//! `handler_at_<line>` closure, or `fn=` a named one); graphene
//! `field = Mutation.Field()` and graphql-ruby `field :f, mutation: M`
//! are `graphql-field-type` records naming the class serving a field;
//! Hot Chocolate operation types (`AddQueryType<Query>()`, `[QueryType]`,
//! `[ExtendObjectType("Mutation")]`) are `graphql-root-type` records.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::LazyLock;

use cgg_core::FileFacts;
use cgg_core::facts::ViewRef;
use regex::Regex;
use tree_sitter::Node;

use crate::channels::{CALL_KIND, is_call, verb_in};
use crate::plugins::registrar;

pub const PROTOCOL: &str = "graphql";
pub const SPACE: &str = "field";
pub const DOC_KIND: &str = "graphql-doc";
pub const USE_KIND: &str = "graphql-use";
pub const RESOLVER_KIND: &str = "graphql-resolver";
pub const FIELD_TYPE_KIND: &str = "graphql-field-type";
pub const ROOT_TYPE_KIND: &str = "graphql-root-type";

/// The three root operation types, by keyword.
const OPS: &[(&str, &str)] = &[
    ("query", "Query"),
    ("mutation", "Mutation"),
    ("subscription", "Subscription"),
];

/// Words in a call's name that say it runs an operation handed to it.
const USE_VERB_HINTS: &[&str] = &[
    "query", "mutat", "subscri", "graphql", "gql", "request", "execute", "fetch",
    "watch", "commit", "preload", "load",
];

/// Client cache operations: they read or write the local cache and never
/// reach the server (`writeQuery({ query: Q })`).
const CACHE_VERB_PREFIXES: &[&str] = &["read", "write", "updatequery", "evict", "modify"];

/// Generic client hooks, never a codegen hook of an operation.
const GENERIC_HOOKS: &[&str] = &[
    "useQuery",
    "useLazyQuery",
    "useSuspenseQuery",
    "useBackgroundQuery",
    "useMutation",
    "useSubscription",
    "useLazyLoadQuery",
    "usePreloadedQuery",
    "useInfiniteQuery",
];

fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

/// One ASCII-case-insensitive search for any of `words`, compiled once:
/// a single pass over the file instead of a byte-window scan per word.
fn any_word_ci(words: &[&str]) -> regex::bytes::Regex {
    let alts: Vec<String> = words.iter().map(|w| regex::escape(w)).collect();
    regex::bytes::Regex::new(&format!("(?i-u){}", alts.join("|"))).unwrap()
}

/// Words that name a GraphQL client or the language.
const MINDED_WORDS: &[&str] = &["gql", "graphql", "apollo", "urql", "relay"];

static MINDED: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| any_word_ci(MINDED_WORDS));

/// A module of documents may name no library (`export const Q = `query
/// { … }``), so operation keywords count too.
static SCRIPT_APPLIES: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    let mut words = MINDED_WORDS.to_vec();
    words.extend(["query", "mutation", "subscription", "graphene"]);
    any_word_ci(&words)
});

static RUBY_APPLIES: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| any_word_ci(&["graphql", "mutation:"]));

static CSHARP_APPLIES: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| any_word_ci(&["hotchocolate", "objecttype"]));

static APOLLO: LazyLock<regex::bytes::Regex> = LazyLock::new(|| any_word_ci(&["apollo"]));

/// Whether a file names a GraphQL client or the language: only such a
/// file's calls are read as uses of a document.
fn graphql_minded(src: &[u8]) -> bool {
    MINDED.is_match(src)
}

/// Whether a file of `language` may hold documents, uses or resolvers.
pub fn applies(language: &str, src: &[u8]) -> bool {
    match language {
        "graphql" => true,
        "javascript" | "typescript" | "python" => SCRIPT_APPLIES.is_match(src),
        "ruby" => RUBY_APPLIES.is_match(src),
        "csharp" => CSHARP_APPLIES.is_match(src),
        "kotlin" | "java" | "swift" => APOLLO.is_match(src),
        _ => false,
    }
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    n.utf8_text(src).unwrap_or("")
}

/// One operation of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Operation {
    /// `Query`, `Mutation` or `Subscription`.
    pub kind: &'static str,
    /// The operation's name; empty when anonymous.
    pub name: String,
    /// `Query.users`, … in order, without repeats.
    pub keys: Vec<String>,
}

/// The operations of a GraphQL document. Interpolations (`${Frag}`) are
/// blanked before parsing.
pub fn operations(doc: &str) -> Vec<Operation> {
    parse_operations(doc, false).unwrap_or_default()
}

/// [`operations`], or `None` when `strict` and no operation of the text
/// selects a root field (an untagged string is a document only if it
/// reads as one). Parse errors are tolerated: a blanked interpolation
/// leaves an empty selection set (`user { ${fields} }`) behind.
fn parse_operations(doc: &str, strict: bool) -> Option<Vec<Operation>> {
    let mut s = String::with_capacity(doc.len());
    let mut rest = doc;
    while let Some(i) = rest.find("${") {
        s.push_str(&rest[..i]);
        let tail = &rest[i..];
        let end = tail.find('}').map_or(tail.len(), |e| e + 1);
        s.extend(std::iter::repeat_n(' ', end));
        rest = &tail[end..];
    }
    s.push_str(rest);
    let mut p = tree_sitter::Parser::new();
    p.set_language(&tree_sitter_graphql::LANGUAGE.into()).ok()?;
    let tree = p.parse(&s, None)?;
    let ops = operations_in(tree.root_node(), s.as_bytes());
    if strict && ops.iter().all(|o| o.keys.is_empty()) {
        return None;
    }
    Some(ops)
}

/// The operations under a parsed GraphQL `root`.
fn operations_in(root: Node, src: &[u8]) -> Vec<Operation> {
    let mut ops = Vec::new();
    let mut frags: HashMap<String, Node> = HashMap::new();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    let mut defs = Vec::new();
    while let Some(n) = stack.pop() {
        match n.kind() {
            "operation_definition" => defs.push(n),
            "fragment_definition" => {
                let name = n
                    .named_children(&mut n.walk())
                    .find(|k| k.kind() == "fragment_name")
                    .map(|k| text(k, src).trim().to_string());
                if let (Some(name), Some(set)) = (name, child(n, "selection_set")) {
                    frags.insert(name, set);
                }
            }
            _ => {
                crate::push_named_children(&mut stack, n, &mut cursor);
            }
        }
    }
    for d in defs {
        let kind = child(d, "operation_type")
            .and_then(|t| {
                let t = text(t, src).trim();
                OPS.iter().find(|(k, _)| *k == t).map(|(_, v)| *v)
            })
            .unwrap_or("Query");
        let name = child(d, "name")
            .map(|n| text(n, src).trim().to_string())
            .unwrap_or_default();
        let mut keys = Vec::new();
        if let Some(set) = child(d, "selection_set") {
            root_fields(set, src, &frags, 0, &mut keys);
        }
        let mut seen = BTreeSet::new();
        keys.retain(|k| seen.insert(k.clone()));
        ops.push(Operation {
            kind,
            name,
            keys: keys.into_iter().map(|f| format!("{kind}.{f}")).collect(),
        });
    }
    ops
}

fn child<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).find(|k| k.kind() == kind)
}

fn root_fields(
    set: Node,
    src: &[u8],
    frags: &HashMap<String, Node>,
    depth: u8,
    out: &mut Vec<String>,
) {
    if depth > 4 {
        return;
    }
    let mut c = set.walk();
    for sel in set.named_children(&mut c) {
        let Some(inner) = sel.named_child(0) else {
            continue;
        };
        match inner.kind() {
            "field" => {
                if let Some(name) = child(inner, "name") {
                    let f = text(name, src).trim();
                    if !f.starts_with("__") && !f.is_empty() {
                        out.push(f.to_string());
                    }
                }
            }
            "inline_fragment" => {
                if let Some(s) = child(inner, "selection_set") {
                    root_fields(s, src, frags, depth + 1, out);
                }
            }
            "fragment_spread" => {
                if let Some(s) = child(inner, "fragment_name")
                    .and_then(|n| frags.get(text(n, src).trim()))
                {
                    root_fields(*s, src, frags, depth + 1, out);
                }
            }
            _ => {}
        }
    }
}

fn view(kind: &str, name: &str, at: Node, detail: String) -> ViewRef {
    ViewRef {
        kind: kind.to_string(),
        name: name.to_string(),
        site_line: at.start_position().row as u32 + 1,
        site_byte: at.start_byte() as u32,
        detail,
    }
}

/// A `channel-call` for one key.
fn call_ref(key: &str, line: u32, byte: u32, call: &str) -> ViewRef {
    ViewRef {
        kind: CALL_KIND.to_string(),
        name: key.to_string(),
        site_line: line,
        site_byte: byte,
        detail: format!("protocol={PROTOCOL}\nspace={SPACE}\ncall={call}"),
    }
}

fn doc_refs(name: &str, at: Node, ops: &[Operation], out: &mut Vec<ViewRef>) {
    for op in ops.iter().filter(|o| !o.keys.is_empty()) {
        out.push(view(
            DOC_KIND,
            name,
            at,
            format!(
                "op={}\nkind={}\nkeys={}",
                op.name,
                op.kind,
                op.keys.join(",")
            ),
        ));
    }
}

/// Node kinds of a function body, across the grammars read here.
const FUNCTION_KINDS: &[&str] = &[
    "function_declaration",
    "function_definition",
    "function_expression",
    "function",
    "arrow_function",
    "method_definition",
    "generator_function",
    "generator_function_declaration",
    "lambda",
    "method",
    "singleton_method",
];

/// Whether `n` sits inside a function body.
fn in_function(n: Node) -> bool {
    let mut p = n.parent();
    while let Some(x) = p {
        if FUNCTION_KINDS.contains(&x.kind()) {
            return true;
        }
        p = x.parent();
    }
    false
}

/// The name a value is assigned to: JS `const X = …`, Python `X = …`.
fn assigned_name<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut p = n.parent()?;
    while matches!(
        p.kind(),
        "parenthesized_expression" | "as_expression" | "satisfies_expression"
    ) {
        p = p.parent()?;
    }
    let name = match p.kind() {
        "variable_declarator" => p.child_by_field_name("name")?,
        "assignment" => p.child_by_field_name("left")?,
        _ => return None,
    };
    (name.kind() == "identifier").then(|| text(name, src))
}

/// Emit a document found at `at`: `channel-call`s in a function, else a
/// named `graphql-doc`.
fn document(doc: &str, at: Node, src: &[u8], call: &str, out: &mut Vec<ViewRef>) {
    let ops = operations(doc);
    if ops.iter().all(|o| o.keys.is_empty()) {
        return;
    }
    if in_function(at) {
        let mut seen = BTreeSet::new();
        for k in ops.iter().flat_map(|o| o.keys.iter()) {
            if seen.insert(k) {
                out.push(call_ref(
                    k,
                    at.start_position().row as u32 + 1,
                    at.start_byte() as u32,
                    call,
                ));
            }
        }
    } else if let Some(name) = assigned_name(at, src) {
        doc_refs(name, at, &ops, out);
    }
}

/// A string literal's contents (JS template, Python string).
fn string_text(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "template_string" | "string" => {
            let raw = text(n, src);
            let raw = raw.trim_start_matches(|c: char| c.is_ascii_alphabetic());
            for q in ["\"\"\"", "'''"] {
                if let Some(inner) = raw.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
                    return Some(inner.to_string());
                }
            }
            Some(registrar::unquote(raw))
        }
        "concatenated_string" => {
            let mut c = n.walk();
            let parts: Vec<String> = n
                .named_children(&mut c)
                .filter_map(|k| string_text(k, src))
                .collect();
            Some(parts.join(""))
        }
        _ => None,
    }
}

/// Whether a string holds an operation (`query …`, `mutation …`, `{ …`).
fn looks_like_operation(s: &str) -> bool {
    let t = s
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("");
    t.starts_with('{')
        || ["query", "mutation", "subscription"].iter().any(|k| {
            t.strip_prefix(k)
                .is_some_and(|r| r.is_empty() || r.starts_with([' ', '{', '(', '\t']))
        })
}

fn first_arg(call: Node) -> Option<Node> {
    let args = registrar::arguments_of(call)?;
    if args.kind() == "template_string" {
        return Some(args);
    }
    let mut c = args.walk();
    args.named_children(&mut c).find(|n| n.kind() != "comment")
}

fn callee_last<'s>(call: Node, src: &'s [u8], whole: Option<&'s str>) -> Option<&'s str> {
    verb_in(call, src, whole)
}

/// Record the file's documents, uses and resolvers.
pub fn collect(
    language: &str,
    tree: &tree_sitter::Tree,
    src: &[u8],
    facts: &mut FileFacts,
) {
    let mut out = Vec::new();
    let mut closures = Vec::new();
    let root = tree.root_node();
    match language {
        "graphql" => {
            for op in operations_in(root, src) {
                if !op.name.is_empty() && !op.keys.is_empty() {
                    let name = op.name.clone();
                    doc_refs(&name, root, std::slice::from_ref(&op), &mut out);
                }
            }
        }
        "csharp" => root_types(src, &mut out),
        _ => {
            let uses = graphql_minded(src);
            walk(language, root, src, uses, &mut out, &mut closures);
            // A used name the file imports: where from.
            if js(language) && out.iter().any(|v| v.kind == USE_KIND) {
                let imports = crate::trpc::imports(root, src);
                for v in out.iter_mut().filter(|v| v.kind == USE_KIND) {
                    if let Some((spec, orig)) = imports.get(&v.name) {
                        v.detail.push_str(&format!("\nimport={spec}\norig={orig}"));
                    }
                }
            }
            // A file declaring a document uses it too, library named or not.
            if !uses && out.iter().any(|v| v.kind == DOC_KIND) {
                let mut again = Vec::new();
                walk(language, root, src, true, &mut again, &mut Vec::new());
                out.extend(again.into_iter().filter(|v| v.kind == USE_KIND));
            }
        }
    }
    for c in closures {
        crate::trpc::mint_closure(facts, c, src);
    }
    facts.view_refs.extend(out);
}

fn walk<'t>(
    language: &str,
    root: Node<'t>,
    src: &[u8],
    uses: bool,
    out: &mut Vec<ViewRef>,
    closures: &mut Vec<Node<'t>>,
) {
    let whole = std::str::from_utf8(src).ok();
    let mut stack = vec![root];
    let mut cursor = root.walk();
    while let Some(n) = stack.pop() {
        visit(language, n, src, whole, uses, out, closures);
        crate::push_named_children(&mut stack, n, &mut cursor);
    }
}

fn visit<'t>(
    language: &str,
    n: Node<'t>,
    src: &[u8],
    whole: Option<&str>,
    uses: bool,
    out: &mut Vec<ViewRef>,
    closures: &mut Vec<Node<'t>>,
) {
    let kind = n.kind();
    if js(language) && kind == "pair" {
        resolver_map(n, src, out, closures);
        return;
    }
    // An untagged module-level document: `export const APP = `query …``.
    if js(language)
        && kind == "variable_declarator"
        && let (Some(name), Some(v)) = (
            n.child_by_field_name("name"),
            n.child_by_field_name("value"),
        )
        && name.kind() == "identifier"
        && matches!(v.kind(), "template_string" | "string")
        && !in_function(n)
        && let Some(s) = string_text(v, src)
        && looks_like_operation(&s)
        && let Some(ops) = parse_operations(&s, true)
    {
        doc_refs(text(name, src), v, &ops, out);
        return;
    }
    if language == "python" && kind == "expression_statement" {
        // `QUERY = """query { … }"""` at module level.
        if let Some(a) = n.named_child(0).filter(|a| a.kind() == "assignment")
            && let Some(r) = a.child_by_field_name("right")
            && let Some(s) = string_text(r, src)
            && looks_like_operation(&s)
            && !in_function(n)
            && let Some(name) = a
                .child_by_field_name("left")
                .filter(|l| l.kind() == "identifier")
            && let Some(ops) = parse_operations(&s, true)
        {
            doc_refs(text(name, src), r, &ops, out);
        }
        // graphene `create_user = CreateUser.Field()` in a class body.
        if let Some(a) = n.named_child(0).filter(|a| a.kind() == "assignment")
            && let (Some(l), Some(r)) = (
                a.child_by_field_name("left"),
                a.child_by_field_name("right"),
            )
            && l.kind() == "identifier"
            && r.kind() == "call"
            && let Some(f) = r.child_by_field_name("function")
            && f.kind() == "attribute"
            && f.child_by_field_name("attribute")
                .is_some_and(|x| text(x, src) == "Field")
            && let Some(ty) = f.child_by_field_name("object")
            && let Some(cls) = enclosing_class(n, src)
        {
            out.push(view(
                FIELD_TYPE_KIND,
                &format!("{cls}.{}", text(l, src)),
                n,
                format!("type={}", text(ty, src)),
            ));
        }
        return;
    }
    if language == "ruby" && kind == "call" {
        ruby_field(n, src, out);
    }
    if matches!(language, "kotlin" | "java" | "swift") {
        if (is_call(n) || n.kind() == "object_creation_expression")
            && let Some(name) = operation_class(n, src)
        {
            out.push(view(USE_KIND, name, n, "form=op\ncall=new".to_string()));
        }
        return;
    }
    if !is_call(n) {
        return;
    }
    let Some(verb) = callee_last(n, src, whole) else {
        return;
    };
    // `gql`/`graphql` documents.
    if matches!(verb, "gql" | "graphql")
        && let Some(arg) = first_arg(n)
    {
        if let Some(s) = string_text(arg, src) {
            document(&s, n, src, verb, out);
            return;
        }
    }
    if !uses {
        return;
    }
    // A codegen hook: `useGetUsersQuery()`.
    if js(language)
        && verb.starts_with("use")
        && !GENERIC_HOOKS.contains(&verb)
        && ["Query", "Mutation", "Subscription"]
            .iter()
            .any(|s| verb.ends_with(s))
        && registrar::callee_of(n).is_some_and(|c| c.kind() == "identifier")
    {
        out.push(view(USE_KIND, verb, n, format!("form=op\ncall={verb}")));
        return;
    }
    let lower = verb.to_ascii_lowercase();
    if !USE_VERB_HINTS.iter().any(|h| lower.contains(h))
        || CACHE_VERB_PREFIXES.iter().any(|p| lower.starts_with(p))
    {
        return;
    }
    let Some(args) = registrar::arguments_of(n) else {
        return;
    };
    let mut names: Vec<&str> = Vec::new();
    let mut c = args.walk();
    for a in args.named_children(&mut c) {
        match a.kind() {
            "identifier" => names.push(text(a, src)),
            "keyword_argument" => {
                if let Some(v) = a
                    .child_by_field_name("value")
                    .filter(|v| v.kind() == "identifier")
                {
                    names.push(text(v, src));
                }
            }
            "object" => {
                let mut cc = a.walk();
                for p in a.named_children(&mut cc) {
                    let option = |k: &str| {
                        matches!(k, "query" | "mutation" | "subscription" | "document")
                    };
                    if p.kind() == "pair"
                        && let (Some(k), Some(v)) =
                            (p.child_by_field_name("key"), p.child_by_field_name("value"))
                        && option(text(k, src))
                        && v.kind() == "identifier"
                    {
                        names.push(text(v, src));
                    } else if p.kind() == "shorthand_property_identifier"
                        && option(text(p, src))
                    {
                        // `{ query }`: the local named like the option.
                        names.push(text(p, src));
                    }
                }
            }
            _ => {}
        }
    }
    for name in names {
        out.push(view(USE_KIND, name, n, format!("call={verb}")));
    }
}

/// An Apollo Kotlin/Java/Swift operation class constructed (`GetUsersQuery()`).
fn operation_class<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let callee = n
        .child_by_field_name("type")
        .or_else(|| registrar::callee_of(n))?;
    let t = text(callee, src).trim();
    let t = t.split('<').next().unwrap_or(t);
    let last = t.rsplit('.').next().unwrap_or(t);
    (last.starts_with(|c: char| c.is_ascii_uppercase())
        && last.chars().all(|c| c.is_alphanumeric() || c == '_')
        && ["Query", "Mutation", "Subscription"]
            .iter()
            .any(|s| last.len() > s.len() && last.ends_with(s)))
    .then_some(last)
}

/// The enclosing class's own name (Python, Ruby).
fn enclosing_class<'s>(n: Node, src: &'s [u8]) -> Option<&'s str> {
    let mut p = n.parent();
    while let Some(x) = p {
        if matches!(x.kind(), "class_definition" | "class") {
            let name = x.child_by_field_name("name")?;
            let t = text(name, src);
            return Some(t.rsplit("::").next().unwrap_or(t));
        }
        p = x.parent();
    }
    None
}

/// graphql-ruby `field :name, mutation: M` / `resolver: R` /
/// `resolver_method: :m`.
fn ruby_field(n: Node, src: &[u8], out: &mut Vec<ViewRef>) {
    if n.child_by_field_name("receiver").is_some()
        || n.child_by_field_name("method")
            .is_none_or(|m| text(m, src) != "field")
    {
        return;
    }
    let Some(args) = n.child_by_field_name("arguments") else {
        return;
    };
    let mut c = args.walk();
    let list: Vec<Node> = args.named_children(&mut c).collect();
    let Some(name) = list
        .first()
        .filter(|a| a.kind() == "simple_symbol")
        .map(|a| text(*a, src).trim_start_matches(':'))
    else {
        return;
    };
    let Some(cls) = enclosing_class(n, src) else {
        return;
    };
    for p in list.iter().filter(|a| a.kind() == "pair") {
        let (Some(k), Some(v)) =
            (p.child_by_field_name("key"), p.child_by_field_name("value"))
        else {
            continue;
        };
        let key = text(k, src).trim_end_matches(':').trim_start_matches(':');
        let detail = match key {
            "mutation" | "resolver" | "subscription" => format!("type={}", text(v, src)),
            "resolver_method" | "method" => {
                format!("method={}", text(v, src).trim_start_matches(':'))
            }
            _ => continue,
        };
        out.push(view(FIELD_TYPE_KIND, &format!("{cls}.{name}"), n, detail));
    }
}

/// A JS/TS `Query: { users: fn, … }` property of a resolver map.
fn resolver_map<'t>(
    pair: Node<'t>,
    src: &[u8],
    out: &mut Vec<ViewRef>,
    closures: &mut Vec<Node<'t>>,
) {
    let (Some(k), Some(v)) = (
        pair.child_by_field_name("key"),
        pair.child_by_field_name("value"),
    ) else {
        return;
    };
    let ty = registrar::unquote(text(k, src));
    if !OPS.iter().any(|(_, t)| *t == ty) || v.kind() != "object" {
        return;
    }
    let mut c = v.walk();
    for p in v.named_children(&mut c) {
        let (field, handler) = match p.kind() {
            "pair" => {
                let (Some(fk), Some(fv)) =
                    (p.child_by_field_name("key"), p.child_by_field_name("value"))
                else {
                    continue;
                };
                if fk.kind() == "computed_property_name" {
                    continue;
                }
                // `{ subscribe, resolve }`: the subscription's source.
                let fv = if fv.kind() == "object" {
                    let mut cc = fv.walk();
                    let inner: Vec<Node> = fv.named_children(&mut cc).collect();
                    let pick = ["subscribe", "resolve"].iter().find_map(|want| {
                        inner.iter().find_map(|x| match x.kind() {
                            "pair" => x
                                .child_by_field_name("key")
                                .filter(|kk| text(*kk, src) == *want)
                                .and_then(|_| x.child_by_field_name("value")),
                            "method_definition" => x
                                .child_by_field_name("name")
                                .filter(|kk| text(*kk, src) == *want)
                                .map(|_| *x),
                            _ => None,
                        })
                    });
                    match pick {
                        Some(x) => x,
                        None => continue,
                    }
                } else {
                    fv
                };
                (registrar::unquote(text(fk, src)), fv)
            }
            "method_definition" => {
                let Some(name) = p.child_by_field_name("name") else {
                    continue;
                };
                (text(name, src).to_string(), p)
            }
            "shorthand_property_identifier" => (text(p, src).to_string(), p),
            _ => continue,
        };
        let detail = match handler.kind() {
            "arrow_function"
            | "function_expression"
            | "function"
            | "method_definition" => {
                closures.push(handler);
                format!("fnbyte={}", handler.start_byte())
            }
            "identifier" | "shorthand_property_identifier" => {
                format!("fn={}", text(handler, src))
            }
            _ => continue,
        };
        out.push(view(RESOLVER_KIND, &format!("{ty}.{field}"), p, detail));
    }
}

static HC_REGISTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"Add(Query|Mutation|Subscription)Type\s*(?:<\s*([\w.]+)\s*>|\(\s*typeof\s*\(\s*([\w.]+)\s*\))",
    )
    .unwrap()
});
static HC_CLASS_ATTR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"\[\s*(?:(Query|Mutation|Subscription)Type|ExtendObjectType\s*(?:<\s*(Query|Mutation|Subscription)\s*>|\(\s*(?:"(Query|Mutation|Subscription)"|OperationTypeNames\.(Query|Mutation|Subscription)|typeof\s*\(\s*(Query|Mutation|Subscription)\s*\)|Name\s*=\s*"(Query|Mutation|Subscription)")))[^\]]*\][^{;]*?\bclass\s+(\w+)"#,
    )
    .unwrap()
});

/// Hot Chocolate operation types: `graphql-root-type` named by the class,
/// `op=Query`.
fn root_types(src: &[u8], out: &mut Vec<ViewRef>) {
    let Ok(s) = std::str::from_utf8(src) else {
        return;
    };
    let line_of = |at: usize| s[..at].matches('\n').count() as u32 + 1;
    let mut push = |op: &str, class: &str, at: usize| {
        let class = class.rsplit('.').next().unwrap_or(class);
        out.push(ViewRef {
            kind: ROOT_TYPE_KIND.to_string(),
            name: class.to_string(),
            site_line: line_of(at),
            site_byte: at as u32,
            detail: format!("op={op}"),
        });
    };
    for c in HC_REGISTER.captures_iter(s) {
        let class = c.get(2).or_else(|| c.get(3)).map_or("", |m| m.as_str());
        push(&c[1], class, c.get(0).map_or(0, |m| m.start()));
    }
    for c in HC_CLASS_ATTR.captures_iter(s) {
        let op = (1..=6).find_map(|i| c.get(i)).map_or("", |m| m.as_str());
        push(op, &c[7], c.get(0).map_or(0, |m| m.start()));
    }
}

/// A document's place in the run, for [`settle_uses`].
struct Doc {
    file: usize,
    lang_js: bool,
    path: String,
    op: String,
    kind: String,
    keys: Vec<String>,
}

/// Turn every `graphql-use` into `channel-call`s at the use: the
/// documents it names by const (the same file's, else those of the
/// declaring files nearest it), else by operation name (`GetUsersQuery`,
/// `useGetUsersQuery`, `GetUsersDocument` → operation `GetUsers`).
pub fn settle_uses(facts: &mut [&mut FileFacts]) {
    if !facts
        .iter()
        .any(|f| f.view_refs.iter().any(|v| v.kind == USE_KIND))
    {
        return;
    }
    let mut by_const: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut by_op: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut docs: Vec<Doc> = Vec::new();
    // Simple names of JS/TS definitions: a codegen hook the tree defines
    // is reached through its own body.
    let mut js_defs: BTreeSet<String> = BTreeSet::new();
    for (i, f) in facts.iter().enumerate() {
        if js(&f.language) {
            js_defs.extend(f.definitions.iter().map(|d| d.simple_name.clone()));
        }
        for v in f.view_refs.iter().filter(|v| v.kind == DOC_KIND) {
            let field = |k: &str| crate::angularjs::field(&v.detail, k).unwrap_or("");
            let d = Doc {
                file: i,
                lang_js: js(&f.language),
                path: f.path.to_string_lossy().replace('\\', "/"),
                op: field("op").to_string(),
                kind: field("kind").to_string(),
                keys: field("keys")
                    .split(',')
                    .filter(|k| !k.is_empty())
                    .map(str::to_string)
                    .collect(),
            };
            let at = docs.len();
            if f.language != "graphql" {
                by_const.entry(v.name.clone()).or_default().push(at);
            }
            if !d.op.is_empty() {
                // Codegen capitalizes (`query loosByGeohash` →
                // `useLoosByGeohashQuery`): operation names ignore case.
                by_op.entry(d.op.to_ascii_lowercase()).or_default().push(at);
            }
            docs.push(d);
        }
    }
    if docs.is_empty() {
        return;
    }
    let shared = |a: &str, b: &str| {
        let dir = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_string();
        let (a, b) = (dir(a), dir(b));
        a.split('/')
            .zip(b.split('/'))
            .take_while(|(x, y)| x == y)
            .count()
    };
    for (i, f) in facts.iter_mut().enumerate() {
        let here = f.path.to_string_lossy().replace('\\', "/");
        let here_js = js(&f.language);
        let mut add = Vec::new();
        for v in f.view_refs.iter().filter(|v| v.kind == USE_KIND) {
            let field = |k: &str| crate::angularjs::field(&v.detail, k).unwrap_or("");
            let call = field("call");
            let nearest = |cands: Vec<usize>| -> Vec<usize> {
                if let Some(own) = cands.iter().find(|d| docs[**d].file == i) {
                    let own_file = docs[*own].file;
                    return cands
                        .into_iter()
                        .filter(|d| docs[*d].file == own_file)
                        .collect();
                }
                let best = cands
                    .iter()
                    .map(|d| shared(&here, &docs[*d].path))
                    .max()
                    .unwrap_or(0);
                cands
                    .into_iter()
                    .filter(|d| shared(&here, &docs[*d].path) == best)
                    .collect()
            };
            let mut found: Vec<usize> = Vec::new();
            if field("form") != "op" {
                let import = crate::angularjs::field(&v.detail, "import");
                let name = crate::angularjs::field(&v.detail, "orig")
                    .filter(|o| *o != "default")
                    .unwrap_or(&v.name);
                let cands: Vec<usize> = by_const
                    .get(name)
                    .into_iter()
                    .flatten()
                    .copied()
                    .filter(|d| docs[*d].lang_js == here_js)
                    .collect();
                found = match import {
                    // The module the file imports it from, when the tree
                    // holds it; a package's document is not in the tree.
                    Some(spec) => {
                        let score = |d: &usize| {
                            crate::trpc::spec_score(&here, spec, &docs[*d].path)
                        };
                        let best = cands.iter().map(score).max().unwrap_or(0);
                        cands
                            .into_iter()
                            .filter(|d| best > 0 && score(d) == best)
                            .collect()
                    }
                    None => nearest(cands),
                };
            }
            if found.is_empty() {
                if field("form") == "op" && js_defs.contains(&v.name) && here_js {
                    continue;
                }
                if let Some((op, kind)) = operation_of(&v.name) {
                    let cands: Vec<usize> = by_op
                        .get(&op.to_ascii_lowercase())
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|d| kind.is_none_or(|k| docs[*d].kind == k))
                        .collect();
                    found = nearest(cands);
                }
            }
            let mut seen = BTreeSet::new();
            for d in found {
                for k in &docs[d].keys {
                    if seen.insert(k.clone()) {
                        add.push(call_ref(k, v.site_line, v.site_byte, call));
                    }
                }
            }
        }
        f.view_refs.extend(add);
    }
}

/// The operation a generated name stands for: `useGetUsersQuery`,
/// `useGetUsersLazyQuery`, `GetUsersQuery`, `GetUsersDocument` →
/// (`GetUsers`, its type when the name says).
fn operation_of(name: &str) -> Option<(&str, Option<&'static str>)> {
    let n = name
        .strip_prefix("use")
        .filter(|r| r.starts_with(|c: char| c.is_ascii_uppercase()))
        .unwrap_or(name);
    for (suffix, kind) in [
        ("LazyQuery", Some("Query")),
        ("SuspenseQuery", Some("Query")),
        ("Query", Some("Query")),
        ("Mutation", Some("Mutation")),
        ("Subscription", Some("Subscription")),
        ("Document", None),
    ] {
        if let Some(op) = n.strip_suffix(suffix).filter(|o| !o.is_empty()) {
            return Some((op, kind));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_matches_words_ignoring_ascii_case() {
        assert!(applies("typescript", b"const Q = `QUERY { a }`"));
        assert!(applies("python", b"import Graphene"));
        assert!(!applies("python", b"def f(): return 1"));
        assert!(applies("ruby", b"field :f, Mutation: M"));
        assert!(!applies("ruby", b"def mutation; end"));
        assert!(applies("csharp", b"using HotChocolate;"));
        assert!(applies("kotlin", b"import com.APOLLOgraphql"));
        assert!(!applies("go", b"graphql"));
        assert!(graphql_minded(b"import { useQuery } from '@Urql/core'"));
        assert!(!graphql_minded(b"query { a }"));
    }

    #[test]
    fn root_fields_of_documents() {
        let ops = operations(
            "query GetBooks($id: ID) { books top: topBook ...F ... on Query { authors } __typename }\n\
             fragment F on Query { shelf }\n\
             mutation { addBook(t: 1) { id } }\n${Other}",
        );
        assert_eq!(ops.len(), 2);
        assert_eq!(ops[0].name, "GetBooks");
        assert_eq!(
            ops[0].keys,
            vec![
                "Query.books",
                "Query.topBook",
                "Query.shelf",
                "Query.authors"
            ]
        );
        assert_eq!(ops[1].keys, vec!["Mutation.addBook"]);
        assert_eq!(operations("{ me { id } }")[0].keys, vec!["Query.me"]);
    }

    #[test]
    fn generated_names() {
        assert_eq!(
            operation_of("useGetUsersQuery"),
            Some(("GetUsers", Some("Query")))
        );
        assert_eq!(operation_of("GetUsersDocument"), Some(("GetUsers", None)));
        assert_eq!(
            operation_of("CreateHeroMutation"),
            Some(("CreateHero", Some("Mutation")))
        );
        assert_eq!(operation_of("Query"), None);
        assert!(looks_like_operation("\n  # x\n  query Q { a }"));
        assert!(!looks_like_operation("SELECT 1"));
        assert!(!looks_like_operation("query_string"));
    }

    #[test]
    fn hot_chocolate_root_types() {
        let mut out = Vec::new();
        root_types(
            br#"services.AddGraphQLServer().AddQueryType<Query>().AddMutationType(typeof(App.Mut));
[ExtendObjectType(OperationTypeNames.Mutation)]
public sealed class BookMutations { }
[QueryType]
public static partial class UserQueries { }"#,
            &mut out,
        );
        let got: Vec<(String, String)> = out
            .iter()
            .map(|v| (v.name.clone(), v.detail.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("Query".into(), "op=Query".into()),
                ("Mut".into(), "op=Mutation".into()),
                ("BookMutations".into(), "op=Mutation".into()),
                ("UserQueries".into(), "op=Query".into()),
            ]
        );
    }
}
