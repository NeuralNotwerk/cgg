//! HTTP client requests, recorded as `channel-call` view refs (protocol
//! `http`, space `route`) for `cgg_resolve::frameworks::http`, which joins
//! them to the server routes framework detection entered.
//!
//! Which calls count is the table
//! `cgg_core::frameworks::rules::HTTP_CLIENTS`: per language, the import a
//! file must carry, the receivers the verb is written through and the
//! verbs with their method (`axios.post`, `requests.request("POST", u)`,
//! `webClient.post().uri(u)`, `GetAsync`, Go `http.NewRequest`, …). The
//! URL is the first argument (or `url:`/`uri:` option or keyword) that
//! reads as one: a string literal, a template or format string, a
//! concatenation, a `Uri.parse(…)`/`URI.create(…)`/`URL(string:)`
//! wrapper, or a variable assigned one of those earlier in the function
//! or the file. Interpolated parts become `{}`.
//!
//! The key is `METHOD path` (`*` for a method the call does not state):
//! scheme, host, query and fragment dropped, a leading interpolated base
//! (`${API}/users`) dropped and the path then marked relative (no leading
//! `/`), every segment holding a parameter (`{}`, `:id`, `<id>`, `%s`,
//! `*`) read as the wildcard `{}`, literal segments lowercased.
//!
//! Declarative clients are read off their interfaces: a method of a
//! `@FeignClient`, Micronaut `@Client` or `@HttpExchange` interface, or
//! of any interface in a file importing Retrofit or Refit, carrying a
//! mapping annotation (`@GetMapping`, `@GET`, `@Get`, `@GetExchange`,
//! `[Get]`) is a request of that method and path, the class-level path
//! prefixed. Class-level route prefixes of servers (`@RequestMapping`,
//! `@Controller('users')`, `[Route("api/[controller]")]`, JAX-RS `@Path`)
//! are recorded as `http-prefix` view refs for the linker.
//!
//! A call with a closure among its arguments, inside a decorator, or (the
//! linker checks) on the line of a framework entry is a route
//! registration, never a request. A side channel like every view ref: no
//! call resolver reads it.

use std::sync::LazyLock;

use cgg_core::FileFacts;
use cgg_core::facts::{ImportRecord, ViewRef};
use cgg_core::frameworks::rules::{
    HTTP_CLIENT_INTERFACE_MARKERS, HTTP_CLIENTS, HTTP_DECLARATIVE_ANNOTATIONS,
    HTTP_DECLARATIVE_CLASS_MARKERS, HTTP_DECLARATIVE_IMPORTS, HTTP_PREFIX_ANNOTATIONS,
    HTTP_SERVER_RECEIVERS, HttpCall, HttpClient, HttpMethodFrom,
};
use regex::Regex;
use tree_sitter::Node;

use crate::channels::{CALL_KIND, callee_path, import_has_prefix, verb_in};
use crate::http_mounts::{self, MountPath};
use crate::http_paths::Constants;
use crate::plugins::registrar;

/// The protocol HTTP requests are recorded under.
pub const PROTOCOL: &str = "http";
/// The key space of a route.
pub const SPACE: &str = "route";
/// `ViewRef::kind` of a class-level route prefix (`name` the prefix as
/// written, `detail` `class=<simple name>`).
pub const PREFIX_KIND: &str = "http-prefix";

/// `ViewRef::kind` of the prefix a project's own route attribute stands
/// for (`class ApiV1Attribute : RouteAttribute` built with its base's
/// `"api/v1/[controller]"`; a Spring `@RequestMapping("/api")
/// @interface ApiV1`): `name` the prefix, `detail` `class=<name used>`.
pub const PREFIX_ATTRIBUTE_KIND: &str = "http-prefix-attribute";
/// `ViewRef::kind` of a controller with no prefix of its own that carries
/// annotations no table names: `name` them, comma-separated, `detail`
/// `class=<simple name>`.
pub const PREFIX_USE_KIND: &str = "http-prefix-use";

/// `ViewRef::kind` of a method of a declarative HTTP client interface
/// (`HTTP_CLIENT_INTERFACE_MARKERS`, or any interface in a Retrofit or
/// Refit file): `name` the method, at its first byte. Its mapping
/// annotation describes the request it sends, so a server framework's
/// rule never enters it.
pub const DECL_CLIENT_KIND: &str = "http-decl-client";

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

/// Languages whose classes may carry route prefixes or declarative
/// client annotations.
const ANNOTATED_LANGS: &[&str] = &["java", "kotlin", "csharp", "typescript", "scala"];

fn detect_matches(detect: &[&str], imports: &[ImportRecord]) -> bool {
    detect.is_empty()
        || detect.iter().any(|p| {
            imports.iter().any(|i| match p.strip_prefix('*') {
                Some(suffix) => i.path.trim().ends_with(suffix),
                None => import_has_prefix(&i.path, p),
            })
        })
}

/// Per client table (in `HTTP_CLIENTS` order), what its sites need
/// written in the file: one of its verbs, and, when it names its
/// receivers (and takes neither a bare call nor any receiver), one of
/// them. A site's verb and receiver are read from the file's text, so a
/// table naming none of them matches no site of the file.
static TABLE_WORDS: LazyLock<
    Vec<(Option<regex::bytes::Regex>, Option<regex::bytes::Regex>)>,
> = LazyLock::new(|| {
    let any_of = |words: &mut dyn Iterator<Item = &str>| {
        let alts: Vec<String> = words.map(regex::escape).collect();
        regex::bytes::Regex::new(&alts.join("|")).unwrap()
    };
    HTTP_CLIENTS
        .iter()
        .map(|c| {
            // A table with no verb matches no site.
            let verbs = (!c.calls.is_empty())
                .then(|| any_of(&mut c.calls.iter().map(|h| h.verb)));
            let receivers = (!c.receivers.is_empty()
                && !c.receivers.iter().any(|r| r.is_empty() || *r == "*"))
            .then(|| any_of(&mut c.receivers.iter().copied()));
            (verbs, receivers)
        })
        .collect()
});

/// The client tables of `language` whose import evidence the file
/// carries and whose verbs (and named receivers) it writes.
fn clients_for(
    language: &str,
    imports: &[ImportRecord],
    src: &[u8],
) -> Vec<&'static HttpClient> {
    HTTP_CLIENTS
        .iter()
        .zip(TABLE_WORDS.iter())
        .filter(|(c, (verbs, receivers))| {
            c.language == language
                && detect_matches(c.detect, imports)
                && verbs.as_ref().is_some_and(|v| v.is_match(src))
                && receivers.as_ref().is_none_or(|r| r.is_match(src))
        })
        .map(|(c, _)| c)
        .collect()
}

/// The names of the class annotations `class_prefix_and_clients` reads.
static CLASS_ANNOTATION_WORDS: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    let words: Vec<String> = HTTP_PREFIX_ANNOTATIONS
        .iter()
        .chain(HTTP_CLIENT_INTERFACE_MARKERS)
        // A controller whose prefix is an attribute of the project's own.
        .chain(&["ApiController", "ControllerBase", "RouteAttribute"])
        .map(|w| regex::escape(w))
        .collect();
    regex::bytes::Regex::new(&words.join("|")).unwrap()
});

/// The JAX-RS method annotations `jaxrs_methods` reads.
static METHOD_WORDS: LazyLock<regex::bytes::Regex> =
    LazyLock::new(|| regex::bytes::Regex::new(&METHODS.join("|")).unwrap());

/// Whether a file of `language` may hold HTTP client calls or route
/// prefixes.
pub fn applies(language: &str, imports: &[ImportRecord], src: &[u8]) -> bool {
    if ANNOTATED_LANGS.contains(&language) {
        // With no client table, only a class annotation records anything
        // (a route prefix, a declarative client, a JAX-RS method), and its
        // name is written in the file: a file naming none of them holds
        // nothing to collect.
        return !clients_for(language, imports, src).is_empty()
            || HTTP_DECLARATIVE_IMPORTS
                .iter()
                .any(|p| imports.iter().any(|i| import_has_prefix(&i.path, p)))
            || CLASS_ANNOTATION_WORDS.is_match(src)
            || matches!(language, "java" | "kotlin" | "scala")
                && METHOD_WORDS.is_match(src);
    }
    if language == "swift" && contains(src, b"URLSession") {
        return true;
    }
    !clients_for(language, imports, src).is_empty()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    std::str::from_utf8(&src[n.byte_range()]).unwrap_or("")
}

/// One call site.
struct Site {
    verb: String,
    /// Receiver as written, `None` for a bare call.
    receiver: Option<String>,
    args: Vec<String>,
    /// Text after the callee: arguments and a trailing block, where a
    /// method option may sit.
    tail: String,
    /// The call chain holding the call (outermost), for `Chain` methods.
    chain: String,
    has_closure: bool,
    site_byte: u32,
    site_line: u32,
    /// The enclosing function up to the call, for variable lookups.
    scope: (usize, usize),
    /// The whole enclosing function.
    func: (usize, usize),
}

/// Record every HTTP client request, declarative client method and
/// class-level route prefix of the file.
pub fn collect(
    language: &str,
    tree: &tree_sitter::Tree,
    src: &[u8],
    facts: &mut FileFacts,
) {
    let clients = clients_for(language, &facts.imports, src);
    let declarative_import = HTTP_DECLARATIVE_IMPORTS
        .iter()
        .any(|p| facts.imports.iter().any(|i| import_has_prefix(&i.path, p)));
    let swift_session = language == "swift" && contains(src, b"URLSession");
    let mut out = Vec::new();
    let mut sites = Vec::new();
    let valid = std::str::from_utf8(src).ok();
    let whole = valid.unwrap_or("");
    let constants = Constants::new(language, whole, &facts.locals);
    let annotated = ANNOTATED_LANGS.contains(&language);
    let class_like = crate::KindTable::new(&tree.language(), is_class_like);
    let call_or_creation = crate::KindTable::new(&tree.language(), |k| {
        crate::channels::is_call_kind(k) || is_creation(k)
    });
    let mut cursor = tree.root_node().walk();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        if annotated && class_like.has(node) {
            class_prefix_and_clients(
                language,
                node,
                src,
                declarative_import,
                &constants,
                &mut out,
            );
        }
        if (!clients.is_empty() || swift_session)
            && call_or_creation.has(node)
            && let Some(site) = tree_site(node, src, valid, &|v| {
                (swift_session && v == "URL")
                    || clients.iter().any(|c| c.calls.iter().any(|h| h.verb == v))
            })
        {
            sites.push(site);
        }
        crate::push_named_children(&mut stack, node, &mut cursor);
    }
    for site in &sites {
        if swift_session && site.verb == "URL" && site.receiver.is_none() {
            if let Some(path) = url_of_args(site, whole, &constants) {
                let scope = &whole[site.func.0..site.func.1.min(whole.len())];
                let method = SWIFT_HTTP_METHOD
                    .captures(scope)
                    .and_then(|c| method_word(&c[1]))
                    .unwrap_or("GET");
                out.push(call_ref(site, method, &path));
            }
            continue;
        }
        for c in &clients {
            let Some(call) = c.calls.iter().find(|h| h.verb == site.verb) else {
                continue;
            };
            if !receiver_ok(c, site) {
                continue;
            }
            if let Some(mut r) = request_of(call, site, whole, &constants) {
                if language == "python"
                    && let Some(name) = imported_base(site, &constants, &facts.imports)
                {
                    r.detail.push_str(&format!("\n{BASE_FIELD}{name}"));
                }
                out.push(r);
                break;
            }
        }
    }
    facts.view_refs.extend(out);
}

/// The base a Python request's URL starts with when another file declares
/// it (`requests.get(f"{BASE_URL}/users")`).
fn imported_base(
    site: &Site,
    constants: &Constants<'_>,
    imports: &[ImportRecord],
) -> Option<String> {
    let first = strip_label(site.args.first()?);
    template_of(first, 0)?.strip_prefix("{}")?;
    let name = constants
        .path_from(first, site.site_byte as usize)
        .filter(|n| n.split('.').all(|s| !s.is_empty() && s != "self"))?;
    let head = name.split('.').next()?;
    imports
        .iter()
        .any(|i| {
            i.path == head
                || i.alias
                    .split(',')
                    .any(|a| a.rsplit(" as ").next().is_some_and(|l| l.trim() == head))
        })
        .then_some(name)
}

fn call_ref(site: &Site, method: &str, path: &str) -> ViewRef {
    ViewRef {
        kind: CALL_KIND.into(),
        name: format!("{method} {path}"),
        site_line: site.site_line,
        site_byte: site.site_byte,
        detail: format!(
            "protocol={PROTOCOL}\nspace={SPACE}\ncall={}\nshape=call",
            site.verb
        ),
    }
}

fn receiver_ok(c: &HttpClient, site: &Site) -> bool {
    let last = site.receiver.as_deref().map(receiver_last);
    if let Some(l) = last
        && HTTP_SERVER_RECEIVERS.contains(&l)
    {
        return false;
    }
    if c.receivers.is_empty() {
        return true;
    }
    match last {
        None => c.receivers.contains(&""),
        Some(l) => c.receivers.contains(&"*") || c.receivers.contains(&l),
    }
}

/// The last plain segment of a receiver: `this.http` → `http`,
/// `request(app)` → `request`, `Net::HTTP` → `HTTP`.
fn receiver_last(recv: &str) -> &str {
    let mut r = recv.trim();
    // Drop trailing call groups: `request(app)`, `R()`.
    while r.ends_with(')') {
        match matching_open(r) {
            Some(i) => r = r[..i].trim_end(),
            None => break,
        }
    }
    let r = r.trim_end_matches(['!', '?']);
    let cut = r.rfind(['.', ':', '>', '\\']).map(|i| i + 1).unwrap_or(0);
    &r[cut..]
}

/// Index of the `(` matching the `)` that ends `s`.
fn matching_open(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, ch) in s.char_indices().rev() {
        match ch {
            ')' => depth += 1,
            '(' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

fn request_of(
    call: &HttpCall,
    site: &Site,
    whole: &str,
    constants: &Constants<'_>,
) -> Option<ViewRef> {
    let n = site.args.len();
    if n < call.min_args as usize || n > call.max_args as usize || site.has_closure {
        return None;
    }
    let path = url_of_args(site, whole, constants)?;
    let method = match call.method {
        HttpMethodFrom::Is(m) => m,
        HttpMethodFrom::Args(default) => {
            method_in(site).unwrap_or(if default.is_empty() { "*" } else { default })
        }
        HttpMethodFrom::Chain => method_in_chain(&site.chain).unwrap_or("GET"),
    };
    let mut out = call_ref(site, method, &path);
    // `${API_BASE}/users` with the base of another file: the path alone
    // stays the key, and the pipeline reads the base ([`BASE_FIELD`]).
    if matches!(constants.language, "javascript" | "typescript")
        && !path.starts_with('/')
        && let Some(name) = base_name(site, whole)
    {
        out.detail.push_str(&format!("\n{BASE_FIELD}{name}"));
    }
    Some(out)
}

/// Detail line of a Python or JS/TS client request naming the constant its URL
/// starts at, which its file gives no value.
pub const BASE_FIELD: &str = "base=";
/// Detail line of the same request once that constant is read: the path
/// with the base written out.
pub const BASED_FIELD: &str = "based=";

/// The name a request's URL starts with: `BASE` of `` `${BASE}/x` `` and
/// of `cfg.BASE + "/x"`, written as an argument, a `url:` option or a
/// variable.
fn base_name(site: &Site, whole: &str) -> Option<String> {
    static LEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(?:`\$\{\s*([A-Za-z_$][\w$.]*)\s*\}|([A-Za-z_$][\w$.]*)\s*\+)")
            .unwrap()
    });
    let named = |v: &str| {
        let c = LEADING.captures(v.trim())?;
        Some(c.get(1).or(c.get(2))?.as_str().to_string())
    };
    site.args.iter().find_map(|a| {
        let mut v = strip_label(a);
        if v.starts_with('{') {
            v = split_top(&v[URL_KEY.find(v)?.end()..], ',')[0].trim();
        }
        named(v).or_else(|| named(&var_template(v, site, whole)?.0))
    })
}

/// The path a request naming `path` after a base of value `base` asks
/// for; `None` for another service's.
pub fn based_path(base: &str, path: &str) -> Option<String> {
    client_path(&format!("{}/{path}", base.trim_end_matches('/')), true)
        .filter(|p| p.starts_with('/'))
}

fn is_class_like(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration"
            | "interface_declaration"
            | "abstract_class_declaration"
            | "annotation_type_declaration"
            | "object_declaration"
            | "class_definition"
            | "trait_definition"
    )
}

fn is_creation(kind: &str) -> bool {
    kind == "object_creation_expression"
        || kind == "new_expression"
        || kind == "instance_creation_expression"
        || kind == "implicit_object_creation_expression"
}

const CHAIN_KINDS: &[&str] = &[
    "call_expression",
    "method_invocation",
    "invocation_expression",
    "member_expression",
    "field_access",
    "member_access_expression",
    "navigation_expression",
    "call_suffix",
    "selector_expression",
    "field_expression",
    "postfix_expression",
    "call",
];

fn tree_site(
    node: Node,
    src: &[u8],
    whole: Option<&str>,
    wanted: &dyn Fn(&str) -> bool,
) -> Option<Site> {
    let (verb, receiver) = if is_creation(node.kind()) {
        let ty = node
            .child_by_field_name("type")
            .or_else(|| node.child_by_field_name("constructor"))
            .or_else(|| {
                let mut c = node.walk();
                node.named_children(&mut c)
                    .find(|n| !n.kind().contains("argument"))
            })?;
        let t = text(ty, src);
        let t = t.split('<').next().unwrap_or(t).trim();
        let verb = receiver_last(t);
        if !wanted(verb) {
            return None;
        }
        (verb.to_string(), None)
    } else {
        let verb = verb_in(node, src, whole)?;
        if !wanted(verb) {
            return None;
        }
        let verb = verb.to_string();
        let recv = node
            .child_by_field_name("object")
            .or_else(|| node.child_by_field_name("receiver"))
            .or_else(|| node.child_by_field_name("scope"))
            .map(|n| text(n, src).to_string())
            .or_else(|| {
                let p = callee_path(node, src)?;
                let p = p.replace('\\', ".");
                let r = p.strip_suffix(verb.as_str())?.strip_suffix('.')?;
                (!r.is_empty()).then(|| r.to_string())
            });
        (verb, recv)
    };
    if verb.is_empty() {
        return None;
    }
    // A decorator or annotation's call is a route registration.
    let mut p = node.parent();
    for _ in 0..3 {
        let Some(n) = p else { break };
        if matches!(
            n.kind(),
            "decorator" | "annotation" | "marker_annotation" | "attribute_list"
        ) {
            return None;
        }
        p = n.parent();
    }
    let args_node = registrar::arguments_of(node);
    let mut args = Vec::new();
    let mut has_closure = false;
    if let Some(a) = args_node {
        let mut c = a.walk();
        for arg in a.named_children(&mut c) {
            if arg.kind().contains("comment") {
                continue;
            }
            if registrar::is_closure(arg) || closure_within(arg) {
                has_closure = true;
            }
            args.push(text(arg, src).to_string());
        }
    }
    // The callee's own end: what follows is arguments and a trailing block.
    let callee_end = registrar::callee_of(node)
        .filter(|c| c.end_byte() <= node.end_byte() && !is_creation(node.kind()))
        .map(|c| c.end_byte())
        .unwrap_or(node.start_byte());
    let tail = std::str::from_utf8(&src[callee_end..node.end_byte()])
        .unwrap_or("")
        .to_string();
    let mut top = node;
    while let Some(parent) = top.parent() {
        if CHAIN_KINDS.contains(&parent.kind()) {
            top = parent;
        } else {
            break;
        }
    }
    let chain = text(top, src).to_string();
    let mut scope_node = node;
    let mut scope = (0, src.len());
    let mut func = (0, src.len());
    while let Some(parent) = scope_node.parent() {
        let k = parent.kind();
        if (k.contains("function") || k.contains("method") || k == "func_literal")
            && !k.contains("call")
            && !k.contains("invocation")
        {
            scope = (parent.start_byte(), node.start_byte());
            func = (parent.start_byte(), parent.end_byte());
            break;
        }
        scope_node = parent;
    }
    if scope.1 == src.len() {
        scope = (0, node.start_byte());
    }
    Some(Site {
        verb,
        receiver,
        args,
        tail,
        chain,
        has_closure,
        site_byte: node.start_byte() as u32,
        site_line: node.start_position().row as u32 + 1,
        scope,
        func,
    })
}

/// A closure one level down (C#'s `argument`, Kotlin's `value_argument`
/// wrap the expression).
fn closure_within(node: Node) -> bool {
    node.named_child_count() == 1
        && node.named_child(0).is_some_and(registrar::is_closure)
}

/// The end of the comment starting at byte `i` (`//`, `# `, `/* */`).
fn comment_end(b: &[u8], i: usize) -> Option<usize> {
    let next = b.get(i + 1);
    let line = match b[i] {
        b'/' if next == Some(&b'*') => {
            let end = b[i + 2..].windows(2).position(|w| w == b"*/")?;
            return Some(i + 2 + end + 2);
        }
        b'/' => next == Some(&b'/'),
        b'#' => next == Some(&b' ') && (i == 0 || b[i - 1].is_ascii_whitespace()),
        _ => false,
    };
    line.then(|| {
        b[i..]
            .iter()
            .position(|c| *c == b'\n')
            .map_or(b.len(), |n| i + n)
    })
}

/// Index of the `)` matching the `(` at `open`, quotes skipped.
pub(crate) fn matching_close(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    let mut i = open;
    let mut quote: Option<u8> = None;
    while i < b.len() {
        let ch = b[i];
        if let Some(q) = quote {
            if ch == b'\\' {
                i += 2;
                continue;
            }
            if ch == q {
                quote = None;
            }
        } else {
            // `// the server's`: an apostrophe that opens no string.
            if let Some(end) = comment_end(b, i) {
                i = end;
                continue;
            }
            match ch {
                b'"' | b'\'' | b'`' => quote = Some(ch),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(i);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Split `s` on `sep` at nesting depth 0, quotes skipped.
pub(crate) fn split_top(s: &str, sep: char) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut esc = false;
    let mut start = 0;
    let mut resume = 0;
    for (i, ch) in s.char_indices() {
        if i < resume {
            continue;
        }
        if let Some(q) = quote {
            if esc {
                esc = false;
            } else if ch == '\\' {
                esc = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        if let Some(end) = comment_end(s.as_bytes(), i) {
            resume = end;
            continue;
        }
        match ch {
            '"' | '\'' | '`' => quote = Some(ch),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(&s[start..i]);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

static URL_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[\s{,(])["']?(?:url|uri|URL|Uri|Url|urlString|path)["']?\s*(?:=>|[:=])\s*"#).unwrap()
});

/// The request path of a call's arguments: the first argument that reads
/// as a URL, else a `url:`/`uri:` option, else a variable holding one.
fn url_of_args(site: &Site, whole: &str, constants: &Constants<'_>) -> Option<String> {
    for a in &site.args {
        let v = strip_label(a);
        if v.starts_with('{') || v.starts_with('[') {
            continue;
        }
        match template_of(v, 0).and_then(|t| based(v, t, site, constants)) {
            Some(Based::Path(p)) => return Some(p),
            // Another service's address, whatever the arguments after it.
            Some(Based::Elsewhere) => return None,
            None => {}
        }
    }
    for a in &site.args {
        if let Some(m) = URL_KEY.find(a) {
            let rest = &a[m.end()..];
            let value = split_top(rest, ',')[0];
            let value = value.trim().trim_end_matches(['}', ')']).trim();
            let found = match template_of(value, 0) {
                Some(t) => based(value, t, site, constants),
                None => var_template(value, site, whole)
                    .and_then(|(v, t)| based(&v, t, site, constants)),
            };
            match found {
                Some(Based::Path(p)) => return Some(p),
                Some(Based::Elsewhere) => return None,
                None => {}
            }
        }
    }
    for a in &site.args {
        let v = strip_label(a);
        let found = match var_template(v, site, whole) {
            Some((v, t)) => based(&v, t, site, constants),
            // A constant holding the whole URL (`this.usersUrl`).
            None => constants
                .base(v, site.site_byte as usize)
                .and_then(|t| client_path(&t, true))
                .map(Based::Path),
        };
        match found {
            Some(Based::Path(p)) => return Some(p),
            Some(Based::Elsewhere) => return None,
            None => {}
        }
    }
    None
}

/// What a URL behind a named base names.
enum Based {
    Path(String),
    /// The base is a public host: another service's.
    Elsewhere,
}

/// The key path of the template `t` of `expr`, its leading computed part
/// (`${BASE}/users`, `BASE + "/users"`) read from the constant the file
/// gives that name, when it does.
fn based(expr: &str, t: String, site: &Site, constants: &Constants<'_>) -> Option<Based> {
    if let Some(rest) = t.strip_prefix("{}") {
        let mut e = expr.trim();
        // `new URL(BASE + "/x")`, `fmt.Sprintf(…)`: what is wrapped.
        while e.ends_with(')')
            && let Some(open) = matching_open(e)
            && URL_WRAPPERS.contains(&receiver_last(e[..open].trim()))
        {
            e = split_top(&e[open + 1..e.len() - 1], ',')[0].trim();
        }
        if let Some(base) = constants.base(e, site.site_byte as usize) {
            let url = format!("{base}{rest}");
            let host = url
                .split_once("://")
                .map(|(_, r)| r.split('/').next().unwrap_or(r));
            if host.is_some_and(is_public_host) {
                return Some(Based::Elsewhere);
            }
            return client_path(&url, true).map(Based::Path);
        }
    }
    client_path(&t, true).map(Based::Path)
}

/// An argument's value without a label (`string: x`, `url = x`,
/// `urlString = x`).
fn strip_label(a: &str) -> &str {
    let a = a.trim();
    let ident_end = a
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map(|(i, _)| i)
        .unwrap_or(a.len());
    if ident_end > 0 {
        let rest = a[ident_end..].trim_start();
        if let Some(r) = rest.strip_prefix(':')
            && !r.starts_with(':')
        {
            return r.trim();
        }
        if let Some(r) = rest.strip_prefix('=')
            && !r.starts_with(['=', '>'])
        {
            return r.trim();
        }
    }
    a
}

/// A variable's value: the last `name = …` / `name := …` written in the
/// enclosing function before the call, else the first in the file; as
/// written, and as a template.
fn var_template(expr: &str, site: &Site, whole: &str) -> Option<(String, String)> {
    let name = expr.trim();
    let name = name
        .strip_prefix("this.")
        .or_else(|| name.strip_prefix("self."))
        .or_else(|| name.strip_prefix("$this->"))
        .unwrap_or(name);
    let name = name.trim_start_matches('$');
    if name.is_empty()
        || !name.chars().all(|c| c.is_alphanumeric() || c == '_')
        || name.starts_with(|c: char| c.is_ascii_digit())
    {
        return None;
    }
    let scope = whole.get(site.scope.0..site.scope.1.min(whole.len()))?;
    // Outside the function only a constant counts: a `url` written
    // elsewhere in the file is likely another function's (or this
    // one's parameter shadows it).
    let constant = name
        .chars()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
    assigned_value(scope, name, true)
        .or_else(|| {
            constant
                .then(|| assigned_value(whole, name, false))
                .flatten()
        })
        .and_then(|v| {
            let t = template_of(&v, 1)?;
            Some((v, t))
        })
}

/// The value assigned to `name` in `text` (last assignment when `last`).
fn assigned_value(text: &str, name: &str, last: bool) -> Option<String> {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut found = None;
    let mut from = 0;
    while let Some(i) = text[from..].find(name).map(|i| i + from) {
        from = i + name.len();
        if text[..i].chars().next_back().is_some_and(word)
            || text[from..].chars().next().is_some_and(word)
        {
            continue;
        }
        let line_end = text[from..].find('\n').map_or(text.len(), |j| from + j);
        let rest = &text[from..line_end];
        let mut r = rest.trim_start();
        if let Some(t) = r.strip_prefix(':')
            && !t.starts_with('=')
        {
            // A type annotation, up to the `=`.
            let Some(eq) = t.find('=') else { continue };
            r = &t[eq..];
        }
        let r = if let Some(t) = r.strip_prefix(":=") {
            t
        } else if let Some(t) = r.strip_prefix('=') {
            if t.starts_with(['=', '>']) {
                continue;
            }
            t
        } else {
            continue;
        };
        let v = r.trim().trim_end_matches([';', ',']).trim().to_string();
        if v.is_empty() {
            continue;
        }
        found = Some(v);
        if !last {
            break;
        }
    }
    found
}

/// Wrapper calls whose (first) argument is the URL.
const URL_WRAPPERS: &[&str] = &[
    "parse",
    "create",
    "URI",
    "URL",
    "Uri",
    "Url",
    "url",
    "uri",
    "Sprintf",
    "sprintf",
    "format",
    "Format",
    "String",
    "toString",
    "toUri",
    "to_uri",
    "toHttpUrl",
    "encodeURI",
    "fromUriString",
    "fromHttpUrl",
    "join",
];

/// The text of a URL expression with every computed part `{}`: string
/// literals (template, f-, interpolated and sigil strings), their
/// concatenation, and the wrappers above. `None` when no literal text is
/// in it.
pub fn template_of(expr: &str, depth: u8) -> Option<String> {
    let e = expr.trim();
    if e.is_empty() || depth > 3 {
        return None;
    }
    let e = e
        .strip_prefix("await ")
        .unwrap_or(e)
        .trim_end_matches(['!', ';'])
        .trim();
    if e.ends_with(')')
        && let Some(open) = matching_open(e)
    {
        let callee = e[..open].trim();
        let inner = &e[open + 1..e.len() - 1];
        let callee_plain = callee.trim_start_matches("new ").trim();
        let is_path = !callee_plain.is_empty()
            && callee_plain.chars().all(|c| {
                c.is_alphanumeric()
                    || matches!(c, '_' | '.' | ':' | '$' | '>' | '-' | '!')
            });
        if is_path {
            let last = receiver_last(callee_plain);
            let args = split_top(inner, ',');
            if (last == "http" || last == "https") && callee_plain.contains("Uri") {
                return args.get(1).and_then(|a| template_of(a, depth + 1));
            }
            if last == "join" {
                // `path.join(a, "x")` / `urljoin(base, "x")`: the parts in order.
                let parts: Vec<String> = args
                    .iter()
                    .map(|a| template_of(a, depth + 1).unwrap_or_else(|| "{}".into()))
                    .collect();
                return Some(parts.join("/"));
            }
            if URL_WRAPPERS.contains(&last) {
                return args
                    .first()
                    .and_then(|a| template_of(strip_label(a), depth + 1));
            }
            return None;
        }
        // `"/x/{}".format(id)` / `"/x/%s" % id`: the literal before.
        if let Some(fmt) = callee.strip_suffix(".format") {
            return template_of(fmt, depth + 1);
        }
    }
    scan_literals(e)
}

/// Literal prefixes that are not identifiers: `f"…"`, `$"…"`, `@"…"`,
/// `r"…"`, `s"…"`, `uri"…"`, `~p"…"`.
fn is_literal_prefix(run: &str) -> bool {
    !run.is_empty()
        && run.len() <= 3
        && run
            .chars()
            .all(|c| c.is_ascii_alphabetic() || matches!(c, '$' | '@' | '~'))
}

fn scan_literals(e: &str) -> Option<String> {
    scan_literals_with(e, false)
}

/// [`scan_literals`], keeping a bare `{name}` in a literal as written when
/// `keep_braces` (a JVM path template, where braces interpolate nothing).
fn scan_literals_with(e: &str, keep_braces: bool) -> Option<String> {
    let chars: Vec<char> = e.chars().collect();
    let mut out = String::new();
    let mut any_literal = false;
    let mut run = String::new();
    let mut i = 0;
    let flush = |run: &mut String, out: &mut String| {
        if run
            .chars()
            .any(|c| c.is_alphanumeric() || c == '_' || c == '$')
            && !out.ends_with("{}")
        {
            out.push_str("{}");
        }
        run.clear();
    };
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '"' | '\'' | '`' => {
                if is_literal_prefix(&run) && !run.contains(' ') {
                    run.clear();
                } else {
                    flush(&mut run, &mut out);
                }
                let (content, next) = read_literal(&chars, i, keep_braces);
                out.push_str(&content);
                any_literal = true;
                i = next;
                continue;
            }
            '(' | '[' => {
                // A call or index in a computed part: skip it whole.
                let close = if ch == '(' { ')' } else { ']' };
                let mut depth = 0;
                let mut j = i;
                let mut q: Option<char> = None;
                while j < chars.len() {
                    let c = chars[j];
                    if let Some(qc) = q {
                        if c == '\\' {
                            j += 1;
                        } else if c == qc {
                            q = None;
                        }
                    } else if matches!(c, '"' | '\'' | '`') {
                        q = Some(c);
                    } else if c == ch {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                run.push('x');
                i = j + 1;
                continue;
            }
            '+' | '<' | '>' | '%' | ',' | '|' | '&' | '?' | ':' => {
                flush(&mut run, &mut out);
            }
            c if c.is_whitespace() => {
                if !run.is_empty() && !is_literal_prefix(&run) {
                    flush(&mut run, &mut out);
                } else {
                    run.push(' ');
                }
            }
            c => run.push(c),
        }
        i += 1;
    }
    flush(&mut run, &mut out);
    any_literal.then_some(out)
}

/// A literal starting at `chars[start]` (its quote): its text with every
/// interpolation `{}`, and the index after it.
fn read_literal(chars: &[char], start: usize, keep_braces: bool) -> (String, usize) {
    let q = chars[start];
    let mut out = String::new();
    let mut i = start + 1;
    while i < chars.len() {
        let ch = chars[i];
        if ch == q {
            return (out, i + 1);
        }
        match ch {
            '\\' if chars.get(i + 1) == Some(&'(') => {
                // Swift `\(x)`.
                i = skip_balanced(chars, i + 1, '(', ')');
                out.push_str("{}");
                continue;
            }
            '\\' => {
                if let Some(n) = chars.get(i + 1) {
                    out.push(*n);
                }
                i += 2;
                continue;
            }
            '$' | '#' if chars.get(i + 1) == Some(&'{') => {
                i = skip_balanced(chars, i + 1, '{', '}');
                out.push_str("{}");
                continue;
            }
            '{' if !keep_braces => {
                i = skip_balanced(chars, i, '{', '}');
                out.push_str("{}");
                continue;
            }
            '$' if chars
                .get(i + 1)
                .is_some_and(|c| c.is_alphabetic() || *c == '_') =>
            {
                i += 1;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                out.push_str("{}");
                continue;
            }
            c => out.push(c),
        }
        i += 1;
    }
    (out, i)
}

/// The index after the `close` matching the `open` at `chars[at]`.
fn skip_balanced(chars: &[char], at: usize, open: char, close: char) -> usize {
    let mut depth = 0;
    let mut i = at;
    while i < chars.len() {
        if chars[i] == open {
            depth += 1;
        } else if chars[i] == close {
            depth -= 1;
            if depth == 0 {
                return i + 1;
            }
        }
        i += 1;
    }
    chars.len()
}

fn is_param_segment(seg: &str) -> bool {
    seg.contains("{}")
        || seg.contains('{')
        || seg.starts_with(':')
        || seg.starts_with('*')
        || seg.contains('<')
        || seg.contains('%')
        || seg.starts_with('$')
        || seg.starts_with('[')
        || seg.contains('(')
        || seg.ends_with('?')
}

fn segments_of(path: &str) -> Option<Vec<String>> {
    let mut segs = Vec::new();
    for seg in path.split('/').filter(|s| !s.is_empty()) {
        if seg == "." || seg == ".." {
            return None;
        }
        if seg.chars().any(|c| {
            c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '\\' | '^' | '|')
        }) {
            return None;
        }
        segs.push(if is_param_segment(seg) {
            "{}".to_string()
        } else {
            seg.to_lowercase()
        });
    }
    (segs.iter().any(|s| s != "{}")).then_some(segs)
}

/// A client URL template as a key path: `/a/{}` (absolute) or `a/{}`
/// (behind an unknown base). `need_slash`: a string with no `/` and no
/// scheme is not taken for a URL.
pub fn client_path(raw: &str, need_slash: bool) -> Option<String> {
    let mut s = raw.trim();
    if s.len() > 512 {
        return None;
    }
    if let Some(i) = s.find(['?', '#']) {
        s = &s[..i];
    }
    let mut absolute = false;
    if let Some(i) = s.find("://") {
        let scheme = &s[..i];
        if !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '{' || c == '}')
        {
            return None;
        }
        let rest = &s[i + 3..];
        let slash = rest.find('/')?;
        if is_public_host(&rest[..slash]) {
            return None;
        }
        s = &rest[slash..];
        absolute = true;
    } else if let Some(rest) = s.strip_prefix("//") {
        let slash = rest.find('/')?;
        if is_public_host(&rest[..slash]) {
            return None;
        }
        s = &rest[slash..];
        absolute = true;
    } else if s.starts_with('/') {
        absolute = true;
    } else if need_slash && !s.contains('/') {
        return None;
    }
    if !absolute {
        // A leading base (`${API}/users`, `%s/users`) is not a segment.
        let first = s.split('/').next().unwrap_or("");
        if !first.is_empty() && is_param_segment(first) {
            s = &s[first.len()..];
        }
        if s.starts_with('/') {
            s = &s[1..];
        }
    }
    let segs = segments_of(s)?;
    Some(format!(
        "{}{}",
        if absolute { "/" } else { "" },
        segs.join("/")
    ))
}

/// A host written out that names a public domain (`api.github.com`): a
/// third-party service, never this tree's server. A computed host, a
/// bare name (`localhost`, a container's `svc`), an IP address and the
/// private suffixes (`.local`, `.internal`, `.svc`, …) are not.
fn is_public_host(host: &str) -> bool {
    let h = host.rsplit('@').next().unwrap_or(host);
    let h = h.split(':').next().unwrap_or(h).to_ascii_lowercase();
    if h.contains('{') || !h.contains('.') {
        return false;
    }
    if h.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    ![
        ".local",
        ".localhost",
        ".internal",
        ".svc",
        ".test",
        ".lan",
        ".home",
        ".cluster.local",
    ]
    .iter()
    .any(|s| h.ends_with(s))
}

/// A server route path as key segments: `:id`, `{id}`, `{id:int}`,
/// `<int:id>`, `*`, `{*rest}`, `[id]` and regex groups read as `{}`, a
/// Django `^`/`$` and an ASP.NET `~/` dropped.
pub fn server_segments(path: &str) -> Option<Vec<String>> {
    let mut s = path.trim();
    if let Some(i) = s.find('?') {
        s = &s[..i];
    }
    let s = s
        .trim_start_matches('^')
        .trim_end_matches('$')
        .trim_start_matches('~');
    // A computed path (`${base}/x`) is a client or a mock, not a route.
    if s.contains("://") || s.contains("${") || s.contains("#{") {
        return None;
    }
    segments_of(s)
}

/// A key path's segments and whether it is absolute.
pub fn key_segments(path: &str) -> (bool, Vec<&str>) {
    (
        path.starts_with('/'),
        path.split('/').filter(|s| !s.is_empty()).collect(),
    )
}

static ROUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^([\w.$-]+)\(\s*["'`]?(.*?)["'`]?\s*\)$"#).unwrap());
static EVIDENCE_METHODS: LazyLock<Regex> = LazyLock::new(|| {
    // A list or tuple (`["POST"]`, `("GET",)`); group 2 is a second
    // method, a trailing comma (a one-element tuple) is not.
    Regex::new(
        r#"(?i)\bmethods?\s*[:=]\s*[\[(]?\s*(?:\w+\.)*["']?(\w+)["']?\s*(,\s*(?:\w+\.)*["']?\w)?"#,
    )
        .unwrap()
});

/// A server entry's route `verb("path")` as `(verb, path)`.
pub fn route_parts(route: &str) -> Option<(&str, &str)> {
    let c = ROUTE.captures(route.trim())?;
    Some((c.get(1)?.as_str(), c.get(2)?.as_str()))
}

/// The one method a route marker's `methods=["POST"]` / `method =
/// RequestMethod.POST` names; `None` for several or none.
pub fn evidence_method(evidence: &str) -> Option<&'static str> {
    let c = EVIDENCE_METHODS.captures(evidence)?;
    if c.get(2).is_some() {
        return None;
    }
    method_word(&c[1])
}

static EVIDENCE_METHOD_LIST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\bmethods\s*=\s*(?:\[([^\]()]*)\]|\(([^()\[\]]*)\)|\{([^{}()]*)\})"#)
        .unwrap()
});

/// The methods a Python route marker lists (`methods=["GET", "POST"]`),
/// when it names more than one and every one of them is written out.
pub fn evidence_methods(evidence: &str) -> Vec<&'static str> {
    let Some(c) = EVIDENCE_METHOD_LIST.captures(evidence) else {
        return Vec::new();
    };
    let list = c
        .get(1)
        .or(c.get(2))
        .or(c.get(3))
        .map_or("", |m| m.as_str());
    let mut out = Vec::new();
    for item in list.split(',').map(str::trim).filter(|i| !i.is_empty()) {
        match method_word(item) {
            Some(m) if !out.contains(&m) => out.push(m),
            Some(_) => {}
            None => return Vec::new(),
        }
    }
    if out.len() < 2 { Vec::new() } else { out }
}

/// An HTTP method named by `w` (`post`, `.Post`, `MethodPost`,
/// `HttpMethod.POST`), uppercase.
pub fn method_word(w: &str) -> Option<&'static str> {
    let w = w.trim().trim_matches(['"', '\'', '.', ':', '`']);
    let w = w.rsplit(['.', ':']).next().unwrap_or(w);
    let w = w.strip_prefix("Method").unwrap_or(w);
    METHODS.iter().copied().find(|m| m.eq_ignore_ascii_case(w))
}

static METHOD_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)\b(?:method|httpMethod)["']?\s*(?:=>|[:=])\s*["'.]?\s*(?:[\w]+(?:\.|::))*(\w+)"#)
        .unwrap()
});
static JQUERY_TYPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\btype["']?\s*:\s*["'](\w+)["']"#).unwrap());
static METHOD_CONST: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:HttpMethod|RequestMethod|Method|http)(?:\.|::)(?:Method)?(\w+)")
        .unwrap()
});
static CHAIN_METHOD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\.\s*(get|post|put|patch|delete|head|options)\s*\(").unwrap()
});
static CHAIN_METHOD_ARG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\.\s*method\s*\(\s*(?:\w+\.)*["']?(\w+)|method\s*=\s*(?:\w+\.)*(\w+)"#)
        .unwrap()
});
static SWIFT_HTTP_METHOD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"httpMethod\s*=\s*"(\w+)""#).unwrap());

/// The method a call's arguments state: a `method` option or keyword, a
/// positional method string, or a method constant.
fn method_in(site: &Site) -> Option<&'static str> {
    for a in &site.args {
        if let Some(m) = method_word(a.trim()) {
            return Some(m);
        }
    }
    if let Some(c) = METHOD_KEY.captures(&site.tail)
        && let Some(m) = method_word(&c[1])
    {
        return Some(m);
    }
    if let Some(c) = JQUERY_TYPE.captures(&site.tail)
        && let Some(m) = method_word(&c[1])
    {
        return Some(m);
    }
    METHOD_CONST
        .captures_iter(&site.tail)
        .find_map(|c| method_word(&c[1]))
}

fn method_in_chain(chain: &str) -> Option<&'static str> {
    if let Some(c) = CHAIN_METHOD_ARG.captures(chain) {
        let w = c
            .get(1)
            .or_else(|| c.get(2))
            .map(|m| m.as_str())
            .unwrap_or("");
        if let Some(m) = method_word(w) {
            return Some(m);
        }
    }
    CHAIN_METHOD
        .captures(chain)
        .and_then(|c| method_word(&c[1]))
}

static ANNOTATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[@\[]\s*(?:[\w]+\.)*(\w+)\s*(\()?").unwrap());

/// The annotations written in `header` (`@X(…)`, `[X(…)]`): name and
/// argument text.
fn annotations(header: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for c in ANNOTATION.captures_iter(header) {
        let name = c[1].to_string();
        let args = match c.get(2) {
            Some(open) => matching_close(header, open.start())
                .map(|close| header[open.start() + 1..close].to_string())
                .unwrap_or_default(),
            None => String::new(),
        };
        out.push((name, args));
    }
    out
}

static PATH_KEY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\b(?:path|value|url|Path|Template)\s*[:=]\s*\{?\s*"#).unwrap()
});

/// The path an annotation's arguments carry: a `path`/`value`/`url`
/// argument, else the first string.
fn annotation_path(args: &str) -> Option<String> {
    annotation_path_with(args, false)
}

/// [`annotation_path`], keeping `{name}` template segments as written when
/// `keep_braces`.
pub(crate) fn annotation_path_with(args: &str, keep_braces: bool) -> Option<String> {
    if let Some(m) = PATH_KEY.find(args) {
        let v = split_top(&args[m.end()..], ',')[0];
        if let Some(t) = scan_literals_with(v.trim(), keep_braces) {
            return Some(t);
        }
    }
    for a in split_top(args, ',') {
        let a = a.trim();
        if a.starts_with(['"', '\'', '`', '@', '$']) || a.starts_with("{\"") {
            if let Some(t) = scan_literals_with(a.trim_start_matches('{'), keep_braces) {
                return Some(t);
            }
        }
    }
    None
}

pub(crate) fn join_paths(prefix: &str, path: &str) -> String {
    let p = prefix.trim_end_matches('/');
    let s = path.trim_start_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, _) => path.to_string(),
        (_, true) => p.to_string(),
        _ => format!("{p}/{s}"),
    }
}

/// The prefix an annotation's first argument (or its `path`/`value`) names
/// through constants of the file (`@RequestMapping(BASE + "/users")`).
fn constant_prefix(args: &str, at: usize, constants: &Constants<'_>) -> Option<String> {
    let value = match PATH_KEY.find(args) {
        Some(m) => &args[m.end()..],
        None => args,
    };
    let value = split_top(value, ',')[0].trim().trim_end_matches('}').trim();
    if !value.contains(['+', '$']) && value.contains(['"', '\'', '`']) {
        // One literal: `annotation_path` reads it.
        return None;
    }
    let p = MountPath::read_relative(value, at, constants)?;
    (!p.open && !p.text.is_empty()).then_some(p.text)
}

static BASE_ARGUMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r":\s*base\s*\(").unwrap());

/// The prefix a C# route attribute of the project's own hands its base
/// (`class ApiV1Attribute : RouteAttribute`, `: base(ApiBase)`), when
/// every constructor hands the same.
fn attribute_prefix(
    language: &str,
    class: Node,
    src: &[u8],
    name: &str,
    header: &str,
    constants: &Constants<'_>,
) -> Option<String> {
    if language != "csharp" || !name.ends_with("Attribute") {
        return None;
    }
    let bases = header.rsplit_once(':')?.1;
    bases
        .split(',')
        .any(|b| receiver_last(b.trim()) == "RouteAttribute")
        .then_some(())?;
    let body = text(class, src);
    let mut found = None;
    for m in BASE_ARGUMENT.find_iter(body) {
        let close = matching_close(body, m.end() - 1)?;
        let arg = split_top(&body[m.end()..close], ',')[0];
        let p = MountPath::read_relative(arg, class.start_byte(), constants)?;
        if p.open || found.as_ref().is_some_and(|f| *f != p.text) {
            return None;
        }
        found = Some(p.text);
    }
    found
}

/// Whether the argument `value` of the class annotation `ann` is no path:
/// Spring's `@Controller("name")` names a bean, Micronaut's
/// `@Client("svc")` a service id.
pub fn names_a_bean(ann: &str, jvm: bool, value: &str) -> bool {
    (ann == "Controller" && jvm || ann == "Client" || ann == "FeignClient")
        && !value.starts_with('/')
        && !value.contains("://")
}

/// A class's route prefix (recorded for the linker) and, for a
/// declarative client interface, each mapped method as a request.
fn class_prefix_and_clients(
    language: &str,
    class: Node,
    src: &[u8],
    declarative_import: bool,
    constants: &Constants<'_>,
    out: &mut Vec<ViewRef>,
) {
    let Some(name) = class.child_by_field_name("name").or_else(|| {
        let mut c = class.walk();
        class
            .named_children(&mut c)
            .find(|n| n.kind().contains("identifier"))
    }) else {
        return;
    };
    let class_name = text(name, src).trim().to_string();
    let body = class.child_by_field_name("body").or_else(|| {
        let mut c = class.walk();
        class
            .named_children(&mut c)
            .find(|n| n.kind().contains("body"))
    });
    // Decorators written before `export class` belong to the class.
    let start = match class.parent() {
        Some(p) if p.kind() == "export_statement" => p.start_byte(),
        _ => class.start_byte(),
    };
    let head_end = body.map_or(name.end_byte(), |b| b.start_byte());
    let header = std::str::from_utf8(&src[start..head_end]).unwrap_or("");
    let anns = annotations(header);
    let jvm = matches!(language, "java" | "kotlin" | "scala");
    let mut prefix = String::new();
    let mut chosen: Option<&str> = None;
    for (ann, args) in &anns {
        if !HTTP_PREFIX_ANNOTATIONS.contains(&ann.as_str()) {
            continue;
        }
        let own = constant_prefix(args, start, constants);
        if own.is_none()
            && matches!(language, "java" | "kotlin")
            && crate::jvm_constants::path_parts(args).is_some()
        {
            out.push(ViewRef {
                kind: crate::jvm_constants::PREFIX_CONSTANT_KIND.into(),
                name: args.clone(),
                site_line: name.start_position().row as u32 + 1,
                site_byte: name.start_byte() as u32,
                detail: format!("class={class_name}\nannotation={ann}"),
            });
            break;
        }
        let Some(p) = own.or_else(|| annotation_path(args)) else {
            continue;
        };
        if names_a_bean(ann, jvm, &p) {
            continue;
        }
        prefix = p;
        chosen = Some(args.as_str());
        break;
    }
    if !prefix.is_empty() {
        // The route's name keeps a JVM template's `{id}` as written, like
        // the method's own path; a client path compares `{}`.
        let named = chosen
            .filter(|_| jvm)
            .filter(|args| constant_prefix(args, start, constants).is_none())
            .and_then(|args| annotation_path_with(args, true))
            .unwrap_or_else(|| prefix.clone());
        out.push(ViewRef {
            kind: PREFIX_KIND.into(),
            name: named,
            site_line: name.start_position().row as u32 + 1,
            site_byte: name.start_byte() as u32,
            detail: format!("class={class_name}"),
        });
    } else if anns
        .iter()
        .any(|(a, _)| a == "ApiController" || a == "RestController")
        || class_name.ends_with("Controller")
    {
        let own: Vec<&str> = anns
            .iter()
            .map(|(a, _)| a.as_str())
            .filter(|a| !HTTP_PREFIX_ANNOTATIONS.contains(a))
            .collect();
        if !own.is_empty() && matches!(language, "csharp" | "java" | "kotlin") {
            out.push(ViewRef {
                kind: PREFIX_USE_KIND.into(),
                name: own.join(","),
                site_line: name.start_position().row as u32 + 1,
                site_byte: name.start_byte() as u32,
                detail: format!("class={class_name}"),
            });
        }
    }
    if let Some(p) =
        attribute_prefix(language, class, src, &class_name, header, constants).or_else(
            || {
                // `@RequestMapping("/api") public @interface ApiV1 {}`.
                (class.kind() == "annotation_type_declaration" && !prefix.is_empty())
                    .then(|| prefix.clone())
            },
        )
    {
        out.push(ViewRef {
            kind: PREFIX_ATTRIBUTE_KIND.into(),
            name: p,
            site_line: name.start_position().row as u32 + 1,
            site_byte: name.start_byte() as u32,
            detail: format!(
                "class={}",
                class_name.strip_suffix("Attribute").unwrap_or(&class_name)
            ),
        });
    }
    if jvm && let Some(body) = body {
        jaxrs_methods(body, src, out);
    }
    let is_interface = class.kind().contains("interface")
        || header.contains("interface ")
        || header.contains("abstract ");
    let marked = anns
        .iter()
        .any(|(a, _)| HTTP_DECLARATIVE_CLASS_MARKERS.contains(&a.as_str()));
    let client_interface = is_interface
        && (declarative_import
            || anns
                .iter()
                .any(|(a, _)| HTTP_CLIENT_INTERFACE_MARKERS.contains(&a.as_str())));
    if !client_interface {
        return;
    }
    let Some(body) = body else { return };
    let mut c = body.walk();
    for m in body.named_children(&mut c) {
        let k = m.kind();
        if !(k.contains("method") || k.contains("function")) {
            continue;
        }
        let mname = m.child_by_field_name("name").or_else(|| {
            let mut c = m.walk();
            m.named_children(&mut c)
                .find(|n| matches!(n.kind(), "simple_identifier" | "identifier"))
        });
        let Some(mname) = mname else { continue };
        out.push(ViewRef {
            kind: DECL_CLIENT_KIND.into(),
            name: text(mname, src).trim().to_string(),
            site_line: m.start_position().row as u32 + 1,
            site_byte: m.start_byte() as u32,
            detail: String::new(),
        });
        // Requests only where the method's own annotation carries the
        // path (`@GetMapping("/x")`, `@GET("x")`); a MicroProfile client's
        // JAX-RS `@GET` beside a `@Path` is not read as one.
        if !(marked || declarative_import) {
            continue;
        }
        let mheader =
            std::str::from_utf8(&src[m.start_byte()..mname.start_byte()]).unwrap_or("");
        for (ann, args) in annotations(mheader) {
            let Some((_, fixed)) =
                HTTP_DECLARATIVE_ANNOTATIONS.iter().find(|(a, _)| *a == ann)
            else {
                continue;
            };
            let method = if fixed.is_empty() {
                METHOD_KEY
                    .captures(&args)
                    .and_then(|c| method_word(&c[1]))
                    .or_else(|| {
                        METHOD_CONST
                            .captures(&args)
                            .and_then(|c| method_word(&c[1]))
                    })
                    .unwrap_or("*")
            } else {
                fixed
            };
            let path = annotation_path(&args).unwrap_or_default();
            let full = join_paths(&prefix, &path);
            if let Some(p) = client_path(&full, false) {
                out.push(ViewRef {
                    kind: CALL_KIND.into(),
                    name: format!("{method} {p}"),
                    site_line: m.start_position().row as u32 + 1,
                    site_byte: m.start_byte() as u32,
                    detail: format!(
                        "protocol={PROTOCOL}\nspace={SPACE}\ncall={ann}\nshape=decl"
                    ),
                });
            }
            break;
        }
    }
}

/// `ViewRef::kind` of a method's JAX-RS HTTP method annotation (`@GET`
/// beside its `@Path`): `name` the method, at the method's first byte.
pub const METHOD_KIND: &str = "http-method";

/// JAX-RS puts the method in an annotation of its own (`@GET @Path("/x")`),
/// which the route's marker does not carry: record it at the method.
fn jaxrs_methods(body: Node, src: &[u8], out: &mut Vec<ViewRef>) {
    let mut c = body.walk();
    for m in body.named_children(&mut c) {
        if !(m.kind().contains("method") || m.kind().contains("function")) {
            continue;
        }
        let mname = m.child_by_field_name("name").or_else(|| {
            let mut c = m.walk();
            m.named_children(&mut c)
                .find(|n| matches!(n.kind(), "simple_identifier" | "identifier"))
        });
        let Some(mname) = mname else { continue };
        let header =
            std::str::from_utf8(&src[m.start_byte()..mname.start_byte()]).unwrap_or("");
        for (ann, args) in annotations(header) {
            if args.is_empty() && METHODS.contains(&ann.as_str()) {
                out.push(ViewRef {
                    kind: METHOD_KIND.into(),
                    name: ann,
                    site_line: m.start_position().row as u32 + 1,
                    site_byte: m.start_byte() as u32,
                    detail: String::new(),
                });
                break;
            }
        }
    }
}

/// `ViewRef::kind` of a route mount or group the source writes with a
/// literal path (`name` the full prefix, enclosing groups held in
/// variables joined). `detail`: `closure_end=<line>` for a group whose
/// routes are registered in a closure handed to it (`m.Group("/x",
/// func() { … })`, chi `r.Route`), the routes being those registered on
/// lines up to that one; `lines=<a,b,…>` for the lines registering
/// through the group's variable (`v1 := r.Group("/v1")`, then
/// `v1.GET(…)`) or through the router a mount names
/// (`app.use('/api', router)`, `router.get(…)`); `arg=<name>` for the
/// router value a mount takes, which may be another file's;
/// `file=<path>` for a group loading a routes file (Laravel
/// `->group(base_path('routes/api.php'))`); `global=1` for a prefix the
/// application puts before every route of its language (NestJS
/// `app.setGlobalPrefix('api')`, with `/v<N>` after it when
/// `enableVersioning` sets a URI `defaultVersion`).
pub const MOUNT_KIND: &str = "http-mount";

/// `ViewRef::kind` of a Python function that mounts a router it is handed
/// (`def mount(app, r): app.include_router(r, prefix="/v1")`), for the files
/// that import it ([`helper_mounts`]).
pub const MOUNT_HELPER_KIND: &str = "http-mount-helper";

static MOUNT_CALL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"([A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*)\s*\.\s*(use|Use|Group|group|MapGroup|Route|route|Mount|mount|PathPrefix|basePath|Party|scope|Scope|namespace|Namespace|Prefix|prefix)\s*\("#,
    )
    .unwrap()
});
/// A mount whose path starts at a name (`app.use(BASE + '/x', r)`).
static COMPUTED_MOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\.\s*(?:use|Use|Group|group|MapGroup|Route|route|Mount|mount|PathPrefix|basePath|Party)\s*\(\s*[A-Za-z_$`]",
    )
    .unwrap()
});
/// Laravel: `Route::prefix('api')->middleware(…)->group(…)`.
static PHP_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bprefix\s*\(").unwrap());
/// Laravel: `Route::group(['middleware' => […], 'prefix' => 'api'], …)`.
static PHP_GROUP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"::group\s*\(").unwrap());
static PHP_PREFIX_KEY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"^\s*['"]prefix['"]\s*=>"#).unwrap());
static PHP_CHAINED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*->\s*(\w+)\s*\(").unwrap());
/// A group handed a routes file (`->group(base_path('routes/api.php'))`).
static PHP_GROUP_FILE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"^\s*(?:base_path\(\s*)?['"]([^'"]+\.php)['"]"#).unwrap()
});
/// A router or blueprint built with its own prefix
/// (`router = APIRouter(prefix="/api/x")`, `bp = Blueprint("x", __name__,
/// url_prefix="/x")`).
static PY_PREFIXED_ROUTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^[ \t]*([A-Za-z_]\w*)\s*(?::\s*[\w.\[\]]+\s*)?=\s*(?:[\w.]*\.)?(?:APIRouter|Blueprint|Router)\s*\(")
        .unwrap()
});
static NEST_GLOBAL_PREFIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.setGlobalPrefix\s*\(").unwrap());
static NEST_URI_VERSION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\.enableVersioning\(\s*\{[^}]*?defaultVersion\s*:\s*['"`](\w+)['"`]"#)
        .unwrap()
});
static PY_DEF: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^([ \t]*)(?:async\s+)?def\s+([A-Za-z_]\w*)\s*\(").unwrap()
});

/// The function around an include whose router is a parameter, for the
/// files that import it: its name, its parameters, and which of them are the
/// router and the application, one per line. None when it is no parameter or
/// the function is no module's own.
fn py_mount_helper(
    whole: &str,
    at: usize,
    receiver: &str,
    router: &str,
) -> Option<String> {
    let line = whole[..at].rfind('\n').map_or(0, |i| i + 1);
    let def = PY_DEF.captures_iter(&whole[..line]).last()?;
    if !def[1].is_empty() || !whole[line..].starts_with([' ', '\t']) {
        return None;
    }
    // Still inside it: nothing at the margin since its signature.
    let open = def.get(0).expect("match").end() - 1;
    let close = matching_close(whole, open)?;
    let body = whole.get(close..line)?;
    if body
        .lines()
        .skip(1)
        .any(|l| l.starts_with(|c: char| !c.is_whitespace() && c != '#'))
    {
        return None;
    }
    let params: Vec<&str> = split_top(&whole[open + 1..close], ',')
        .into_iter()
        .map(|p| p.split([':', '=']).next().unwrap_or(p).trim())
        .filter(|p| !p.is_empty())
        .collect();
    if !params.contains(&router) {
        return None;
    }
    let receiver = if params.contains(&receiver) {
        receiver
    } else {
        ""
    };
    Some(format!(
        "helper={}\nparams={}\nrouter={router}\nreceiver={receiver}",
        &def[2],
        params.join(",")
    ))
}

/// What the calls of the mounting helper `helper` ([`MOUNT_HELPER_KIND`])
/// mount in the Python file `whole`, which calls it `name`.
pub fn helper_mounts(whole: &str, name: &str, helper: &ViewRef) -> Vec<ViewRef> {
    let get = |k: &str| helper.detail.lines().find_map(|l| l.strip_prefix(k));
    let (Some(params), Some(router)) = (get("params="), get("router=")) else {
        return Vec::new();
    };
    let params: Vec<&str> = params.split(',').collect();
    let receiver = get("receiver=").unwrap_or("");
    let Ok(call) =
        Regex::new(&format!(r"(?m)(?:^|[^\w.])({})\s*\(", regex::escape(name)))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in call.captures_iter(whole) {
        let at = c.get(1).expect("name").start();
        let open = c.get(0).expect("match").end() - 1;
        let line = whole[..at].rfind('\n').map_or(0, |i| i + 1);
        if whole[line..at].trim_start().starts_with(['#', '"', '\''])
            || whole[line..at].trim_end().ends_with("def")
        {
            continue;
        }
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let args = split_top(&whole[open + 1..close], ',');
        let Some(passed) = passed_for(&args, &params, router) else {
            continue;
        };
        let head = passed.split('.').next().unwrap_or(passed);
        let lines = uses_of(whole, 0, head);
        let mut r = mount_ref(whole, at, &helper.name, None, &lines, Some(passed));
        if let Some(on) = passed_for(&args, &params, receiver) {
            r.detail.push_str(&format!("\non={on}"));
        }
        for flag in ["bare=1", "replaces=1", "open=1"] {
            if helper.detail.lines().any(|l| l == flag) {
                r.detail.push_str(&format!("\n{flag}"));
            }
        }
        out.push(r);
    }
    out
}

/// The name a call's arguments pass for the parameter `name`.
fn passed_for<'a>(args: &[&'a str], params: &[&str], name: &str) -> Option<&'a str> {
    let at = params.iter().position(|p| *p == name)?;
    args.iter()
        .find_map(|a| {
            let (k, v) = a.split_once('=')?;
            (k.trim() == name).then(|| v.trim())
        })
        .or_else(|| args.get(at).map(|a| a.trim()).filter(|a| !a.contains('=')))
        .filter(|a| IDENT.is_match(a))
}

/// When the router an include at `at` names is a parameter of the function
/// around it, that function's calls in the file: where each is, and what it
/// passes for the receiver and for the router. None when it is no parameter
/// or no call names what it passes.
fn py_helper_calls<'a>(
    whole: &'a str,
    at: usize,
    receiver: &'a str,
    router: &str,
) -> Option<Vec<(usize, &'a str, &'a str)>> {
    let line = whole[..at].rfind('\n').map_or(0, |i| i + 1);
    let indent = whole[line..].len() - whole[line..].trim_start().len();
    let def = PY_DEF
        .captures_iter(&whole[..at])
        .filter(|c| c[1].len() < indent)
        .last()?;
    let open = def.get(0).expect("match").end() - 1;
    let params: Vec<&str> =
        split_top(&whole[open + 1..matching_close(whole, open)?], ',')
            .into_iter()
            .map(|p| p.split([':', '=']).next().unwrap_or(p).trim())
            .collect();
    let position = |name: &str| params.iter().position(|p| *p == name);
    let (of_router, of_receiver) = (position(router)?, position(receiver));
    let call =
        Regex::new(&format!(r"(?:^|[^\w.]){}\s*\(", regex::escape(&def[2]))).ok()?;
    let mut out = Vec::new();
    for c in call.find_iter(whole).filter(|c| c.end() - 1 != open) {
        let Some(close) = matching_close(whole, c.end() - 1) else {
            continue;
        };
        let args = split_top(&whole[c.end()..close], ',');
        let passed = |i: usize| passed_for(&args, &params, params[i]);
        if let Some(r) = passed(of_router) {
            let on = of_receiver.and_then(passed).unwrap_or(receiver);
            let start = c.start() + whole[c.start()..c.end()].find(&def[2]).unwrap_or(0);
            out.push((start, on, r));
        }
    }
    (!out.is_empty()).then_some(out)
}

static PY_PREFIX_KW: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:url_)?prefix\s*=[^=]").unwrap());

/// The `prefix=`/`url_prefix=` an argument list writes at byte `at`.
fn py_prefix(args: &str, at: usize, constants: &Constants<'_>) -> Option<MountPath> {
    let arg = split_top(args, ',')
        .into_iter()
        .find(|a| PY_PREFIX_KW.is_match(a))?;
    let value = arg[arg.find('=')? + 1..].trim();
    if matches!(value, "None" | "\"\"" | "''") {
        return None;
    }
    MountPath::read(value, at, constants)
}

static PY_INCLUDE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.\s*(?:include_router|register_blueprint)\s*\(").unwrap()
});
static ASSIGNED_TO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[\s;{(])(?:(?:const|let|var|val)\s+)?([A-Za-z_$][\w$]*)\s*(?::=|=)\s*$",
    )
    .unwrap()
});
pub(crate) static IDENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_$][\w$]*(?:\.[A-Za-z_$][\w$]*)*$").unwrap());

/// Where `name` stands as a word of its own in `text`, not a member of
/// something: each place with the byte its left boundary starts at.
fn words_named<'t>(
    text: &'t str,
    name: &'t str,
) -> impl Iterator<Item = (usize, usize)> + 't {
    text.match_indices(name)
        .filter_map(|(at, _)| match text[..at].chars().next_back() {
            None => Some((0, at)),
            Some(c) if word_char(c) || c == '.' => None,
            Some(c) => Some((at - c.len_utf8(), at)),
        })
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

/// The end of `.member(` when `rest` opens with one, spaces allowed.
fn member_call(rest: &str) -> Option<usize> {
    let member = rest.trim_start().strip_prefix('.')?.trim_start();
    let after = member.trim_start_matches(word_char);
    let tail = after.trim_start().strip_prefix('(')?;
    (after.len() < member.len()).then(|| rest.len() - tail.len())
}

/// Whether `rest` opens with `=` or `:=`, and not with `==`.
fn assigns(rest: &str) -> bool {
    let rest = rest.trim_start();
    rest.strip_prefix(':')
        .unwrap_or(rest)
        .strip_prefix('=')
        .is_some_and(|r| r.chars().next().is_some_and(|c| c != '='))
}

/// Lines (1-based) of `src[from..]` where `name.<member>(` is written,
/// stopping at the next reassignment of `name` when `from` follows its
/// binding. Scanned by hand: it runs for every router and mount of a file,
/// and compiling a pattern per name cost more than reading all of flask.
pub(crate) fn uses_of(whole: &str, from: usize, name: &str) -> Vec<u32> {
    let rest = &whole[from.min(whole.len())..];
    let stop = if from == 0 {
        rest.len()
    } else {
        words_named(rest, name)
            .find(|(_, at)| assigns(&rest[at + name.len()..]))
            .map_or(rest.len(), |(before, _)| before)
    };
    let rest = &rest[..stop];
    let mut lines = Vec::new();
    // The line of the last place counted from, and the end of the last call.
    let (mut line, mut counted, mut end) = (None, 0, 0);
    for (before, at) in words_named(rest, name) {
        if before < end {
            continue;
        }
        let after = at + name.len();
        let Some(n) = member_call(&rest[after..]) else {
            continue;
        };
        end = after + n;
        let l = line.unwrap_or_else(|| line_at(whole, from))
            + rest[counted..at].matches('\n').count() as u32;
        (line, counted) = (Some(l), at);
        lines.push(l);
    }
    if lines.is_empty() {
        return lines;
    }
    decorated_lines(whole, lines)
}

/// `lines`, plus for each that is a decorator (`@router.get("/x")`) the
/// line of the definition it decorates, where the route is registered.
fn decorated_lines(whole: &str, lines: Vec<u32>) -> Vec<u32> {
    let text: Vec<&str> = whole.lines().collect();
    let mut out = Vec::new();
    for l in lines {
        out.push(l);
        let Some(t) = text.get(l as usize - 1) else {
            continue;
        };
        if !t.trim_start().starts_with('@') {
            continue;
        }
        let mut depth: i32 = 0;
        for (i, t) in text.iter().enumerate().skip(l as usize - 1) {
            let line_no = i as u32 + 1;
            if line_no > l + 50 {
                break;
            }
            let trimmed = t.trim_start();
            if depth == 0
                && line_no != l
                && !trimmed.is_empty()
                && !trimmed.starts_with('@')
                && !trimmed.starts_with('#')
            {
                out.push(line_no);
                break;
            }
            for c in t.chars() {
                match c {
                    '(' | '[' | '{' => depth += 1,
                    ')' | ']' | '}' => depth -= 1,
                    _ => {}
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}
pub(crate) fn line_at(whole: &str, byte: usize) -> u32 {
    whole[..byte.min(whole.len())].matches('\n').count() as u32 + 1
}

pub(crate) fn is_closure_text(args: &str) -> bool {
    ["func(", "func (", "function", "=>", "lambda", "->", " do"]
        .iter()
        .any(|t| args.contains(t))
}

/// Record every route mount and group with a literal path
/// ([`MOUNT_KIND`]), for the linker to join to the routes under it.
pub fn collect_mounts(language: &str, src: &[u8], facts: &mut FileFacts) {
    let Ok(whole) = std::str::from_utf8(src) else {
        return;
    };
    let mut out = Vec::new();
    let constants = Constants::new(language, whole, &facts.locals);
    // Block scopes and includes, whose paths need not start with `/`.
    match language {
        // The Ruby plugin reads a Grape file's blocks itself.
        "ruby"
            if crate::plugins::ruby_blocks::names_grape(src)
                && !crate::plugins::rails_routes::is_routes_file(&facts.path) => {}
        "ruby" | "elixir" if whole.contains("scope") || whole.contains("namespace") => {
            block_scopes(language, whole, &constants, &mut out);
            // A Rails routes file's scopes are recorded where it is read,
            // but for the ones whose path is computed.
            let read: std::collections::HashSet<u32> = facts
                .view_refs
                .iter()
                .filter(|v| v.kind == MOUNT_KIND)
                .map(|v| v.site_line)
                .collect();
            out.retain(|v| !read.contains(&v.site_line));
        }
        "python" if whole.contains("include") => {
            django_includes(whole, &constants, &mut out);
        }
        "rust" => http_mounts::rust(whole, &constants, &mut out),
        "kotlin" => http_mounts::kotlin(whole, &constants, &mut out),
        _ => {}
    }
    if matches!(language, "javascript" | "typescript") {
        if whole.contains("prefix") {
            http_mounts::registered(whole, &constants, &mut out);
        }
        if facts.imports.iter().any(|i| i.path.contains("koa-mount")) {
            http_mounts::koa_mount(whole, &constants, &mut out);
        }
        http_mounts::own_prefixes(whole, &constants, &mut out);
    }
    if !whole.contains("(\"/")
        && !whole.contains("('/")
        && !whole.contains("(`/")
        && !whole.contains("prefix")
        && !whole.contains("GlobalPrefix")
        && !COMPUTED_MOUNT.is_match(whole)
        && !(language == "python" && PY_INCLUDE.is_match(whole))
    {
        facts.view_refs.extend(out);
        return;
    }
    // (start, receiver, path, `(` offset)
    let mut calls: Vec<(usize, String, String, usize)> = Vec::new();
    for c in MOUNT_CALL.captures_iter(whole) {
        let all = c.get(0).expect("match");
        let recv = c.get(1).expect("receiver");
        calls.push((
            recv.start(),
            recv.as_str().to_string(),
            c[2].to_string(),
            all.end() - 1,
        ));
    }
    if language == "php" {
        php_groups(whole, &constants, &mut out);
    }
    let mut py_routers: std::collections::BTreeSet<String> = Default::default();
    for m in PY_PREFIXED_ROUTER.captures_iter(whole) {
        let all = m.get(0).expect("match");
        let open = all.end() - 1;
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let var = m[1].to_string();
        py_routers.insert(var.clone());
        let lines = uses_of(whole, close, &var);
        let start = m.get(1).expect("name").start();
        let mut r = mount_ref(whole, start, "", None, &lines, None);
        // With no prefix it is recorded for its lines: a mount in another
        // file that names one router leaves its neighbours alone.
        let Some(prefix) = py_prefix(&whole[open + 1..close], open, &constants) else {
            r.detail.push_str(&format!("\nvar={var}\nrouter=1"));
            out.push(r);
            continue;
        };
        r.detail.push_str(&format!("\nvar={var}\nown=1"));
        out.push(prefix.mark(r));
    }
    // `app.include_router(r, prefix="/x")`; `outer.include_router(r)` where
    // `outer` is a router of this file, itself mounted somewhere or built
    // with its own prefix; and `app.include_router(r)`, a mount at no prefix.
    for m in PY_INCLUDE.find_iter(whole) {
        let open = m.end() - 1;
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let args = &whole[open + 1..close];
        let receiver = whole[..m.start()]
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .next()
            .unwrap_or("");
        let own = py_prefix(args, open, &constants).unwrap_or_default();
        let first = split_top(args, ',').first().map(|s| s.trim()).unwrap_or("");
        if !IDENT.is_match(first) {
            continue;
        }
        if let Some(helper) = py_mount_helper(whole, m.start(), receiver, first) {
            let mut r = mount_ref(whole, m.start(), "", None, &[], None);
            r.kind = MOUNT_HELPER_KIND.into();
            r.detail = helper;
            if own == MountPath::default() {
                r.detail.push_str("\nbare=1");
            } else if m.as_str().contains("register_blueprint") {
                r.detail.push_str("\nreplaces=1");
            }
            // A prefix the helper is handed is the caller's to say.
            let prefix = MountPath {
                name: None,
                ..own.clone()
            };
            out.push(prefix.mark(r));
        }
        // A helper that mounts its parameter mounts what each call hands it.
        let sites = py_helper_calls(whole, m.start(), receiver, first)
            .unwrap_or_else(|| vec![(m.start(), receiver, first)]);
        for (at, receiver, router) in sites {
            let head = router.split('.').next().unwrap_or(router);
            let lines = uses_of(whole, 0, head);
            let mut r = mount_ref(whole, at, "", None, &lines, Some(router));
            r.detail.push_str(&format!("\non={receiver}"));
            if own == MountPath::default() && !py_routers.contains(receiver) {
                r.detail.push_str("\nbare=1");
            }
            // Flask: the prefix a blueprint is registered with stands in for
            // its own (`BlueprintSetupState`), where FastAPI joins the two.
            if own != MountPath::default() && m.as_str().contains("register_blueprint") {
                r.detail.push_str("\nreplaces=1");
            }
            out.push(own.clone().mark(r));
        }
    }
    if let Some(all) = NEST_GLOBAL_PREFIX.find(whole)
        && let Some(close) = matching_close(whole, all.end() - 1)
        && let p =
            constants.path(split_top(&whole[all.end()..close], ',')[0], all.start())
        && !p.open
        && !p.text.trim_matches('/').is_empty()
        && !p.text.contains(char::is_whitespace)
    {
        let mut prefix = format!("/{}", p.text.trim_matches('/'));
        if let Some(v) = NEST_URI_VERSION.captures(whole)
            && whole[v.get(0).expect("match").start()..].contains("VersioningType.URI")
        {
            prefix = format!("{prefix}/v{}", &v[1]);
        }
        let mut r = mount_ref(whole, all.start(), &prefix, None, &[], None);
        r.detail = "global=1".into();
        out.push(r);
    }
    calls.sort_by_key(|c| c.0);
    for (start, recv, verb, open) in calls {
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let args = &whole[open + 1..close];
        let parts = split_top(args, ',');
        let rest = parts.get(1..).map(|r| r.join(",")).unwrap_or_default();
        let closure = is_closure_text(&rest);
        let line_start = whole[..start].rfind('\n').map_or(0, |i| i + 1);
        let var = ASSIGNED_TO
            .captures(&whole[line_start..start])
            .map(|c| c[1].to_string());
        // The first argument a path the file writes, or (for a group verb)
        // one computed whole, whose routes have no path the linker knows.
        let first = parts.first().map_or("", |a| a.trim());
        let group = GROUP_VERBS.contains(&verb.as_str());
        let Some(path) = MountPath::read(first, start, &constants) else {
            continue;
        };
        let unknown = path.open && path.text.is_empty();
        // A mount names its path with a constant, never a call.
        if unknown && !group && path.name.is_none() {
            continue;
        }
        let mark = |r: ViewRef| {
            let mut r = path.mark(r);
            r.detail.push_str(&format!("\non={recv}"));
            if unknown {
                r.detail.push_str("\ncomputed=1");
            }
            r
        };
        if closure {
            if unknown && !group {
                continue;
            }
            let end = line_at(whole, close);
            out.push(mark(mount_ref(whole, start, "", Some(end), &[], None)));
            continue;
        }
        if let Some(var) = var {
            if unknown && !group {
                continue;
            }
            // A Go variable is its block's: the same name in the next
            // function is another.
            let end = (language == "go")
                .then(|| {
                    let of = facts.locals.iter().filter(|b| {
                        b.name == var
                            && b.decl_byte as usize <= start
                            && b.end_byte as usize > close
                    });
                    of.max_by_key(|b| b.decl_byte).map(|b| b.end_byte as usize)
                })
                .flatten()
                .and_then(|end| whole.get(..end));
            let mut lines = uses_of(end.unwrap_or(whole), close, &var);
            if unknown {
                // Only the lines registering a route through it.
                lines.retain(|l| registers_route(whole, *l, &var));
                if lines.is_empty() {
                    continue;
                }
            }
            let mut r = mark(mount_ref(whole, start, "", None, &lines, None));
            r.detail.push_str(&format!("\nvar={var}"));
            out.push(r);
            continue;
        }
        // The router is the last argument: middleware sits before it, and
        // Koa's `r.allowedMethods()` after.
        let Some(arg) = parts
            .iter()
            .skip(1)
            .map(|a| a.trim())
            .rfind(|a| !a.is_empty() && !a.ends_with(".allowedMethods()"))
        else {
            continue;
        };
        if let Some(r) = http_mounts::mounted(whole, start, arg) {
            out.push(mark(r));
        }
    }
    facts.view_refs.extend(out);
}

/// The relative module an argument loads in place: `require('./x')`,
/// `import('./x')`, nothing else.
pub(crate) fn required_module(arg: &str) -> Option<String> {
    let a = arg.trim();
    // `require('./x').default`, `require('./x').router`.
    let a = match a.rsplit_once(").") {
        Some((head, member)) if IDENT.is_match(member) => &a[..head.len() + 1],
        _ => a,
    };
    let rest = a
        .strip_prefix("require")
        .or_else(|| a.strip_prefix("import"))?
        .trim_start()
        .strip_prefix('(')?
        .strip_suffix(')')?;
    let m = literal_text(rest)?;
    m.starts_with('.').then_some(m)
}

/// The text of one quoted literal, nothing interpolated.
fn literal_text(arg: &str) -> Option<String> {
    let a = arg.trim();
    let q = a.chars().next()?;
    if !matches!(q, '"' | '\'' | '`') || a.len() < 2 || !a.ends_with(q) {
        return None;
    }
    let inner = &a[1..a.len() - 1];
    (!inner.contains(q) && !inner.contains("${") && !inner.contains("#{"))
        .then(|| inner.to_string())
}

/// A block scope's opening line: Rails/Grape/Sinatra `namespace :api do`,
/// `scope "/x" do`, `scope path: "x", module: :y do`; Phoenix `scope
/// "/api", AppWeb do`. Group 1 the indentation, 2 the verb, 3 the
/// arguments.
static BLOCK_SCOPE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^([ \t]*)(namespace|scope)\b[ \t]*\(?([^\n#]*?)\)?[ \t]+do(?:[ \t]*\|[^|\n]*\|)?[ \t]*(?:#[^\n]*)?$",
    )
    .unwrap()
});
static PATH_OPTION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?:^|[\s,(])(?:path:|:path\s*=>)\s*(?:"([^"]*)"|'([^']*)'|:(\w+))"#)
        .unwrap()
});

/// The path a scope written out adds, Rails' optional segment (`scope
/// "(:locale)"`) included: its routes are served with and without it.
/// `None` where only a part of it is optional.
pub(crate) fn scope_path(path: &str) -> Option<MountPath> {
    let optional = path
        .trim_matches('/')
        .strip_prefix('(')
        .and_then(|p| p.strip_suffix(')'))
        .map(|p| p.trim_matches('/').to_string())
        .filter(|p| !p.is_empty());
    let text = optional.as_deref().unwrap_or(path);
    if text.contains(['(', ')', ' ']) {
        return None;
    }
    Some(MountPath {
        text: format!("/{}", text.trim_matches('/')),
        optional: optional.is_some(),
        ..MountPath::default()
    })
}

/// Ruby and Elixir route scopes written as `do … end` blocks
/// ([`BLOCK_SCOPE`]): a mount over the block's lines, whose end is the
/// first `end` at the opening line's indentation. The path is the
/// `path:` option, else the first argument (a string, or a symbol read as
/// its name); a scope naming only a module or a name prefix (`scope
/// module: :v1`) adds no path. A Rails namespace's symbol is its path.
fn block_scopes(
    language: &str,
    whole: &str,
    constants: &Constants<'_>,
    out: &mut Vec<ViewRef>,
) {
    let lines: Vec<&str> = whole.lines().collect();
    for c in BLOCK_SCOPE.captures_iter(whole) {
        let verb = &c[2];
        if language == "elixir" && verb != "scope" {
            continue;
        }
        let args = c[3].trim();
        let first = split_top(args, ',').first().map_or("", |s| s.trim());
        let path = if let Some(p) = PATH_OPTION.captures(args) {
            p.get(1)
                .or(p.get(2))
                .or(p.get(3))
                .map(|m| m.as_str().to_string())
        } else if let Some(sym) = first.strip_prefix(':')
            && language == "ruby"
            && sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            && !sym.is_empty()
        {
            Some(sym.to_string())
        } else {
            literal_text(first)
        };
        // A computed path (`scope "/#{x}/y"`, `scope @prefix`): what is
        // under it has only its end known.
        let computed = (path.is_none()
            && first.starts_with(['"', '@'])
            && !PATH_OPTION.is_match(args))
        .then(|| MountPath::read_relative(first, 0, constants))
        .flatten();
        let path = match computed {
            Some(p) if p.open => p,
            Some(p) => MountPath {
                text: format!("/{}", p.text.trim_matches('/')),
                ..p
            },
            None => {
                let Some(path) = path.as_deref().and_then(scope_path) else {
                    continue;
                };
                path
            }
        };
        if path.text == "/" {
            continue;
        }
        let indent = c.get(1).expect("indent").as_str();
        let start = c.get(0).expect("match").start();
        let open_line = line_at(whole, start) as usize;
        let end = lines.iter().enumerate().skip(open_line).find(|(_, l)| {
            l.strip_prefix(indent).is_some_and(|rest| {
                rest.strip_prefix("end").is_some_and(|after| {
                    !after.starts_with(|ch: char| ch.is_alphanumeric() || ch == '_')
                })
            })
        });
        let Some((end_idx, _)) = end else { continue };
        let end = Some(end_idx as u32 + 1);
        out.push(path.mark(mount_ref(whole, start + indent.len(), "", end, &[], None)));
    }
}

/// Django `path("api/", include(…))` (and `re_path`/`url` with a literal
/// pattern): the included urlconf's routes are served under the prefix.
/// A dotted module string names the urlconf's file (`file=`), a list
/// written in place covers its lines, and a name is the router whose
/// registrations it holds (`include(router.urls)`) or an imported urlconf
/// module (`arg=`).
static DJANGO_ROUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:path|re_path|url)\s*\(").unwrap());

fn django_includes(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    for m in DJANGO_ROUTE.find_iter(whole) {
        let Some(end) = matching_close(whole, m.end() - 1) else {
            continue;
        };
        let args = split_top(&whole[m.end()..end], ',');
        let Some(included) = args
            .get(1)
            .filter(|a| a.trim_start().starts_with("include"))
        else {
            continue;
        };
        let start = m.start();
        let raw = args[0].trim();
        let prefix = match raw
            .trim_start_matches(['r', 'R', 'u', 'U'])
            .trim_matches(|c| c == '"' || c == '\'')
        {
            pat if literal_text(raw.trim_start_matches(['r', 'R', 'u', 'U']))
                .is_some() =>
            {
                let pat = pat.trim_start_matches('^').trim_end_matches('$');
                if pat.contains([
                    '(', ')', '[', ']', '?', '*', '+', '\\', '|', '{', '}', ' ',
                ]) {
                    continue;
                }
                MountPath {
                    text: format!("/{}", pat.trim_matches('/')),
                    ..MountPath::default()
                }
            }
            _ => {
                let Some(mut p) = MountPath::read_relative(raw, start, constants) else {
                    continue;
                };
                if !p.open {
                    p.text = format!("/{}", p.text.trim_matches('/'));
                }
                p
            }
        };
        if prefix.text == "/" && !prefix.open {
            continue;
        }
        let open = m.end() + args[0].len() + 1 + included.find('(').unwrap_or(0);
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let inner = whole[open + 1..close].trim();
        let mut first = split_top(inner, ',').first().map_or("", |s| s.trim());
        // `include(("app.urls", "ns"))`, `include((patterns, "ns"))`.
        if let Some(t) = first.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
            first = split_top(t, ',').first().map_or("", |s| s.trim());
        }
        if first.starts_with('[') {
            let list_open = open + 1 + whole[open + 1..].find('[').unwrap_or(0);
            let Some(list_close) = matching_close(whole, list_open) else {
                continue;
            };
            let end = Some(line_at(whole, list_close));
            out.push(prefix.mark(mount_ref(whole, start, "", end, &[], None)));
        } else if let Some(module) = literal_text(first) {
            if module.is_empty()
                || !module
                    .chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
            {
                continue;
            }
            let mut r = mount_ref(whole, start, "", None, &[], None);
            r.detail = format!("file={}.py", module.replace('.', "/"));
            out.push(prefix.mark(r));
        } else if IDENT.is_match(first) {
            let head = first.split('.').next().unwrap_or(first);
            let lines = uses_of(whole, 0, head);
            out.push(prefix.mark(mount_ref(whole, start, "", None, &lines, Some(first))));
        }
    }
}

/// Verbs that open a route group, whose path, when computed, leaves the
/// routes under it with none the linker knows.
const GROUP_VERBS: &[&str] = &[
    "Group",
    "group",
    "MapGroup",
    "PathPrefix",
    "basePath",
    "Party",
    "Route",
    "Prefix",
    "prefix",
];

/// Whether line `line` (1-based) calls an HTTP route verb through `var`
/// (`api.GET(`, `v1.post(`).
fn registers_route(whole: &str, line: u32, var: &str) -> bool {
    let Some(text) = whole.lines().nth(line as usize - 1) else {
        return false;
    };
    let pat = format!("{var}.");
    text.match_indices(&pat).any(|(i, _)| {
        let before_ok = text[..i]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let rest = &text[i + pat.len()..];
        let verb: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        before_ok
            && rest[verb.len()..].trim_start().starts_with('(')
            && cgg_core::frameworks::rules::HTTP_ROUTE_VERBS
                .contains(&verb.to_ascii_lowercase().as_str())
    })
}

/// Laravel prefix groups: a prefix handed down a call chain
/// ([`PHP_PREFIX`]) or in a group's options ([`PHP_GROUP`]), around a
/// closure or a routes file.
fn php_groups(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    // A prefix is written with or without its leading `/`.
    let read = |expr: &str, at: usize| {
        let mut p = MountPath::read_relative(expr, at, constants)?;
        if !p.open {
            p.text = format!("/{}", p.text.trim_matches('/'));
        }
        (p.open || p.text != "/").then_some(p)
    };
    for m in PHP_PREFIX.find_iter(whole) {
        let Some(mut close) = matching_close(whole, m.end() - 1) else {
            continue;
        };
        let Some(prefix) = read(&whole[m.end()..close], m.start()) else {
            continue;
        };
        while let Some(c) = PHP_CHAINED.captures(&whole[close + 1..]) {
            let open = close + c.get(0).expect("match").end();
            if &c[1] == "group" {
                php_group(whole, m.start(), &prefix, open, out);
                break;
            }
            match matching_close(whole, open) {
                Some(end) => close = end,
                None => break,
            }
        }
    }
    for m in PHP_GROUP.find_iter(whole) {
        let open = m.end() - 1;
        let Some(close) = matching_close(whole, open) else {
            continue;
        };
        let options = split_top(&whole[open + 1..close], ',')[0].trim();
        let Some(options) = options
            .strip_prefix('[')
            .or_else(|| options.strip_prefix("array("))
        else {
            continue;
        };
        if let Some(entry) = split_top(&options[..options.len().saturating_sub(1)], ',')
            .into_iter()
            .find(|e| PHP_PREFIX_KEY.is_match(e))
            && let Some((_, value)) = entry.split_once("=>")
            && let Some(prefix) = read(value, m.start())
        {
            php_group(whole, m.start(), &prefix, open, out);
        }
    }
}

/// A Laravel prefix group: its closure, or the routes file it loads.
fn php_group(
    whole: &str,
    start: usize,
    prefix: &MountPath,
    open: usize,
    out: &mut Vec<ViewRef>,
) {
    let Some(close) = matching_close(whole, open) else {
        return;
    };
    let args = &whole[open + 1..close];
    let last = split_top(args, ',')
        .into_iter()
        .rfind(|a| !a.trim().is_empty())
        .unwrap_or("");
    if is_closure_text(last) {
        let end = Some(line_at(whole, close));
        out.push(prefix.mark(mount_ref(whole, start, "", end, &[], None)));
    } else if let Some(f) = PHP_GROUP_FILE.captures(last) {
        let mut r = mount_ref(whole, start, "", None, &[], None);
        r.detail = format!("file={}", &f[1]);
        out.push(prefix.mark(r));
    }
}

pub(crate) fn mount_ref(
    whole: &str,
    start: usize,
    prefix: &str,
    closure_end: Option<u32>,
    lines: &[u32],
    arg: Option<&str>,
) -> ViewRef {
    let mut detail = Vec::new();
    if let Some(e) = closure_end {
        detail.push(format!("closure_end={e}"));
    }
    if !lines.is_empty() {
        let l: Vec<String> = lines.iter().map(u32::to_string).collect();
        detail.push(format!("lines={}", l.join(",")));
    }
    if let Some(a) = arg {
        detail.push(format!("arg={a}"));
    }
    ViewRef {
        kind: MOUNT_KIND.into(),
        name: prefix.to_string(),
        site_line: line_at(whole, start),
        site_byte: start as u32,
        detail: detail.join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::applies;

    #[test]
    fn annotated_files_apply_only_when_an_annotation_name_is_written() {
        // No client table, no declarative import: only a class annotation
        // can record anything, so a file naming none is not read.
        assert!(!applies("java", &[], b"class A { int m() { return 1; } }"));
        assert!(!applies("kotlin", &[], b"class A { fun m() = 1 }"));
        assert!(applies(
            "typescript",
            &[],
            b"@Controller('/cats')\nexport class CatsController {}"
        ));
        assert!(applies("csharp", &[], b"[Route(\"api/x\")] class X {}"));
        // JAX-RS methods: `@GET` in a JVM file.
        assert!(applies(
            "java",
            &[],
            b"class R { @GET String f() { return \"\"; } }"
        ));
        // `fetch` and `HttpClient` need no import, but a file must write a
        // table's verb (and a receiver it names) for the table to apply.
        assert!(!applies("typescript", &[], b"export class A {}"));
        assert!(applies(
            "typescript",
            &[],
            b"export const f = () => fetch('/x');"
        ));
        assert!(applies(
            "typescript",
            &[],
            b"export const f = () => api.get('/x');"
        ));
        // `get` with no receiver the wrapper table names: not a request.
        assert!(!applies(
            "typescript",
            &[],
            b"export const f = (m) => m.get('k');"
        ));
        assert!(!applies("csharp", &[], b"class A {}"));
        assert!(applies(
            "csharp",
            &[],
            b"class A { void M() { c.GetAsync(u); } }"
        ));
        assert!(!applies(
            "python",
            &[],
            b"def f(d):\n    return d.get('k')\n"
        ));
        assert!(applies(
            "python",
            &[],
            b"def f(client):\n    return client.get('/x')\n"
        ));
    }

    #[test]
    fn several_methods_are_read_only_when_all_are_written() {
        let of = super::evidence_methods;
        assert_eq!(
            of(r#"expose("/x", methods=["GET", "post"])"#),
            ["GET", "POST"]
        );
        assert_eq!(
            of(r#"route("/x", methods=("PUT", "DELETE",))"#),
            ["PUT", "DELETE"]
        );
        assert_eq!(of(r#"route("/x", methods={"GET", "PUT"})"#), ["GET", "PUT"]);
        for one in [
            r#"route("/x", methods=["GET"])"#,
            r#"route("/x", methods=["GET", EXTRA])"#,
            r#"route("/x", methods=METHODS)"#,
            r#"route("/x")"#,
        ] {
            assert!(of(one).is_empty(), "{one}");
        }
    }

    #[test]
    fn evidence_method_reads_lists_and_one_element_tuples() {
        assert_eq!(
            evidence_method(r#"expose("/x", methods=("GET",))"#),
            Some("GET")
        );
        assert_eq!(
            evidence_method(r#"route("/x", methods=["POST"])"#),
            Some("POST")
        );
        assert_eq!(
            evidence_method(r#"route("/x", methods=("GET", "POST"))"#),
            None
        );
        assert_eq!(
            evidence_method(r#"route("/x", methods=['GET','PUT'])"#),
            None
        );
        assert_eq!(
            evidence_method("RequestMapping(method = RequestMethod.POST)"),
            Some("POST")
        );
    }

    use super::*;

    fn t(e: &str) -> Option<String> {
        template_of(e, 0)
    }

    /// The HTTP keys `collect` records for `src` in `lang` with `imports`.
    fn keys(lang: &'static str, src: &str, imports: &[&str]) -> Vec<String> {
        let reg = crate::PluginRegistry::with_v1_plugins();
        let pool = crate::parser::ParserPool::new(&reg);
        let out = pool.parse(lang, src.as_bytes()).expect("parse");
        let mut facts = FileFacts {
            imports: imports
                .iter()
                .map(|p| ImportRecord {
                    scope: None,
                    kind: "import".into(),
                    path: p.to_string(),
                    alias: String::new(),
                    site_line: 1,
                    site_byte: 0,
                })
                .collect(),
            ..FileFacts::default()
        };
        collect(lang, &out.tree, src.as_bytes(), &mut facts);
        facts
            .view_refs
            .iter()
            .filter(|v| v.kind != DECL_CLIENT_KIND)
            .map(|v| {
                if v.kind == PREFIX_KIND {
                    format!("prefix {} {}", v.detail, v.name)
                } else {
                    v.name.clone()
                }
            })
            .collect()
    }

    #[test]
    fn declarative_client_methods_are_recorded() {
        let decl = |lang: &'static str, src: &str| -> Vec<String> {
            let reg = crate::PluginRegistry::with_v1_plugins();
            let pool = crate::parser::ParserPool::new(&reg);
            let out = pool.parse(lang, src.as_bytes()).expect("parse");
            let mut facts = FileFacts::default();
            collect(lang, &out.tree, src.as_bytes(), &mut facts);
            facts
                .view_refs
                .iter()
                .filter(|v| v.kind == DECL_CLIENT_KIND)
                .map(|v| v.name.clone())
                .collect()
        };
        assert_eq!(
            decl(
                "java",
                "@FeignClient(name = \"x\")\ninterface C {\n  @GetMapping(\"/a\") String a();\n}\n"
            ),
            vec!["a"]
        );
        assert_eq!(
            decl(
                "java",
                "@RegisterRestClient\n@Path(\"/m\")\ninterface M {\n  @GET String b();\n}\n"
            ),
            vec!["b"]
        );
        assert_eq!(
            decl(
                "kotlin",
                "@HttpExchange(\"/k\")\ninterface K {\n  @GetExchange(\"/c\") fun c(): String\n}\n"
            ),
            vec!["c"]
        );
        // A server interface is not a client.
        assert!(
            decl(
                "java",
                "interface Api {\n  @GetMapping(\"/p\") String p();\n}\n"
            )
            .is_empty()
        );
    }

    #[test]
    fn python_dbg() {
        assert_eq!(
            keys(
                "python",
                "import requests\ndef f(i):\n    return requests.get(f\"/items/{i}\")\n",
                &["requests"]
            ),
            vec!["GET /items/{}"]
        );
        assert_eq!(
            keys(
                "python",
                "import requests\ndef f(i):\n    return requests.get(\"/items/x\").json()\n",
                &["requests"]
            ),
            vec!["GET /items/x"]
        );
        assert_eq!(
            keys(
                "python",
                "import requests\ndef f(i):\n    return requests.get(f\"{B}/items/{i}\")\n",
                &["requests"]
            ),
            vec!["GET items/{}"]
        );
    }

    #[test]
    fn languages() {
        let k = keys(
            "kotlin",
            "import io.ktor.client.*\nsuspend fun f(c: HttpClient, id: Int) {\n    c.get(\"https://h/api/users/$id\") { header(\"a\", \"b\") }\n    c.post(\"/api/users\")\n}\n",
            &["io.ktor.client"],
        );
        assert_eq!(k, vec!["GET /api/users/{}", "POST /api/users"]);
        let k = keys(
            "kotlin",
            "import retrofit2.http.*\ninterface Api {\n    @GET(\"users/{id}\")\n    suspend fun user(@Path(\"id\") id: Int): User\n}\n",
            &["retrofit2.http"],
        );
        assert_eq!(k, vec!["GET users/{}"]);
        let k = keys(
            "java",
            "import retrofit2.http.*;\ninterface Api {\n    @POST(\"users\")\n    Call<User> make(@Body User u);\n}\n",
            &["retrofit2.http"],
        );
        assert_eq!(k, vec!["POST users"]);
        let k = keys(
            "php",
            "<?php\nuse GuzzleHttp\\Client;\nfunction f($c, $id) {\n    $c->get('/api/posts/' . $id);\n    $c->request('DELETE', \"/api/posts/{$id}\");\n    Route::get('/x/y', [A::class, 'b']);\n}\n",
            &["GuzzleHttp\\Client"],
        );
        assert_eq!(k, vec!["GET /api/posts/{}", "DELETE /api/posts/{}"]);
        let k = keys(
            "ruby",
            "require 'faraday'\ndef f(conn, id)\n  conn.get(\"/api/v1/items/#{id}\")\n  conn.post '/api/v1/items', body\nend\n",
            &["faraday"],
        );
        assert_eq!(k, vec!["GET /api/v1/items/{}", "POST /api/v1/items"]);
        let k = keys(
            "dart",
            "import 'package:http/http.dart' as http;\nFuture<void> f(int id) async {\n  await http.get(Uri.parse('$base/api/todos/$id'));\n  await http.post(Uri.parse('$base/api/todos'), body: x);\n}\n",
            &["package:http/http.dart"],
        );
        assert_eq!(k, vec!["GET api/todos/{}", "POST api/todos"]);
        let k = keys(
            "swift",
            "import Foundation\nfunc f(id: Int) {\n    var req = URLRequest(url: URL(string: \"https://h/api/notes/\\(id)\")!)\n    req.httpMethod = \"DELETE\"\n    URLSession.shared.dataTask(with: req)\n}\n",
            &["Foundation"],
        );
        assert_eq!(k, vec!["DELETE /api/notes/{}"]);
        let k = keys(
            "rust",
            "use reqwest::Client;\nasync fn f(c: &Client, id: u32) {\n    c.get(format!(\"{}/api/jobs/{}\", BASE, id)).send().await;\n    c.post(\"http://h/api/jobs\").send().await;\n}\n",
            &["reqwest::Client"],
        );
        assert_eq!(k, vec!["GET api/jobs/{}", "POST /api/jobs"]);
        let k = keys(
            "elixir",
            "defmodule W.PageControllerTest do\n  use W.ConnCase\n  test \"x\", %{conn: conn} do\n    conn = get(conn, ~p\"/sites/#{site.id}/settings\")\n  end\nend\n",
            &["W.ConnCase"],
        );
        assert_eq!(k, vec!["GET /sites/{}/settings"]);
        let k = keys(
            "go",
            "package main\nimport \"net/http\"\nfunc f(c *http.Client, id string) {\n    u := fmt.Sprintf(\"%s/api/things/%s\", base, id)\n    req, _ := http.NewRequest(\"PUT\", u, nil)\n    c.Do(req)\n    r.Get(\"/x/y\", h)\n}\n",
            &["net/http"],
        );
        assert_eq!(k, vec!["PUT api/things/{}"]);
        let k = keys(
            "typescript",
            "import { HttpClient } from '@angular/common/http';\n@Injectable()\nexport class S {\n  constructor(private http: HttpClient) {}\n  load(id: string) { return this.http.get<User>(`${this.base}/users/${id}`); }\n}\n",
            &["@angular/common/http"],
        );
        assert_eq!(k, vec!["GET users/{}"]);
        let k = keys(
            "typescript",
            "import express from 'express';\nconst app = express();\napp.get('/a/b', (req, res) => {});\nrouter.post('/a/b', auth, h);\n",
            &["express"],
        );
        assert!(k.is_empty(), "{k:?}");
        let k = keys(
            "csharp",
            "[Route(\"api/[controller]\")]\npublic class OrdersController : ControllerBase {\n  [HttpGet(\"{id}\")] public IActionResult Get(int id) => Ok();\n}\n",
            &[],
        );
        assert_eq!(k, vec!["prefix class=OrdersController api/[controller]"]);
        let k = keys(
            "typescript",
            "import { Controller, Get } from '@nestjs/common';\n@Controller('cats')\nexport class CatsController {\n  @Get(':id') findOne() {}\n}\n",
            &["@nestjs/common"],
        );
        assert_eq!(k, vec!["prefix class=CatsController cats"]);
    }

    #[test]
    fn python_requests() {
        let src = "import requests\nBASE = 'http://h'\ndef f(i):\n    return requests.get(f\"{BASE}/items/{i}\").json()\n\ndef g(x):\n    url = BASE + \"/items\"\n    return requests.post(url, json=x)\n";
        assert_eq!(
            keys("python", src, &["requests"]),
            vec!["GET /items/{}", "POST /items"]
        );
    }

    #[test]
    fn templates() {
        assert_eq!(t("'/api/users'").as_deref(), Some("/api/users"));
        assert_eq!(t("`/api/users/${id}`").as_deref(), Some("/api/users/{}"));
        assert_eq!(
            t("`${API}/users/${u.id}/x`").as_deref(),
            Some("{}/users/{}/x")
        );
        assert_eq!(t("f\"/users/{uid}\"").as_deref(), Some("/users/{}"));
        assert_eq!(t("\"/users/\" + id").as_deref(), Some("/users/{}"));
        assert_eq!(
            t("BASE + \"/users/\" + id + \"/x\"").as_deref(),
            Some("{}/users/{}/x")
        );
        assert_eq!(
            t("URI.create(\"http://h/x/y\")").as_deref(),
            Some("http://h/x/y")
        );
        assert_eq!(t("Uri.parse('$base/items')").as_deref(), Some("{}/items"));
        assert_eq!(
            t("fmt.Sprintf(\"%s/users/%d\", b, id)").as_deref(),
            Some("%s/users/%d")
        );
        assert_eq!(t("\"/users/{}\".format(id)").as_deref(), Some("/users/{}"));
        assert_eq!(t("~p\"/users/#{u.id}\"").as_deref(), Some("/users/{}"));
        assert_eq!(t("$\"api/items/{id}\"").as_deref(), Some("api/items/{}"));
        assert_eq!(t("\"/v/\\(id)\"").as_deref(), Some("/v/{}"));
        assert_eq!(t("url"), None);
        assert_eq!(t("getUrl()"), None);
        assert_eq!(t("Uri.https('h.io', '/a/b')").as_deref(), Some("/a/b"));
    }

    #[test]
    fn client_paths() {
        let p = |s: &str| client_path(s, true);
        assert_eq!(p("/api/users/{}").as_deref(), Some("/api/users/{}"));
        assert_eq!(
            p("https://localhost:8080/api/a?q=1").as_deref(),
            Some("/api/a")
        );
        assert_eq!(p("https://x.io:8080/api/a"), None);
        assert_eq!(p("{}/users/{}").as_deref(), Some("users/{}"));
        assert_eq!(p("%s/users/%d").as_deref(), Some("users/{}"));
        assert_eq!(p("/users/").as_deref(), Some("/users"));
        assert_eq!(p("users"), None);
        assert_eq!(client_path("users", false).as_deref(), Some("users"));
        assert_eq!(p("/{}"), None);
        assert_eq!(p("./a/b"), None);
        assert_eq!(p("/Users/Me").as_deref(), Some("/users/me"));
        assert_eq!(p("https://dummyjson.com/products/1"), None);
        assert_eq!(p("http://svc.default.svc/a/b").as_deref(), Some("/a/b"));
        assert_eq!(p("http://127.0.0.1:80/a/b").as_deref(), Some("/a/b"));
    }

    #[test]
    fn server_paths() {
        let s = |p: &str| server_segments(p).map(|v| v.join("/"));
        assert_eq!(s("/users/:id").as_deref(), Some("users/{}"));
        assert_eq!(s("users/{id:int}/x").as_deref(), Some("users/{}/x"));
        assert_eq!(s("/<int:pk>/schemas/").as_deref(), Some("{}/schemas"));
        assert_eq!(s("^users/(?P<pk>\\d+)/$").as_deref(), Some("users/{}"));
        assert_eq!(s("/*"), None);
    }

    #[test]
    fn methods() {
        assert_eq!(method_word("'post'"), Some("POST"));
        assert_eq!(method_word("http.MethodPut"), Some("PUT"));
        assert_eq!(method_word("HttpMethod.Delete"), Some("DELETE"));
        assert_eq!(method_word(".patch"), Some("PATCH"));
        assert_eq!(method_word("url"), None);
        assert_eq!(
            method_in_chain("webClient.post().uri(\"/x\").retrieve()"),
            Some("POST")
        );
        assert_eq!(
            method_in_chain("new Request.Builder().url(u).header(\"a\",\"b\").build()"),
            None
        );
    }

    #[test]
    fn labels_and_vars() {
        assert_eq!(strip_label("string: \"/x\""), "\"/x\"");
        assert_eq!(strip_label("url=f\"/x\""), "f\"/x\"");
        assert_eq!(strip_label("a == b"), "a == b");
        assert_eq!(
            assigned_value("const url = `/a/${b}`;\nfoo(url)", "url", true).as_deref(),
            Some("`/a/${b}`")
        );
        assert_eq!(
            assigned_value("u := fmt.Sprintf(\"/x/%d\", i)", "u", true).as_deref(),
            Some("fmt.Sprintf(\"/x/%d\", i)")
        );
        assert_eq!(assigned_value("if url == x", "url", true), None);
    }

    #[test]
    fn annotation_paths() {
        assert_eq!(annotation_path("\"/users\"").as_deref(), Some("/users"));
        assert_eq!(
            annotation_path("name = \"svc\", path = \"/api\"").as_deref(),
            Some("/api")
        );
        assert_eq!(annotation_path("value = {\"/a\"}").as_deref(), Some("/a"));
        assert_eq!(annotation_path("'users'").as_deref(), Some("users"));
        assert_eq!(annotation_path("").as_deref(), None);
    }

    /// `(prefix, detail)` of every mount `collect_mounts` records.
    fn mounts(lang: &str, src: &str) -> Vec<(String, String)> {
        let mut facts = FileFacts::default();
        collect_mounts(lang, src.as_bytes(), &mut facts);
        facts
            .view_refs
            .iter()
            .filter(|v| v.kind == MOUNT_KIND)
            .map(|v| (v.name.clone(), v.detail.clone()))
            .collect()
    }

    #[test]
    fn block_scopes_cover_their_blocks() {
        let rb = "Rails.application.routes.draw do\n  namespace :api, format: false do\n    scope path: 'v2' do\n      get '/x' => 'a#b'\n    end\n    scope module: :inner do\n    end\n    scope '(:locale)' do\n    end\n  end\nend\n";
        assert_eq!(
            mounts("ruby", rb),
            vec![
                ("/api".to_string(), "closure_end=10".to_string()),
                ("/v2".to_string(), "closure_end=5".to_string()),
                (
                    "/:locale".to_string(),
                    "closure_end=9\noptional=1".to_string()
                ),
            ]
        );
        let ex = "scope \"/api\", AppWeb do\n  get \"/u\", C, :u\nend\nscope \"/\", AppWeb do\nend\n";
        assert_eq!(
            mounts("elixir", ex),
            vec![("/api".to_string(), "closure_end=3".to_string())]
        );
        // A rake namespace is a mount no route falls under; Python never.
        assert!(mounts("python", "namespace :db do\nend\n").is_empty());
    }

    #[test]
    fn django_includes_and_register_prefixes() {
        let py = "urlpatterns = [\n    path('api/', include('shop.urls')),\n    re_path(r'^v1/', include((router.urls, 'v1'))),\n    path('x/', include([\n        path('y/', v),\n    ])),\n    re_path(r'^(?P<v>\\w+)/', include('z.urls')),\n]\nrouter.register('users', V)\n";
        assert_eq!(
            mounts("python", py),
            vec![
                ("/api".to_string(), "file=shop/urls.py".to_string()),
                ("/v1".to_string(), "lines=9\narg=router.urls".to_string()),
                ("/x".to_string(), "closure_end=6".to_string()),
            ]
        );
        let js = "fastify.register(users, { prefix: '/v1' });\nfastify.register(require('./routes/a'), { prefix: '/a' });\nserver.register(plugin, { routes: { prefix: '/h' } });\napp.register(async (f) => {\n  f.get('/x', h);\n}, { prefix: '/c' });\nfastify.register(cors, { origin: true });\n";
        assert_eq!(
            mounts("javascript", js),
            vec![
                ("/v1".to_string(), "arg=users".to_string()),
                ("/a".to_string(), "module=./routes/a".to_string()),
                ("/h".to_string(), "arg=plugin".to_string()),
                ("/c".to_string(), "closure_end=6".to_string()),
            ]
        );
    }

    /// [`super::uses_of`] as the two patterns it stands for.
    fn uses_by_pattern(whole: &str, from: usize, name: &str) -> Vec<u32> {
        let n = regex::escape(name);
        let uses =
            regex::Regex::new(&format!(r"(?:^|[^\w$.]){n}\s*\.\s*[\w$]+\s*\(")).unwrap();
        let set = regex::Regex::new(&format!(r"(?:^|[^\w$.]){n}\s*:?=[^=]")).unwrap();
        let rest = &whole[from..];
        let stop = match from {
            0 => rest.len(),
            _ => set.find(rest).map_or(rest.len(), |m| m.start()),
        };
        let lines = uses
            .find_iter(&rest[..stop])
            .map(|m| {
                super::line_at(whole, from)
                    + rest[..m.start()].matches('\n').count() as u32
                    + u32::from(rest[m.start()..].starts_with('\n'))
            })
            .collect();
        super::decorated_lines(whole, lines)
    }

    #[test]
    fn the_uses_of_a_router_are_those_the_pattern_finds() {
        let src = "bp.get(1)\nbp = Blueprint('x')\n@bp.route('/a')\ndef a(): pass\n\
                   sub_bp.get(2)\nself.bp.get(3)\n$bp.get(4)\nbp .\n  post (5)\n\
                   bp.get(bp.put(6))\nbp.name\nbp.()\nif bp == 1: bp.get(7)\n\
                   ébp.get(8)\n«bp.get(9)\nbp.é(10)\nbp\u{a0}.get(11)\n\
                   bp := New()\nbp.get(12)\nbp=";
        for name in ["bp", "sub_bp", "self", "b", "$bp", "missing", "é"] {
            for (from, _) in src.char_indices() {
                assert_eq!(
                    super::uses_of(src, from, name),
                    uses_by_pattern(src, from, name),
                    "{name} from {from}"
                );
            }
        }
    }
}
