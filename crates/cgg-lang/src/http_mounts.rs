//! Route mounts whose routes are registered somewhere else in the file: a
//! function handed to the mount (Fastify plugins, axum and actix-web
//! router functions), a variable holding a router built in place (axum),
//! a nested builder (actix-web `web::scope`) or a trailing block (Ktor
//! `route("/x") { … }`); and the path any mount is written with.
//!
//! Recorded like every mount ([`crate::http::MOUNT_KIND`]), with `from=`
//! the first line covered where that is not the mount's own.

use std::sync::LazyLock;

use cgg_core::facts::ViewRef;
use regex::Regex;

use crate::http::{
    IDENT, is_closure_text, line_at, mount_ref, required_module, split_top, uses_of,
};
use crate::http_paths::Constants;

/// The path a mount is written with.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct MountPath {
    /// The path, or what follows its last unknown part when `open`.
    pub text: String,
    pub open: bool,
    /// The unknown part when it is one name at the front.
    pub name: Option<String>,
    /// The routes are served without it too (Rails' `scope "(:locale)"`).
    pub optional: bool,
    /// What is written after `name`, whole.
    pub tail: String,
}

impl MountPath {
    /// The path of `expr`, written at byte `at`: one starting with `/`, or
    /// one that starts at a computed part.
    pub(crate) fn read(expr: &str, at: usize, constants: &Constants<'_>) -> Option<Self> {
        Self::read_relative(expr, at, constants)
            .filter(|p| p.open || p.text.starts_with('/'))
    }

    /// [`MountPath::read`], a leading `/` not needed.
    pub(crate) fn read_relative(
        expr: &str,
        at: usize,
        constants: &Constants<'_>,
    ) -> Option<Self> {
        let expr = expr.trim();
        if !expr.starts_with(|c: char| {
            c.is_alphabetic() || matches!(c, '_' | '$' | '@' | '"' | '\'' | '`')
        }) {
            return None;
        }
        let p = constants.path(expr, at);
        let text = p.whole_segments().to_string();
        if text.contains("://")
            || text
                .chars()
                .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '\\'))
        {
            return None;
        }
        Some(Self {
            text,
            open: p.open,
            name: p.name,
            optional: false,
            tail: p.text,
        })
    }

    /// `r` as a mount under this path.
    pub(crate) fn mark(&self, mut r: ViewRef) -> ViewRef {
        r.name.clone_from(&self.text);
        let mut add = |line: String| {
            if !r.detail.is_empty() {
                r.detail.push('\n');
            }
            r.detail.push_str(&line);
        };
        if self.optional {
            add("optional=1".into());
        }
        if self.open {
            add("open=1".into());
            if let Some(name) = &self.name {
                add(format!("constant={name}"));
                add(format!("tail={}", self.tail));
            }
        }
        r
    }
}

/// The bracket closing the one at `open`: quotes, comments and Rust
/// lifetimes are no brackets.
fn close_of(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut resume = open;
    for (i, c) in text[open..].char_indices().map(|(i, c)| (i + open, c)) {
        if i < resume {
            continue;
        }
        if let Some(q) = quote {
            if c == '\\' {
                resume = i + 1 + text[i + 1..].chars().next().map_or(0, char::len_utf8);
            } else if c == q {
                quote = None;
            }
            continue;
        }
        let rest = &text[i..];
        match c {
            '/' if rest.starts_with("//") => {
                resume = i + rest.find('\n').unwrap_or(rest.len());
            }
            '/' if rest.starts_with("/*") => {
                resume = i + rest.find("*/").map_or(rest.len(), |e| e + 2);
            }
            // `'a` is a lifetime, `'a'` a character.
            '\'' if rest[1..].starts_with(|c: char| c.is_alphabetic() || c == '_')
                && lifetime(&rest[1..]) => {}
            '"' | '\'' | '`' => quote = Some(c),
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => {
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

/// Whether what follows a `'` is a lifetime's name: a word, then
/// something no quoted string holds next.
fn lifetime(rest: &str) -> bool {
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(rest.len());
    let after = &rest[end..];
    after.starts_with(['>', ',', '+'])
        || after
            .strip_prefix(' ')
            .is_some_and(|a| a.starts_with(|c: char| c.is_alphabetic() || c == '('))
            && !rest.lines().next().unwrap_or("").contains('\'')
}

/// A mount over the lines from byte `from` to byte `to`.
fn range(whole: &str, at: usize, from: usize, to: usize) -> ViewRef {
    let mut r = mount_ref(whole, at, "", Some(line_at(whole, to)), &[], None);
    r.detail
        .push_str(&format!("\nfrom={}", line_at(whole, from)));
    r
}

/// The body of the one function of the file named `name`, as bytes.
fn function(whole: &str, name: &str) -> Option<(usize, usize)> {
    let n = regex::escape(name);
    let re = Regex::new(&format!(
        r"\b(?:function\s+{n}|fn\s+{n}|(?:const|let|var)\s+{n}\s*(?::[^=\n]+)?=\s*(?:async\b\s*)?(?:function\b[^(]*)?)\s*(?:<[^>(]*>)?\s*(?:\(|(?:\w+\s*=>))"
    ))
    .ok()?;
    let mut found = re.find_iter(whole);
    let m = found.next()?;
    if found.next().is_some() {
        return None;
    }
    let after = if m.as_str().ends_with('(') {
        close_of(whole, m.end() - 1)? + 1
    } else {
        m.end()
    };
    // The body's brace, past a return type or an arrow. A call bound to
    // the name (`const r = (x)`) has none.
    let head = whole[after..].find(['{', ';'])?;
    let open = after + head;
    whole[open..].starts_with('{').then_some(())?;
    let bound =
        m.as_str().starts_with(['c', 'l', 'v']) && !m.as_str().contains("function");
    if bound && !m.as_str().ends_with("=>") && !whole[after..open].contains("=>") {
        return None;
    }
    Some((m.start(), close_of(whole, open)?))
}

/// The mount, at byte `start`, of the router `arg` names: a variable, a
/// function of the file registering its routes, or a module loaded in
/// place.
pub(crate) fn mounted(whole: &str, start: usize, arg: &str) -> Option<ViewRef> {
    if let Some(module) = required_module(arg) {
        let mut r = mount_ref(whole, start, "", None, &[], None);
        r.detail = format!("module={module}");
        return Some(r);
    }
    // `router.routes()` is the router; `users()` what the function builds.
    let (arg, called) = [".routes()", ".middleware()", ".router()"]
        .iter()
        .find_map(|s| arg.strip_suffix(s))
        .map(|a| (a, false))
        .or_else(|| {
            let open = arg.strip_suffix(')')?.find('(')?;
            Some((arg[..open].trim(), true))
        })
        .unwrap_or((arg, false));
    if !IDENT.is_match(arg) {
        return None;
    }
    if !arg.contains('.')
        && let Some((from, to)) = function(whole, arg)
    {
        return Some(range(whole, start, from, to));
    }
    let head = arg.split('.').next().unwrap_or(arg);
    let lines = if called {
        Vec::new()
    } else {
        uses_of(whole, 0, head)
    };
    Some(mount_ref(whole, start, "", None, &lines, Some(arg)))
}

static REGISTER_CALL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*register\s*\(").unwrap());
static PREFIX_OPTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bprefix["']?\s*:\s*"#).unwrap());
static PLUGIN_OPTION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bplugin["']?\s*:\s*"#).unwrap());

/// Fastify `app.register(plugin, { prefix: "/v1" })` and hapi
/// `server.register(plugin, { routes: { prefix: "/v1" } })`, whose plugin
/// may come as `{ plugin, routes }`, one or a list: the plugin's routes
/// are served under the prefix. The plugin is a name, a `require` of a
/// relative module, or a function written in place.
pub(crate) fn registered(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    for m in REGISTER_CALL.find_iter(whole) {
        let open = m.end() - 1;
        let Some(close) = close_of(whole, open) else {
            continue;
        };
        let parts = split_top(&whole[open + 1..close], ',');
        let first = parts[0].trim();
        let options = parts[1..].join(",");
        let start = whole[..m.start()]
            .rfind(|c: char| {
                !(c.is_ascii_alphanumeric() || c == '_' || c == '$' || c == '.')
            })
            .map_or(0, |i| i + 1);
        let list = first.strip_prefix('[').and_then(|l| l.strip_suffix(']'));
        for one in list.map_or(vec![first], |l| split_top(l, ',')) {
            let one = one.trim();
            // `{ plugin: X, routes: { prefix } }`.
            let (plugin, own) = if one.starts_with('{') {
                match PLUGIN_OPTION.find(one) {
                    Some(p) => (crate::http_paths::statement(&one[p.end()..]), one),
                    // `{ plugin, routes: { prefix } }`.
                    None if split_top(one[1..].trim_end_matches('}'), ',')
                        .iter()
                        .any(|k| k.trim() == "plugin") =>
                    {
                        ("plugin", one)
                    }
                    None => continue,
                }
            } else {
                (one, "")
            };
            let Some(prefix) = [own, options.as_str()].iter().find_map(|o| {
                let at = PREFIX_OPTION.find(o)?.end();
                let value = crate::http_paths::statement(&o[at..]);
                MountPath::read(value, start, constants)
            }) else {
                continue;
            };
            if is_closure_text(plugin) {
                let end = Some(line_at(whole, close));
                out.push(prefix.mark(mount_ref(whole, start, "", end, &[], None)));
            } else if let Some(r) = mounted(whole, start, plugin) {
                out.push(prefix.mark(r));
            }
        }
    }
}

static KOA_MOUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\w$.])mount\s*\(").unwrap());

/// Koa's `app.use(mount('/api', router.routes()))` (koa-mount).
pub(crate) fn koa_mount(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    for m in KOA_MOUNT.find_iter(whole) {
        let Some(close) = close_of(whole, m.end() - 1) else {
            continue;
        };
        let args = split_top(&whole[m.end()..close], ',');
        if let [path, app] = args[..]
            && let Some(path) = MountPath::read(path, m.start(), constants)
            && let Some(r) = mounted(whole, m.start() + 1, app.trim())
        {
            out.push(path.mark(r));
        }
    }
}

static ROUTER_OPTIONS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^\s*(?:export\s+)?(?:const|let|var)\s+([\w$]+)\s*(?::[^=\n]+)?=\s*(?:(?:new\s+)?(?:[\w$]+\.)*[\w$]*Router|new\s+(?:Hono|OpenAPIHono|Elysia)|express)\s*(?:<[^(;]*>)?\(",
    )
    .unwrap()
});
static BASE_PATH: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^\s*(?:export\s+)?(?:const|let|var)\s+([\w$]+)\s*(?::[^=\n]+)?=\s*new\s+[\w$.]+\s*(?:<[^(;]*>)?\([^()]*\)\s*\.\s*basePath\s*\(",
    )
    .unwrap()
});
static PREFIX_SET: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*([\w$]+)\.prefix\s*\(").unwrap());
static ROUTES_MOUNT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"([\w$]+)\s*\.\s*use\s*\(\s*([\w$]+)\.routes\(\)").unwrap()
});

/// A router's own prefix: Koa's `new Router({ prefix: '/x' })` and
/// `router.prefix('/x')`, Hono's `new Hono().basePath('/x')`. What mounts
/// the router puts its path in front; `r.use(x.routes())` mounts at none.
pub(crate) fn own_prefixes(
    whole: &str,
    constants: &Constants<'_>,
    out: &mut Vec<ViewRef>,
) {
    let mut own = |at: usize, var: &str, path: MountPath| {
        let lines = uses_of(whole, 0, var);
        let mut r = mount_ref(whole, at, "", None, &lines, None);
        r.detail.push_str(&format!("\nvar={var}\nown=1"));
        out.push(path.mark(r));
    };
    if whole.contains("basePath") {
        for c in BASE_PATH.captures_iter(whole) {
            let all = c.get(0).expect("match");
            if let Some(close) = close_of(whole, all.end() - 1)
                && let Some(p) =
                    MountPath::read(&whole[all.end()..close], all.start(), constants)
            {
                own(c.get(1).expect("name").start(), &c[1], p);
            }
        }
    }
    let prefixed = whole.contains("prefix") || whole.contains(".routes()");
    if !prefixed
        && !["Router", "Hono", "Elysia"]
            .iter()
            .any(|w| whole.contains(w))
    {
        return;
    }
    let mut routers: Vec<&str> = Vec::new();
    // Routers with no prefix of their own, each with where it is built.
    let mut plain: Vec<(usize, &str)> = Vec::new();
    for c in ROUTER_OPTIONS.captures_iter(whole) {
        let all = c.get(0).expect("match");
        let name = c.get(1).expect("name");
        routers.push(name.as_str());
        let Some(close) = close_of(whole, all.end() - 1) else {
            continue;
        };
        let options = &whole[all.end()..close];
        if options.trim_start().starts_with('{')
            && let Some(m) = PREFIX_OPTION.find(options)
            && let Some(p) = MountPath::read(
                crate::http_paths::statement(&options[m.end()..]),
                name.start(),
                constants,
            )
        {
            own(name.start(), name.as_str(), p);
        } else {
            plain.push((name.start(), name.as_str()));
        }
    }
    let set = prefixed.then(|| PREFIX_SET.captures_iter(whole));
    for c in set.into_iter().flatten() {
        let (all, name) = (c.get(0).expect("match"), c.get(1).expect("name"));
        if routers.contains(&name.as_str())
            && let Some(close) = close_of(whole, all.end() - 1)
            && let Some(p) =
                MountPath::read(&whole[all.end()..close], name.start(), constants)
        {
            own(name.start(), name.as_str(), p);
        }
    }
    // Of several, a mount in another file may name one: each is recorded
    // for its lines, so that its neighbours are left alone.
    if routers.len() > 1 {
        for (at, var) in plain {
            let mut r = mount_ref(whole, at, "", None, &uses_of(whole, 0, var), None);
            r.detail.push_str(&format!("\nvar={var}\nrouter=1"));
            out.push(r);
        }
    }
    if !prefixed {
        return;
    }
    for c in ROUTES_MOUNT.captures_iter(whole) {
        let start = c.get(1).expect("receiver").start();
        if let Some(mut r) = mounted(whole, start, &c[2]) {
            r.detail.push_str(&format!("\non={}", &c[1]));
            out.push(r);
        }
    }
}

static KTOR_ROUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|[^\w.])route\s*\(").unwrap());

/// Ktor `route("/x") { … }`: the routes of the block are under the path.
pub(crate) fn kotlin(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    if !whole.contains("io.ktor") {
        return;
    }
    for m in KTOR_ROUTE.find_iter(whole) {
        let Some(close) = close_of(whole, m.end() - 1) else {
            continue;
        };
        let body = whole[close + 1..].trim_start();
        if !body.starts_with('{') {
            continue;
        }
        let open = whole.len() - body.len();
        let path = split_top(&whole[m.end()..close], ',')[0];
        if let Some(mut path) = MountPath::read_relative(path, m.start(), constants)
            && let Some(end) = close_of(whole, open)
        {
            if !path.open {
                path.text = format!("/{}", path.text.trim_matches('/'));
            }
            let at = m.end() - 1;
            let end = Some(line_at(whole, end));
            let mut r = path.mark(mount_ref(whole, at, "", end, &[], None));
            if path.open && path.text.is_empty() {
                r.detail.push_str("\ncomputed=1");
            }
            out.push(r);
        }
    }
}

static RUST_NEST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\.\s*nest\s*\(").unwrap());
static RUST_SCOPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bweb::scope\s*\(").unwrap());
static RUST_CHAINED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:\s|//[^\n]*\n)*\.\s*(\w+)\s*(?:::<[^>]*>)?\(").unwrap()
});
static RUST_PATH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:self::)?(?:(\w+)::)?(\w+)$").unwrap());

/// axum `.nest("/x", router)`, the router a variable built in the file, a
/// function's or written in place, and actix-web `web::scope("/x")` with
/// the services and `configure` functions chained on it.
pub(crate) fn rust(whole: &str, constants: &Constants<'_>, out: &mut Vec<ViewRef>) {
    let read = |expr: &str, at: usize| {
        let mut p = MountPath::read_relative(expr, at, constants)?;
        if !p.open {
            p.text = format!("/{}", p.text.trim_matches('/'));
        }
        (p.open || p.text != "/").then_some(p)
    };
    if whole.contains("axum") {
        for m in RUST_NEST.find_iter(whole) {
            let open = m.end() - 1;
            let Some(close) = close_of(whole, open) else {
                continue;
            };
            let args = split_rust(&whole[open + 1..close]);
            let [path, router, ..] = args[..] else {
                continue;
            };
            let Some(path) = read(path, m.start()) else {
                continue;
            };
            let router = router.trim();
            let r = match router.find('(') {
                None if IDENT.is_match(router) => {
                    built(whole, m.start(), router).map(|(a, b)| range(whole, open, a, b))
                }
                None => None,
                Some(at) => match RUST_PATH.captures(router[..at].trim()) {
                    Some(c) => rust_function(whole, open, &c),
                    None => Some(range(whole, open, open, close)),
                },
            };
            out.extend(r.map(|r| path.mark(r)));
        }
    }
    for m in RUST_SCOPE.find_iter(whole) {
        let open = m.end() - 1;
        let Some(mut close) = close_of(whole, open) else {
            continue;
        };
        let Some(path) = read(&whole[open + 1..close], m.start()) else {
            continue;
        };
        while let Some(c) = RUST_CHAINED.captures(&whole[close + 1..]) {
            let args = close + c.get(0).expect("match").end();
            let Some(end) = close_of(whole, args) else {
                break;
            };
            let arg = whole[args + 1..end].trim();
            if matches!(&c[1], "service" | "configure")
                && let Some(f) = RUST_PATH.captures(arg)
                && let Some(r) = rust_function(whole, args, &f)
            {
                // Written in the scope, whose own mount adds the path.
                out.push(r);
            }
            close = end;
        }
        let end = Some(line_at(whole, close));
        out.push(path.mark(mount_ref(whole, m.start(), "", end, &[], None)));
    }
}

/// `f` of the file, or the module file of `m::f`.
fn rust_function(whole: &str, at: usize, path: &regex::Captures<'_>) -> Option<ViewRef> {
    match path.get(1).map(|m| m.as_str()) {
        None | Some("Self") => {
            let (mut from, to) = function(whole, &path[2])?;
            // `#[get("/x")]` above the handler is where its route is.
            while let Some(line) = whole[..from].trim_end().rsplit('\n').next()
                && (line.trim_start().starts_with('#')
                    || line.trim_start().starts_with("//"))
            {
                from = whole[..from].trim_end().len() - line.len();
            }
            Some(range(whole, at, from, to))
        }
        Some("super" | "crate") => None,
        // `Router::new()` is no module.
        Some(module) if module.starts_with(|c: char| c.is_uppercase()) => None,
        Some(module) => {
            let mut r = mount_ref(whole, at, "", None, &[], None);
            r.detail = format!("module=./{module}\nheld=1");
            Some(r)
        }
    }
}

/// Arguments of a Rust call, whose text may hold lifetimes.
fn split_rust(args: &str) -> Vec<&str> {
    match args.find(',') {
        Some(i) => vec![&args[..i], args[i + 1..].trim_end().trim_end_matches(',')],
        None => vec![args],
    }
}

/// The statement `let name = …;` last before `at`.
fn built(whole: &str, at: usize, name: &str) -> Option<(usize, usize)> {
    let re = Regex::new(&format!(
        r"\blet\s+(?:mut\s+)?{}\s*(?::[^=;]+)?=",
        regex::escape(name)
    ))
    .ok()?;
    let m = re.find_iter(&whole[..at]).last()?;
    let mut i = m.end();
    loop {
        let next = i + whole[i..].find([';', '(', '[', '{'])?;
        if whole[next..].starts_with(';') {
            return (next < at).then_some((m.start(), next));
        }
        i = close_of(whole, next)? + 1;
    }
}
