//! HTTP client ↔ server links: a client request (`cgg_lang::http`)
//! reaches the route handler serving its method and path, whatever
//! library or language either side is written in (a TypeScript
//! `axios.get(`/api/users/${id}`)` reaches a Go `r.GET("/users/:id", h)`).
//!
//! The server side is every `network` framework entry whose route is
//! `verb("path")` with a verb of `rules::HTTP_ROUTE_VERBS`: the method is
//! the verb's (`get`, `GetMapping`, `HttpPost`, `mapget`), else a
//! `methods=`/`method =` argument of the marker, else a `GET /x` pattern,
//! else any. A class-level prefix the collector recorded
//! (`@RequestMapping("/users")`, `@Controller('users')`,
//! `[Route("api/[controller]")]`) is joined in front of the route, and a
//! class-level-only route (`@GetMapping` with no path) is the prefix.
//!
//! Matching aligns the two paths at their ends: literal segments must be
//! equal (ignoring case), a server parameter takes any segment, a client
//! wildcard only a server parameter, and at least one literal must agree.
//! An exact match (same length, the client path absolute) beats a suffix
//! match, which needs two aligned segments since mount points and base
//! URLs are invisible on either side; a longer suffix beats a shorter.
//! Methods must agree when both sides state one. The best exact match may
//! reach up to [`CAP`] handlers; the best suffix match must be unique.
//! A client call on the line of a framework entry is that entry's
//! registration, never a request.
//!
//! Edges run from the callable holding the request to the handler,
//! `Via::Dispatch("http")` at `low`, resolver `channel`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use cgg_core::FileFacts;
use cgg_core::frameworks::rules::{
    CHANNEL_SERVERS, HTTP_FORMAT_RULES, HTTP_PROXY_RULES, HTTP_ROUTE_VERBS,
};
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, CallableKind, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};

use crate::type_hints::declared_param_types;
use cgg_lang::angularjs::field;
use cgg_lang::channels::CALL_KIND;
use cgg_lang::http::{
    METHOD_KIND, MOUNT_KIND, PREFIX_ATTRIBUTE_KIND, PREFIX_KIND, PREFIX_USE_KIND,
    PROTOCOL, client_path, evidence_method, evidence_methods, key_segments, method_word,
    route_parts, server_segments,
};

/// Most handlers one exact client key may reach.
pub const CAP: usize = 5;

struct Route {
    /// The methods served; empty for any.
    methods: Vec<&'static str>,
    /// The path starts at a part the tree does not write (a mount under a
    /// configured prefix): `segs` is what follows, and no client's path is
    /// known to be the whole of it.
    open: bool,
    segs: Vec<String>,
    /// The last segment may carry a format (`/users/1.json`).
    format: bool,
    target: CallableId,
    /// The registration: its file and line. One registration naming a
    /// middleware factory and a handler (`r.Get("/x", mw(), h)`) is one
    /// route with several targets.
    registration: (FileId, u32),
    /// For a handler in a test file, the only file whose clients it
    /// serves; in a mock directory, the only directory.
    local_dir: Option<String>,
    /// For a test server whose file also registers a route at a computed
    /// path: the lines of the outermost callable holding the
    /// registration, the only place whose clients it serves (a helper
    /// elsewhere in the file may be calling the computed route).
    local_lines: Option<(u32, u32)>,
    /// For a test server registered inside a test function: that
    /// function's lines. A client there prefers the routes its own test
    /// registers.
    own_lines: Option<(u32, u32)>,
}

/// Where a route registered in `path` is reachable from: the file itself
/// for test code, the directory for a mock server's.
/// `path` is the file's path as walked (what the result is compared
/// with), `below_root` the same file's path below the analysis root (what
/// its role is read from: a `mock/` directory the tree sits in is not the
/// tree's).
fn test_dir(path: &str, below_root: &str, language: &str) -> Option<String> {
    let mut dirs = below_root.split('/');
    dirs.next_back();
    let mock = dirs.any(|seg| cgg_core::frameworks::rules::HTTP_MOCK_DIRS.contains(&seg));
    if mock {
        return Some(path.rsplit_once('/').map_or("", |(d, _)| d).to_string());
    }
    // A test's own app serves that test file only: sibling tests build
    // their own stubs of the same routes.
    cgg_core::testfile::classify_test_file(Path::new(below_root), language)
        .map(|_| path.to_string())
}

/// The method a server route verb names: `get`, `GetMapping`, `HttpPost`,
/// `mapget`, `del`.
fn verb_method(verb: &str) -> Option<&'static str> {
    let v = verb.to_ascii_lowercase();
    let v = v.strip_suffix("mapping").unwrap_or(&v);
    let v = v
        .strip_prefix("http")
        .or_else(|| v.strip_prefix("map"))
        .unwrap_or(v);
    if v == "del" {
        return Some("DELETE");
    }
    method_word(v)
}

/// The class owning a handler, last segment: `UserController` of
/// `app.UserController.show` or `App::UserController::show`.
fn owner_last(qn: &str) -> &str {
    let mut segs = qn.rsplit(['.', ':', '#']).filter(|s| !s.is_empty());
    segs.next();
    segs.next().unwrap_or("")
}

/// The HTTP methods written on declarations, by qualified name and
/// parameter types (overloads of one name serve different methods).
type DeclaredMethods<'a> =
    BTreeMap<(&'a str, Option<Vec<String>>), BTreeSet<&'static str>>;

/// The declaration an entry was moved from onto an in-tree
/// implementation: its evidence ends "(on `Iface.m`)".
fn moved_from(evidence: &str) -> Option<&str> {
    Some(evidence.strip_suffix("`)")?.rsplit_once("(on `")?.1)
}

/// The class prefix of the declaration an entry was moved from, when
/// every class of that name agrees.
fn declared_prefix<'a>(
    evidence: &str,
    class_prefixes: &BTreeMap<&str, BTreeSet<&'a str>>,
) -> Option<&'a str> {
    let set = class_prefixes.get(owner_last(moved_from(evidence)?))?;
    (set.len() == 1).then(|| *set.iter().next().expect("one prefix"))
}

/// Format extensions a Rails path ends in.
const HTTP_FORMATS: &[&str] = &["json", "xml", "html", "csv", "js", "rss", "atom", "txt"];

/// The start of a path whose first part is unknown: nothing joins in front.
const OPEN: char = '\u{1}';

/// The start of a path joined to what mounts it as text, with no slash.
const GLUED: char = '\u{2}';

/// `path` as the framework of `e` joins it. FastAPI adds a route's path to
/// its router's prefix as text: `APIRouter(prefix="/skills")` and
/// `@r.post(":upload")` serve `/skills:upload`.
fn as_joined(e: &FrameworkEntry, path: &str) -> String {
    if e.framework == "fastapi" && path.starts_with(':') {
        format!("{GLUED}{path}")
    } else {
        path.to_string()
    }
}

fn join(prefix: &str, path: &str) -> String {
    if path.starts_with(OPEN) {
        return path.to_string();
    }
    if let Some(text) = path.strip_prefix(GLUED) {
        let p = prefix.trim_end_matches('/');
        return if p.is_empty() {
            path.to_string()
        } else {
            format!("{p}{text}")
        };
    }
    let p = prefix.trim_end_matches('/');
    let s = path.trim_start_matches('/');
    match (p.is_empty(), s.is_empty()) {
        (true, _) => path.to_string(),
        (_, true) => p.to_string(),
        _ => format!("{p}/{s}"),
    }
}

/// The route prefix each class carries, by file and class: its own
/// annotation's, or the one a route attribute of the project's own stands
/// for, when every attribute of that name agrees.
fn class_prefixes_of(facts: &[FileFacts]) -> BTreeMap<(FileId, &str), &str> {
    let mut own: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for v in facts.iter().flat_map(|f| &f.view_refs) {
        if v.kind == PREFIX_ATTRIBUTE_KIND
            && let Some(class) = field(&v.detail, "class")
        {
            own.entry(class).or_default().insert(v.name.as_str());
        }
    }
    let mut prefixes = BTreeMap::new();
    for f in facts {
        for v in &f.view_refs {
            let prefix = match v.kind.as_str() {
                PREFIX_KIND => Some(v.name.as_str()),
                PREFIX_USE_KIND => v
                    .name
                    .split(',')
                    .filter_map(|a| own.get(a))
                    .find(|s| s.len() == 1)
                    .and_then(|s| s.first().copied()),
                _ => None,
            };
            if let (Some(prefix), Some(class)) = (prefix, field(&v.detail, "class")) {
                prefixes.entry((f.file, class)).or_insert(prefix);
            }
        }
    }
    prefixes
}

/// A route mount or group the source writes ([`MOUNT_KIND`]).
#[derive(Clone)]
struct Mount<'a> {
    /// Starts with [`OPEN`] when what comes first is not known.
    prefix: String,
    start: u32,
    /// The first line covered, where the routes are not at the mount: a
    /// plugin function's, a router variable's.
    from: Option<u32>,
    closure_end: Option<u32>,
    lines: BTreeSet<u32>,
    arg: Option<&'a str>,
    /// The variable a group is bound to.
    var: Option<&'a str>,
    /// The variable the mount is written on.
    on: Option<&'a str>,
    file: Option<&'a str>,
    /// A relative module loaded in place (`require('./api')`).
    module: Option<&'a str>,
    /// The module's routes are served under the mount only.
    held: bool,
    global: bool,
    /// Rails' `scope "(:locale)"`: the routes are served without it too.
    optional: bool,
    /// A router's own prefix (`APIRouter(prefix="/users")`): what mounts the
    /// router puts its path in front.
    own: bool,
    /// The mount's prefix stands in for the router's own (Flask).
    replaces: bool,
    /// An application's mount at no prefix.
    bare: bool,
    /// A group whose path is computed: its routes have none known.
    computed: bool,
    /// Go: only what is registered through the group's variable is under
    /// it, whatever else its lines hold.
    by_receiver: bool,
}

impl Mount<'_> {
    fn open(&self) -> bool {
        self.prefix.starts_with(OPEN)
    }

    /// A group whose closure, written in place, holds line `line`.
    fn encloses(&self, line: u32) -> bool {
        self.from.is_none()
            && self
                .closure_end
                .is_some_and(|end| self.start <= line && line <= end)
    }

    /// A group variable, plugin function or router variable the line
    /// registers through, served under the mount only.
    fn holds(&self, line: u32) -> bool {
        match (self.from, self.closure_end) {
            (Some(from), Some(end)) => from <= line && line <= end,
            (_, None) => {
                self.arg.is_none() && self.module.is_none() && self.lines.contains(&line)
            }
            _ => false,
        }
    }

    /// A router this file mounts by name, served as written too.
    fn names(&self, line: u32) -> bool {
        self.arg.is_some() && self.lines.contains(&line)
    }
}

/// A router built with no prefix, recorded for the lines that use it.
fn is_plain_router(v: &cgg_core::ViewRef) -> bool {
    v.detail.lines().any(|l| l == "router=1")
}

/// The routers a file builds that its mounts can tell apart, each with the
/// lines that use it.
fn routers_of(f: &FileFacts) -> Vec<(String, BTreeSet<u32>)> {
    f.view_refs
        .iter()
        .filter(|v| v.kind == MOUNT_KIND)
        .filter(|v| is_plain_router(v) || v.detail.lines().any(|l| l == "own=1"))
        .filter_map(|v| {
            let get = |k: &str| v.detail.lines().find_map(|l| l.strip_prefix(k));
            let lines = get("lines=").unwrap_or("");
            Some((
                get("var=")?.to_string(),
                lines.split(',').filter_map(|n| n.parse().ok()).collect(),
            ))
        })
        .collect()
}

fn mounts_of(f: &FileFacts) -> Vec<Mount<'_>> {
    f.view_refs
        .iter()
        .filter(|v| v.kind == MOUNT_KIND && !is_plain_router(v))
        .map(|v| {
            let set = |key| field(&v.detail, key) == Some("1");
            Mount {
                prefix: if set("open") {
                    format!("{OPEN}{}", v.name)
                } else {
                    v.name.clone()
                },
                start: v.site_line,
                from: field(&v.detail, "from").and_then(|e| e.parse().ok()),
                closure_end: field(&v.detail, "closure_end").and_then(|e| e.parse().ok()),
                lines: field(&v.detail, "lines")
                    .map(|l| l.split(',').filter_map(|n| n.parse().ok()).collect())
                    .unwrap_or_default(),
                arg: field(&v.detail, "arg"),
                var: field(&v.detail, "var"),
                on: field(&v.detail, "on"),
                file: field(&v.detail, "file"),
                module: field(&v.detail, "module"),
                held: set("held"),
                global: set("global"),
                optional: set("optional"),
                own: set("own"),
                replaces: set("replaces"),
                bare: set("bare"),
                computed: set("computed"),
                by_receiver: f.language == "go",
            }
        })
        // `app.use(cors, json)`: a first argument no file gives a path is
        // no path.
        .filter(|m| {
            !(m.computed && (m.arg.is_some() || m.module.is_some() || m.from.is_some()))
        })
        .collect()
}

/// The mounts a registrar entry can be under: not a group whose variable is
/// not the one registered through (`r.GET("/a", h); g := r.Group("/v1")`
/// on one line).
fn mounts_for<'m, 'a>(
    ms: &'m [Mount<'a>],
    e: &FrameworkEntry,
) -> std::borrow::Cow<'m, [Mount<'a>]> {
    let by = |s: &str| e.evidence.split_once(s);
    let through = by("registered by `")
        .or_else(|| by("handed to `"))
        .and_then(|(_, to)| to.split_once(['.', '`', '(']))
        .map(|(head, _)| head);
    let other = |m: &Mount<'_>| {
        m.by_receiver && m.holds(e.site_line) && m.var.is_some() && m.var != through
    };
    if through.is_none() || !ms.iter().any(other) {
        return ms.into();
    }
    ms.iter().filter(|m| !other(m)).cloned().collect()
}

/// `path`, written at `line`, under the groups whose closures hold the
/// line, outermost first; the first without the optional ones.
fn in_groups(ms: &[Mount<'_>], line: u32, path: String) -> Vec<String> {
    let mut groups: Vec<&Mount<'_>> = ms.iter().filter(|m| m.encloses(line)).collect();
    groups.sort_by_key(|m| m.start);
    let mut paths = vec![path];
    for m in groups.iter().rev() {
        let inside: Vec<String> = paths.iter().map(|p| join(&m.prefix, p)).collect();
        if m.optional {
            paths.extend(inside);
        } else {
            paths = inside;
        }
    }
    paths
}

/// The paths `path`, written at `line`, is served under within its file:
/// the groups around the line joined outermost first, then each group
/// variable, plugin or router the line registers through, with that
/// mount's own paths in front, to [`MOUNT_DEPTH`] mounts. Sorted. A router
/// mounted by name is also served as written, since a client's own base
/// (`axios.create({ baseURL })`) is not read; under a prefix the tree does
/// not know it is not.
fn paths_in_file(ms: &[Mount<'_>], line: u32, path: String, depth: usize) -> Vec<String> {
    paths_under(ms, None, true, line, path, depth)
}

/// [`paths_in_file`] of a route, or of the prefix of the mount `of`: a
/// line that mentions a router mounts something on it only when the mount
/// is written on that router (`app.use('/a', r)` is no route of `r`).
/// `with_own`: under the router's own prefix.
fn paths_under(
    ms: &[Mount<'_>],
    of: Option<&Mount<'_>>,
    with_own: bool,
    line: u32,
    path: String,
    depth: usize,
) -> Vec<String> {
    let bare = in_groups(ms, line, path);
    let applies = |m: &Mount<'_>| {
        (m.holds(line) || m.names(line))
            && of.is_none_or(|of| {
                m.start != of.start
                    && (m.from.is_some()
                        || m.var.or(m.arg).map(|a| a.split('.').next().unwrap_or(a))
                            == of.on)
            })
    };
    // The prefix of the router itself, inside whatever mounts it.
    let own: Vec<&Mount<'_>> = ms.iter().filter(|m| m.own && applies(m)).collect();
    let has_own = with_own && !own.is_empty();
    let paths: Vec<String> = if !has_own {
        bare.clone()
    } else {
        own.iter()
            .flat_map(|m| bare.iter().map(|p| join(&m.prefix, p)))
            .collect()
    };
    let mut out = BTreeSet::new();
    let mut written = true;
    for m in ms.iter().filter(|m| !m.own && applies(m)) {
        let holds = m.holds(line);
        // Where the mount is itself written.
        let outer = if depth == 0 || m.start == line {
            vec![m.prefix.clone()]
        } else {
            paths_under(ms, Some(m), true, m.start, m.prefix.clone(), depth - 1)
        };
        let swapped = m.replaces && has_own;
        let inside = if swapped { &bare } else { &paths };
        for o in outer.iter().take(MOUNT_PREFIXES) {
            out.extend(inside.iter().map(|p| join(o, p)));
        }
        written &= !holds && !m.open() && !swapped;
    }
    if written {
        out.extend(paths);
    }
    out.into_iter().collect()
}

/// A file path without its extension.
fn stem_path(p: &str) -> &str {
    match p.rsplit_once('.') {
        Some((head, ext)) if !ext.contains('/') => head,
        _ => p,
    }
}

/// The tree's files by their path below the root, without extension.
struct Stems {
    exact: BTreeMap<String, Vec<FileId>>,
    /// Last segment of the module a path names (a package's directory for
    /// its `index`/`__init__`) -> (that module's path, file), so a mount
    /// reads the few files its name can mean and not the whole tree.
    by_last: BTreeMap<String, Vec<(String, FileId)>>,
}

impl Stems {
    fn of(facts: &[FileFacts]) -> Self {
        let mut exact: BTreeMap<String, Vec<FileId>> = BTreeMap::new();
        let mut by_last: BTreeMap<String, Vec<(String, FileId)>> = BTreeMap::new();
        for f in facts {
            let below = f.path_below_root().replace('\\', "/");
            let stem = stem_path(&below);
            let package = stem
                .strip_suffix("/index")
                .or_else(|| stem.strip_suffix("/__init__"));
            for module in std::iter::once(stem).chain(package) {
                let last = module.rsplit('/').next().unwrap_or(module);
                by_last
                    .entry(last.to_string())
                    .or_default()
                    .push((module.to_string(), f.file));
            }
            exact.entry(stem.to_string()).or_default().push(f.file);
        }
        Stems { exact, by_last }
    }

    fn exact(&self, stem: &str) -> impl Iterator<Item = FileId> + '_ {
        self.exact.get(stem).into_iter().flatten().copied()
    }

    /// The files whose module path is `module` or ends with it.
    fn named<'a>(&'a self, module: &'a str) -> impl Iterator<Item = FileId> + 'a {
        let last = module.rsplit('/').next().unwrap_or(module);
        self.by_last
            .get(last)
            .into_iter()
            .flatten()
            .filter(move |(path, _)| {
                path.strip_suffix(module)
                    .is_some_and(|dir| dir.is_empty() || dir.ends_with('/'))
            })
            .map(|(_, f)| *f)
    }
}

/// What the import binding `head` calls it in its own module.
fn imported_name<'a>(mounter: &'a FileFacts, head: &'a str) -> &'a str {
    mounter
        .imports
        .iter()
        .flat_map(|i| i.alias.split(','))
        .filter_map(|a| a.trim().split_once(" as "))
        .find(|(_, local)| local.trim() == head)
        .map_or(head, |(name, _)| name.trim())
}

/// The in-tree files an import of the mounting file brings the router
/// `head` from: the import bound to that name, read as a relative or
/// dotted module path. None when several files answer.
fn router_files(mounter: &FileFacts, head: &str, by_stem: &Stems) -> Vec<FileId> {
    let dir = {
        let p = mounter.path_below_root().replace('\\', "/");
        p.rsplit_once('/')
            .map_or(String::new(), |(d, _)| d.to_string())
    };
    let mut out = BTreeSet::new();
    for i in &mounter.imports {
        let path = i.path.trim_matches(['"', '\'', '`']);
        let last = path
            .rsplit(['/', '.', ':'])
            .find(|s| !s.is_empty())
            .unwrap_or(path);
        // `from m import router as users_router` is recorded with the
        // alias `router as users_router`: the local name is the last.
        // `from app import users, items` is one record.
        let bound = i
            .alias
            .split(',')
            .find(|a| a.rsplit(" as ").next().is_some_and(|l| l.trim() == head));
        // An import that binds other names (`import router as admin_router`)
        // is not where a parameter called `router` comes from.
        if bound.is_none() && (last != head || !i.alias.trim().is_empty()) {
            continue;
        }
        let mut wanted = Vec::new();
        if path.starts_with('.') && path.contains('/') {
            // `./routes/users`, `../api/users`, against the mounting file.
            wanted.push(relative_stem(&dir, path));
        } else if !path.contains('/') {
            // `app.routers.users`, or `app.routers` naming `users`.
            let dotted = path.trim_start_matches('.').replace('.', "/");
            wanted.push(format!("{dotted}/{head}"));
            // `from shop import urls as shop_urls`: the module imported.
            let imported = bound
                .and_then(|b| b.split(" as ").next())
                .unwrap_or("")
                .trim();
            if !imported.is_empty() && imported != head {
                wanted.push(format!("{dotted}/{imported}"));
            }
            wanted.push(dotted);
        }
        for w in wanted {
            // A set: `index/index` names `index` twice over.
            let hits: BTreeSet<FileId> =
                by_stem.named(&w).filter(|f| *f != mounter.file).collect();
            if hits.len() == 1 {
                out.extend(hits);
                break;
            }
        }
    }
    out.into_iter().collect()
}

/// Most hops a mount's prefix is passed on through mounting files.
const MOUNT_DEPTH: usize = 4;
/// Most prefixes one file is served under, so a tree mounting one router
/// in many places stays bounded.
const MOUNT_PREFIXES: usize = 8;

/// The relative module path `path` names from `dir`, without extension
/// (`./routes/users` from `server` is `server/routes/users`).
fn relative_stem(dir: &str, path: &str) -> String {
    let mut segs: Vec<&str> = dir.split('/').filter(|s| !s.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                segs.pop();
            }
            p => segs.push(p),
        }
    }
    stem_path(&segs.join("/")).to_string()
}

/// The one in-tree file a relative module path names from `mounter`.
fn module_file(mounter: &FileFacts, path: &str, by_stem: &Stems) -> Option<FileId> {
    let below = mounter.path_below_root().replace('\\', "/");
    let dir = below.rsplit_once('/').map_or("", |(d, _)| d);
    let want = relative_stem(dir, path);
    let hits: Vec<FileId> =
        [want.clone(), format!("{want}/index"), format!("{want}/mod")]
            .iter()
            .flat_map(|k| by_stem.exact(k))
            .filter(|f| *f != mounter.file)
            .collect();
    (hits.len() == 1).then(|| hits[0])
}

/// How another file's mount serves a file's routes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Hold {
    /// Under the prefix, and as written.
    Also,
    /// Under the prefix only.
    Only,
    /// Under the prefix, which stands in for the router's own.
    Swap,
}

/// A mount's prefix where it is written, with and without the own prefix
/// of the router it is written on.
type Placed = (String, String);

/// A file, and the router of it that is mounted: empty when the mount does
/// not say which, for all the file's routes.
type RouterAt = (FileId, String);

struct Hop {
    from: FileId,
    /// The router the mount is written on, when the file builds it.
    on: Option<String>,
    to: RouterAt,
    prefix: String,
    /// `prefix` without the own prefix of the router it is written on.
    without_own: String,
    hold: Hold,
    bare: bool,
}

/// For each file, the prefixes its routes are served under because
/// another file mounts it, by [`Hold`]. See [`served_routes`].
#[derive(Default)]
struct FilePrefixes {
    also: BTreeMap<RouterAt, BTreeSet<String>>,
    only: BTreeMap<RouterAt, BTreeSet<String>>,
    swap: BTreeMap<RouterAt, BTreeSet<String>>,
    routers: BTreeMap<FileId, Vec<(String, BTreeSet<u32>)>>,
    /// JS/TS plugin functions another file mounts by name, each with its
    /// first and last line.
    functions: BTreeMap<FileId, Vec<(String, u32, u32)>>,
    /// Files mounted through several exports where some mount could not be
    /// told to one router: which prefix is which route's is not known.
    mixed: BTreeSet<FileId>,
}

/// The prefixes `set` gives a route on one of `routers` of `file`; every
/// router's when none is known.
fn prefixes_at(
    set: &BTreeMap<RouterAt, BTreeSet<String>>,
    file: FileId,
    routers: &[&str],
) -> BTreeSet<String> {
    set.range((file, String::new())..)
        .take_while(|((f, _), _)| *f == file)
        .filter(|((_, r), _)| {
            r.is_empty() || routers.is_empty() || routers.contains(&r.as_str())
        })
        .flat_map(|(_, p)| p.iter().cloned())
        .collect()
}

impl FilePrefixes {
    /// The router line `line` of `file` registers on, when the file says,
    /// and the mounted function holding the line.
    fn routers_at(&self, file: FileId, line: u32) -> Vec<&str> {
        let mut on = self
            .routers
            .get(&file)
            .into_iter()
            .flatten()
            .filter(|(_, lines)| lines.contains(&line))
            .map(|(var, _)| var.as_str());
        let mut out: Vec<&str> = Vec::new();
        if let Some(first) = on.next() {
            if on.any(|v| v != first) {
                return out;
            }
            out.push(first);
        }
        out.extend(
            self.functions
                .get(&file)
                .into_iter()
                .flatten()
                .filter(|(_, from, to)| *from <= line && line <= *to)
                .map(|(name, _, _)| name.as_str()),
        );
        out
    }

    fn set(&mut self, hold: Hold) -> &mut BTreeMap<RouterAt, BTreeSet<String>> {
        match hold {
            Hold::Also => &mut self.also,
            Hold::Only => &mut self.only,
            Hold::Swap => &mut self.swap,
        }
    }
}

/// What JS/TS file `f` calls the value it exports as `name`.
fn exported_local<'a>(f: &'a FileFacts, name: &'a str) -> &'a str {
    f.imports
        .iter()
        .filter(|i| i.kind == "local-export")
        .flat_map(|i| i.alias.split(','))
        .filter_map(|a| a.trim().split_once(" as "))
        .find(|(_, exported)| exported.trim() == name)
        .map_or(name, |(local, _)| local.trim())
}

/// The name the module `head` was imported from exports it under: JS and
/// TypeScript's `import r from './r'` and `const r = require('./r')` both
/// take the module's own value.
fn exported_name<'a>(mounter: &'a FileFacts, head: &'a str) -> &'a str {
    let whole_module = is_js(mounter)
        && mounter
            .imports
            .iter()
            .any(|i| i.kind == "import" && i.alias == head);
    if whole_module {
        "default"
    } else {
        imported_name(mounter, head)
    }
}

fn is_js(f: &FileFacts) -> bool {
    matches!(f.language.as_str(), "javascript" | "typescript")
}

/// `for_names`: the prefixes routes are named by, which a test that mounts
/// the program's router somewhere of its own does not add to.
fn mounted_prefixes(
    facts: &[FileFacts],
    mounts: &BTreeMap<FileId, Vec<Mount<'_>>>,
    for_names: bool,
) -> FilePrefixes {
    // The mount's prefix where it is written: under the groups around it,
    // and the router or plugin it is written on, with and without that
    // router's own prefix.
    let in_place = |ms: &[Mount<'_>], m: &Mount<'_>| -> Vec<Placed> {
        let at =
            |own| paths_under(ms, Some(m), own, m.start, m.prefix.clone(), MOUNT_DEPTH);
        let (with, without) = (at(true), at(false));
        let last = without.last().cloned().unwrap_or_default();
        with.into_iter()
            .enumerate()
            .map(|(i, p)| (p, without.get(i).unwrap_or(&last).clone()))
            .take(MOUNT_PREFIXES)
            .collect()
    };
    let hold_of = |m: &Mount<'_>| match (m.held, m.replaces) {
        (true, _) => Hold::Only,
        (_, true) => Hold::Swap,
        _ => Hold::Also,
    };
    let mut out = FilePrefixes {
        routers: facts
            .iter()
            .map(|f| (f.file, routers_of(f)))
            .filter(|(_, r)| !r.is_empty())
            .collect(),
        ..FilePrefixes::default()
    };
    let built = |file: FileId, var: &str| {
        out.routers
            .get(&file)
            .is_some_and(|r| r.iter().any(|(v, _)| v == var))
            .then(|| var.to_string())
    };
    let mut hops: Vec<Hop> = Vec::new();
    let mut functions: BTreeMap<FileId, Vec<(String, u32, u32)>> = BTreeMap::new();
    // The names each file is mounted through, and whether some mount named
    // none of its routers.
    let mut through: BTreeMap<FileId, (BTreeSet<&str>, bool)> = BTreeMap::new();
    let by_file: BTreeMap<FileId, &FileFacts> =
        facts.iter().map(|f| (f.file, f)).collect();
    let is_test = |f: &FileFacts| {
        cgg_core::testfile::classify_test_file(
            Path::new(f.path_below_root().as_ref()),
            &f.language,
        )
        .is_some()
    };
    let all = mounts.values().flatten();
    if all.clone().any(|m| m.arg.is_some() || m.module.is_some()) {
        let by_stem = Stems::of(facts);
        for (file, ms) in mounts {
            let Some(f) = by_file.get(file) else { continue };
            let from_test = for_names && is_test(f);
            for m in ms {
                if let Some(arg) = m.arg {
                    let head = arg.split('.').next().unwrap_or(arg);
                    for t in router_files(f, head, &by_stem) {
                        let Some(target) = by_file.get(&t) else {
                            continue;
                        };
                        if from_test && !is_test(target) {
                            continue;
                        }
                        // `users.router`, or the name the import renames.
                        let mut named = arg
                            .split_once('.')
                            .map_or_else(|| exported_name(f, head), |(_, r)| r);
                        if is_js(target) {
                            named = exported_local(target, named);
                        }
                        let mut router = built(t, named).unwrap_or_default();
                        // A plugin function the file declares.
                        if router.is_empty()
                            && is_js(target)
                            && let Some(d) = target.definitions.iter().find(|d| {
                                d.qualified_name == named && d.start_line < d.end_line
                            })
                        {
                            router = named.to_string();
                            let known = functions.entry(t).or_default();
                            let of = (router.clone(), d.start_line, d.end_line);
                            if !known.contains(&of) {
                                known.push(of);
                            }
                        }
                        let seen = through.entry(t).or_default();
                        seen.0.insert(named);
                        seen.1 |= router.is_empty();
                        for (prefix, without_own) in in_place(ms, m) {
                            hops.push(Hop {
                                from: f.file,
                                on: m.on.and_then(|v| built(f.file, v)),
                                to: (t, router.clone()),
                                prefix,
                                without_own,
                                hold: hold_of(m),
                                bare: m.bare,
                            });
                        }
                    }
                }
                if let Some(module) = m.module
                    && let Some(t) = module_file(f, module, &by_stem)
                    && !(from_test && by_file.get(&t).is_some_and(|t| !is_test(t)))
                {
                    let seen = through.entry(t).or_default();
                    seen.0.insert("default");
                    seen.1 = true;
                    for (prefix, without_own) in in_place(ms, m) {
                        hops.push(Hop {
                            from: f.file,
                            on: m.on.and_then(|v| built(f.file, v)),
                            to: (t, String::new()),
                            prefix,
                            without_own,
                            hold: hold_of(m),
                            bare: m.bare,
                        });
                    }
                }
            }
        }
    }
    // Routes files a group loads whole (`->group(base_path('routes/api.php'))`,
    // `include("app.urls")`): the file, or the package it names.
    let file_groups: Vec<(FileId, &str, Vec<Placed>)> = mounts
        .iter()
        .flat_map(|(file, ms)| {
            ms.iter().filter_map(move |m| {
                Some((*file, m.file?.trim_start_matches("./"), in_place(ms, m)))
            })
        })
        .collect();
    if !file_groups.is_empty() {
        for f in facts {
            let below = f.path_below_root().replace('\\', "/");
            for (from, path, prefixes) in &file_groups {
                let package = path
                    .strip_suffix(".py")
                    .map(|stem| format!("{stem}/__init__.py"));
                let hit = |p: &str| below == p || below.ends_with(&format!("/{p}"));
                if hit(path) || package.as_deref().is_some_and(hit) {
                    hops.extend(prefixes.iter().map(|(p, without)| Hop {
                        from: *from,
                        on: None,
                        to: (f.file, String::new()),
                        prefix: p.clone(),
                        without_own: without.clone(),
                        hold: Hold::Only,
                        bare: false,
                    }));
                }
            }
        }
    }
    out.mixed = through
        .into_iter()
        .filter(|(_, (names, unknown))| *unknown && names.len() > 1)
        .map(|(t, _)| t)
        .collect();
    out.functions = functions;
    // A router the mounted one mounts in its own file is under the same
    // prefix.
    let mut inner: Vec<Hop> = Vec::new();
    for h in hops.iter().filter(|h| !h.to.1.is_empty()) {
        let Some(ms) = mounts.get(&h.to.0) else {
            continue;
        };
        let mut reached = vec![h.to.1.clone()];
        let mut i = 0;
        while i < reached.len() && i < MOUNT_PREFIXES {
            for arg in ms
                .iter()
                .filter(|m| m.on == Some(reached[i].as_str()))
                .filter_map(|m| m.arg)
                .collect::<Vec<_>>()
            {
                let own = out
                    .routers
                    .get(&h.to.0)
                    .is_some_and(|r| r.iter().any(|(v, _)| v == arg));
                if own && !reached.iter().any(|r| r == arg) {
                    reached.push(arg.to_string());
                }
            }
            i += 1;
        }
        inner.extend(reached.into_iter().skip(1).map(|r| Hop {
            from: h.from,
            on: h.on.clone(),
            to: (h.to.0, r),
            prefix: h.prefix.clone(),
            without_own: h.without_own.clone(),
            hold: h.hold,
            bare: h.bare,
        }));
    }
    hops.extend(inner);
    // A mount at no prefix on a router says nothing by itself: what
    // mounts that router does, below.
    for h in hops.iter().filter(|h| !h.prefix.is_empty() || h.bare) {
        out.set(h.hold)
            .entry(h.to.clone())
            .or_default()
            .insert(h.prefix.clone());
    }
    for _ in 0..MOUNT_DEPTH {
        let mut grew = false;
        for h in hops.iter().filter(|h| h.from != h.to.0) {
            let under = |set: &BTreeMap<RouterAt, BTreeSet<String>>, prefix: &str| {
                prefixes_at(set, h.from, h.on.as_deref().as_slice())
                    .iter()
                    .map(|p| join(p, prefix))
                    .collect::<Vec<_>>()
            };
            let mut outer = under(&out.also, &h.prefix);
            outer.extend(under(&out.only, &h.prefix));
            outer.extend(under(&out.swap, &h.without_own));
            let into = out.set(h.hold).entry(h.to.clone()).or_default();
            for p in outer {
                if into.len() >= MOUNT_PREFIXES {
                    break;
                }
                grew |= into.insert(p);
            }
        }
        if !grew {
            break;
        }
    }
    out
}

fn served_routes(
    facts: &[FileFacts],
    entries: &[FrameworkEntry],
    declared: &BTreeMap<CallableId, &'static str>,
    declared_by_name: &DeclaredMethods<'_>,
    graph: &Graph,
) -> Vec<Route> {
    let files: BTreeMap<FileId, (String, String, &str)> = facts
        .iter()
        .map(|f| {
            (
                f.file,
                (
                    f.path.to_string_lossy().replace('\\', "/"),
                    f.path_below_root().replace('\\', "/"),
                    f.language.as_str(),
                ),
            )
        })
        .collect();
    let prefixes = class_prefixes_of(facts);
    // An entry moved from an interface's abstract declaration onto its
    // in-tree implementation keeps the interface's class prefix.
    let mut class_prefixes: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for ((_, class), prefix) in &prefixes {
        class_prefixes.entry(class).or_default().insert(prefix);
    }
    // Mounts and groups each file writes, and the prefixes other files
    // mount a file's router under.
    let mounts: BTreeMap<FileId, Vec<Mount<'_>>> = facts
        .iter()
        .map(|f| (f.file, mounts_of(f)))
        .filter(|(_, m)| !m.is_empty())
        .collect();
    // The prefixes other files serve a file's routes under: a router a
    // mount names (`app.use('/api', router)`, `include_router(r,
    // prefix=…)`, `register(plugin, { prefix })`), followed through the
    // import binding it, or a relative module loaded in place
    // (`require('./api')`), served under the mount as well as as written;
    // and a routes file a group loads whole (Laravel
    // `->group(base_path('routes/api.php'))`, Django `include("app.urls")`),
    // served under the group only. A mounting file that is itself mounted
    // passes its own prefixes on (a blueprint registered on a blueprint, a
    // urlconf including another), to `MOUNT_DEPTH` hops.
    let outside = mounted_prefixes(facts, &mounts, false);
    // Prefixes an application puts before every route of its language.
    let globals: Vec<(&str, &str)> = facts
        .iter()
        .flat_map(|f| {
            mounts
                .get(&f.file)
                .into_iter()
                .flatten()
                .filter(|m| m.global)
                .map(move |m| (f.language.as_str(), m.prefix.as_str()))
        })
        .collect();
    let channel_rules: BTreeSet<&str> = CHANNEL_SERVERS
        .iter()
        .flat_map(|s| s.rules.iter().copied())
        .collect();
    // A handler one marker routes (JAX-RS `@Path`) is not also served at
    // its class's bare prefix by another (`@GET`).
    let routed: BTreeSet<CallableId> = entries
        .iter()
        .filter(|e| route_parts(&e.route).is_some())
        .map(|e| e.target)
        .collect();
    // Files registering a route whose path is computed (`app.add_api_route(
    // path, h)`, `router.Handle("GET", bp("/x"), h)`): what such a
    // registration serves is unknown, so a test or mock server there
    // (which serves its own file only) answers no client by guess.
    let computed: BTreeSet<FileId> = entries
        .iter()
        .filter(|e| {
            e.kind == TrustKind::Network
                && route_parts(&e.route).is_none()
                && e.evidence
                    .strip_prefix("registered by `")
                    .and_then(|r| r.split('`').next())
                    .is_some_and(|call| {
                        let verb = call.rsplit(['.', ':']).next().unwrap_or(call);
                        HTTP_ROUTE_VERBS.contains(&verb.to_ascii_lowercase().as_str())
                    })
        })
        .map(|e| e.file)
        .collect();
    let mut outer_spans: BTreeMap<FileId, Vec<(u32, u32)>> = BTreeMap::new();
    let mut out = Vec::new();
    for e in entries {
        if e.kind != TrustKind::Network || channel_rules.contains(e.framework.as_str()) {
            continue;
        }
        let owner = owner_last(&e.target_name);
        let prefix = prefixes
            .get(&(e.file, owner))
            .copied()
            .or_else(|| declared_prefix(&e.evidence, &class_prefixes))
            .unwrap_or("");
        if prefix.is_empty()
            && HTTP_PROXY_RULES.contains(&e.framework.as_str())
            && graph
                .callables
                .get(&e.target)
                .is_some_and(|c| c.attributes.iter().any(|a| a == "abstract"))
        {
            continue;
        }
        let (verb, path) = match route_parts(&e.route).or_else(|| file_routed(e)) {
            Some((v, p)) => (v.to_string(), p.to_string()),
            None if !prefix.is_empty() && !routed.contains(&e.target) => {
                // `@GetMapping` with no path: the class's prefix.
                // A moved entry's evidence ends "(on `Iface.m`)".
                let evidence = match e.evidence.rsplit_once(" (on `") {
                    Some((head, _)) if moved_from(&e.evidence).is_some() => head,
                    _ => e.evidence.as_str(),
                };
                let head = evidence
                    .trim()
                    .trim_start_matches(['@', '['])
                    .split(['(', ']'])
                    .next()
                    .unwrap_or("")
                    .rsplit('.')
                    .next()
                    .unwrap_or("")
                    .to_string();
                (head, String::new())
            }
            None => continue,
        };
        let verb_lc = verb
            .rsplit('.')
            .next()
            .unwrap_or(&verb)
            .to_ascii_lowercase();
        if !HTTP_ROUTE_VERBS.contains(&verb_lc.as_str()) {
            continue;
        }
        let mut path = as_joined(e, path.trim());
        let mut method = verb_method(&verb_lc);
        // Go 1.22 `"GET /items/{id}"`.
        if let Some((m, rest)) = path.split_once(' ')
            && let Some(mm) = method_word(m)
        {
            method = Some(mm);
            path = rest.trim().to_string();
        }
        if method.is_none() && verb_lc == "to" {
            // actix-web `web::post().to(h)`: the method guard the handler
            // is chained on.
            method = e
                .evidence
                .split('`')
                .nth(1)
                .and_then(|call| call.rsplit_once(".to"))
                .and_then(|(head, _)| head.strip_suffix("()"))
                .map(|head| head.rsplit([':', '.']).next().unwrap_or(head))
                .and_then(|m| method_word(m).filter(|w| w.eq_ignore_ascii_case(m)));
        }
        // `methods=["GET", "POST"]`: those and no other. Python only.
        let several = if method.is_none()
            && files.get(&e.file).is_some_and(|(_, _, l)| *l == "python")
        {
            evidence_methods(&e.evidence)
        } else {
            Vec::new()
        };
        if method.is_none() && several.is_empty() {
            method = evidence_method(&e.evidence)
                .or_else(|| declared.get(&e.target).copied())
                .or_else(|| {
                    // The HTTP method annotation stays on the
                    // declaration the entry moved from.
                    let types = graph
                        .callables
                        .get(&e.target)
                        .and_then(|n| declared_param_types(&n.signature_hint));
                    let set = declared_by_name.get(&(moved_from(&e.evidence)?, types))?;
                    (set.len() == 1).then(|| *set.iter().next().expect("one method"))
                });
        }
        let own = e.target_name.rsplit(['.', ':', '#']).next().unwrap_or("");
        if method.is_none() && several.is_empty() && own != e.target_name {
            // A class-based view's member named for a method (`get`,
            // `post`), or a responder named `on_<method>[_suffix]`
            // (`on_get`, `on_post_collection`), serves that method alone,
            // whatever the route says.
            let verb = own
                .strip_prefix("on_")
                .map_or(own, |rest| rest.split('_').next().unwrap_or(rest));
            method = method_word(verb).filter(|m| m.eq_ignore_ascii_case(verb));
        }
        let controller = owner.strip_suffix("Controller").unwrap_or(owner);
        let full = join(prefix, &path)
            .replace("[controller]", controller)
            .replace("[action]", own);
        // A glob (`**/api/**`) is a request interceptor's, not a route.
        if full.contains("**") {
            continue;
        }
        let line = e.site_line;
        let file_mounts = mounts.get(&e.file).map(Vec::as_slice).unwrap_or(&[]);
        let file_mounts = &*mounts_for(file_mounts, e);
        // Under a group whose path is computed (`r.Group(conf.BaseUri(
        // "/api/v1"))`): the route's path is unknown, and a guess at it
        // links some other route's clients.
        if file_mounts
            .iter()
            .any(|m| m.computed && (m.encloses(line) || m.holds(line)))
        {
            continue;
        }
        let path_in_class = full.clone();
        let inner = paths_in_file(file_mounts, line, full, MOUNT_DEPTH);
        let under = |prefixes: &mut dyn Iterator<Item = &str>| -> Vec<String> {
            prefixes
                .flat_map(|p| inner.iter().map(move |f| join(p, f)))
                .collect()
        };
        // The one place the file is loaded under a group.
        let router = outside.routers_at(e.file, line);
        let held = prefixes_at(&outside.only, e.file, &router);
        let mut fulls = under(&mut held.iter().map(String::as_str));
        if fulls.is_empty() {
            fulls.clone_from(&inner);
        }
        // A router another file mounts (`include_router(r, prefix=…)`)
        // or an application-wide prefix: served under it too, and as
        // written unless every such prefix is unknown.
        let lang = files.get(&e.file).map_or("", |(_, _, l)| *l);
        // A mount that stands in for the router's own prefix (Flask) counts
        // as any other for a router with none.
        let swapped = prefixes_at(&outside.swap, e.file, &router);
        let swapped: Vec<&str> = swapped.iter().map(String::as_str).collect();
        let also = prefixes_at(&outside.also, e.file, &router);
        let has_own = file_mounts.iter().any(|m| m.own && m.holds(line));
        let outer: Vec<&str> = also
            .iter()
            .map(String::as_str)
            .chain(swapped.iter().copied().filter(|_| !has_own))
            .chain(globals.iter().filter(|(l, _)| *l == lang).map(|(_, p)| *p))
            .collect();
        let swaps = has_own && !swapped.is_empty();
        if !outer.is_empty() || swaps {
            let inner = fulls.clone();
            if swaps || outer.iter().all(|p| p.starts_with(OPEN)) {
                fulls.clear();
            }
            for p in outer {
                fulls.extend(inner.iter().map(|f| join(p, f)));
            }
            if swaps {
                let bare = paths_under(
                    file_mounts,
                    None,
                    false,
                    line,
                    path_in_class,
                    MOUNT_DEPTH,
                );
                for p in swapped {
                    fulls.extend(bare.iter().map(|f| join(p, f)));
                }
            }
        }
        fulls.sort();
        fulls.dedup();
        let local_dir = files
            .get(&e.file)
            .and_then(|(path, below_root, lang)| test_dir(path, below_root, lang));
        let own_lines = if local_dir.is_some() {
            outer_spans
                .entry(e.file)
                .or_insert_with(|| {
                    graph
                        .callables
                        .values()
                        .filter(|c| c.file == e.file && !c.synthetic)
                        .map(|c| (c.start_line, c.end_line))
                        .collect()
                })
                .iter()
                .filter(|(a, b)| *a <= e.site_line && e.site_line <= *b)
                .max_by_key(|(a, b)| (b - a, std::cmp::Reverse(*a)))
                .copied()
        } else {
            None
        };
        let strict = local_dir.is_some() && computed.contains(&e.file);
        if strict && own_lines.is_none() {
            continue;
        }
        let local_lines = own_lines.filter(|_| strict);
        for full in fulls {
            let open = full.starts_with(OPEN);
            let Some(segs) = server_segments(full.trim_start_matches([OPEN, GLUED]))
            else {
                continue;
            };
            out.push(Route {
                methods: method.map_or_else(|| several.clone(), |m| vec![m]),
                open,
                segs,
                format: HTTP_FORMAT_RULES.contains(&e.framework.as_str()),
                target: e.target,
                registration: (e.file, e.site_line),
                local_dir: local_dir.clone(),
                local_lines,
                own_lines,
            });
        }
    }
    out
}

/// A file-system router's route (`rules::FILE_ROUTERS`): `GET /api/x`
/// for an exported method handler (Next.js `route.ts`), or an API file's
/// default export (`pages/api/x.ts`), which serves every method. A page
/// component's route is a page, not something a client requests.
fn file_routed(e: &FrameworkEntry) -> Option<(&str, &str)> {
    // A registration routed by its file (Nitro's `api/x.post.ts`):
    // `rules::registrar_file_route_dirs`, which both JS languages share.
    let by_file = !cgg_core::frameworks::rules::registrar_file_route_dirs(
        &e.framework,
        "typescript",
    )
    .is_empty();
    if e.shape != EntryShape::ModulePath && !by_file {
        return None;
    }
    if let Some((m, p)) = e.route.split_once(' ')
        && p.starts_with('/')
        && method_word(m).is_some_and(|w| w == m)
    {
        return Some((m, p));
    }
    // A Nitro handler with no method suffix serves every method.
    if by_file {
        return e
            .route
            .starts_with('/')
            .then_some(("all", e.route.as_str()));
    }
    (e.route.starts_with("/api/") && e.evidence.ends_with("exports `default`"))
        .then_some(("all", e.route.as_str()))
}

/// The routes each entry's nodes are named by, where the tree states the
/// whole path: a network entry's `verb("path")` with the class prefix
/// (`@RequestMapping("/users")`), the groups and scopes around its
/// registration (`r.Group("/api", …)`, `namespace :api do`), the one
/// group variable it registers through (`v1 := r.Group("/v1")`) and the
/// one routes file group loading its file (`include("app.urls")`) joined
/// in front. A router mounted at several places has one route at each, to
/// [`MOUNT_PREFIXES`]. Empty where nothing is joined, or where a prefix is
/// computed or may be another router's of the file.
pub fn full_routes(facts: &[FileFacts], entries: &[FrameworkEntry]) -> Vec<Vec<String>> {
    let prefixes = class_prefixes_of(facts);
    let mut class_prefixes: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for ((_, class), prefix) in &prefixes {
        class_prefixes.entry(class).or_default().insert(prefix);
    }
    let mounts: BTreeMap<FileId, Vec<Mount<'_>>> = facts
        .iter()
        .map(|f| (f.file, mounts_of(f)))
        .filter(|(_, m)| !m.is_empty())
        .collect();
    if prefixes.is_empty() && mounts.is_empty() {
        return vec![Vec::new(); entries.len()];
    }
    let outside = mounted_prefixes(facts, &mounts, true);
    let by_file: BTreeMap<FileId, &FileFacts> =
        facts.iter().map(|f| (f.file, f)).collect();
    let routes_of = |e: &FrameworkEntry| -> Option<Vec<String>> {
        if e.kind != TrustKind::Network {
            return None;
        }
        // A verb marker with no path of its own (`@GET`, `@PostMapping`)
        // serves its class's prefix.
        let head;
        let (verb, path) = match route_parts(&e.route) {
            Some(parts) => parts,
            None if e.route.is_empty() && e.shape == EntryShape::Attribute => {
                head = marker_verb(&e.evidence)?;
                (head.as_str(), "")
            }
            None => return None,
        };
        // `route("GET /x")` (Go 1.22, a JS route object): the prefix
        // goes in front of the path.
        let (method, path) = match path.split_once(' ') {
            Some((m, p)) if p.starts_with('/') && method_word(m) == Some(m) => {
                (Some(m), p)
            }
            _ => (None, path),
        };
        // `forward` hands a path to another plug: no route a client's
        // call names, but its own scope is part of its path.
        if verb != "forward"
            && !HTTP_ROUTE_VERBS
                .contains(&verb.rsplit('.').next()?.to_ascii_lowercase().as_str())
        {
            return None;
        }
        let owner = owner_last(&e.target_name);
        let prefix = prefixes
            .get(&(e.file, owner))
            .copied()
            .or_else(|| declared_prefix(&e.evidence, &class_prefixes))
            .unwrap_or("");
        let own = e.target_name.rsplit(['.', ':', '#']).next().unwrap_or("");
        let controller = owner.strip_suffix("Controller").unwrap_or(owner);
        let in_class = join(prefix, &as_joined(e, path))
            .replace("[controller]", controller)
            .replace("[action]", own);
        let line = e.site_line;
        let file_mounts = mounts.get(&e.file).map(Vec::as_slice).unwrap_or(&[]);
        let file_mounts = &*mounts_for(file_mounts, e);
        if file_mounts
            .iter()
            .any(|m| m.computed && (m.encloses(line) || m.holds(line)))
        {
            return None;
        }
        // The whole path in this file, when one holds all the others;
        // an optional scope is not part of the name.
        let grouped = in_groups(file_mounts, line, in_class.clone()).swap_remove(0);
        let at = paths_in_file(file_mounts, line, in_class.clone(), MOUNT_DEPTH);
        let has_own = file_mounts.iter().any(|m| m.own && m.holds(line));
        // The router's own prefix, all that is certain of a router
        // mounted at several places.
        let named: Vec<&Mount<'_>> =
            file_mounts.iter().filter(|m| m.names(line)).collect();
        let own = file_mounts
            .iter()
            .find(|m| m.own && m.holds(line))
            .filter(|_| !named.iter().any(|m| m.open() || m.replaces))
            .map_or_else(|| grouped.clone(), |m| join(&m.prefix, &grouped));
        let mut fulls = if file_mounts.iter().any(|m| m.optional && m.encloses(line)) {
            vec![grouped]
        } else {
            match outermost(at.iter().map(String::as_str)) {
                top if top.is_empty()
                    || top.len() > 1 && rebound(by_file.get(&e.file), &named) =>
                {
                    vec![own]
                }
                top => top.into_iter().map(str::to_string).collect(),
            }
        };
        // Then the file's own: the routes file a group loads, else the
        // one place another file mounts it.
        let within = !named.is_empty() || file_mounts.iter().any(|m| m.holds(line));
        let routers = outside.routers_at(e.file, line);
        let some =
            |set| Some(prefixes_at(set, e.file, &routers)).filter(|s| !s.is_empty());
        let swap = some(&outside.swap);
        let also = some(&outside.also);
        let only = some(&outside.only);
        // A Python router is named by the places the tree writes, whatever
        // others it does not.
        let python = by_file.get(&e.file).is_some_and(|f| f.language == "python");
        if let Some(s) = only.as_ref().or(also.as_ref().xor(swap.as_ref()))
                && let written = s.iter().any(|p| !p.is_empty() && !p.starts_with(OPEN))
                // Mounted at no prefix as well (by a test, say), it is named
                // by the prefix, as in one file.
                && let top = outermost(
                    s.iter()
                        .map(String::as_str)
                        .filter(|p| !p.is_empty() || s.len() == 1)
                        .filter(|p| !(python && written && p.starts_with(OPEN))),
                )
                && !top.is_empty()
                && !(top.len() > 1 && outside.mixed.contains(&e.file))
                && top.len() * fulls.len() <= MOUNT_PREFIXES
                && !(within && top[0].starts_with(OPEN))
        {
            if has_own && only.is_none() && swap.is_some() {
                fulls = vec![in_groups(file_mounts, line, in_class).swap_remove(0)];
            }
            fulls = top
                .iter()
                .flat_map(|p| fulls.iter().map(|f| join(p, f)))
                .collect();
        }
        // Under a prefix the tree does not write, the route is named as
        // its registration writes it.
        if fulls.iter().any(|f| f.starts_with(OPEN)) {
            return None;
        }
        for full in &mut fulls {
            if full.starts_with(GLUED) {
                full.remove(0);
            }
        }
        if let [one] = &fulls[..]
            && one == path
        {
            return None;
        }
        for full in &mut fulls {
            if !full.starts_with('/') {
                full.insert(0, '/');
            }
            if let Some(m) = method {
                *full = format!("{m} {full}");
            }
            *full = format!("{verb}(\"{full}\")");
        }
        fulls.sort();
        fulls.dedup();
        Some(fulls)
    };
    entries
        .iter()
        .map(|e| routes_of(e).unwrap_or_default())
        .collect()
}

/// The marker an attribute entry was found by, as written without its
/// sigil, arguments or qualifier (`GET` of `@javax.ws.rs.GET`), when it
/// is a bare word; a moved entry's "(on `Iface.m`)" tail dropped.
fn marker_verb(evidence: &str) -> Option<String> {
    // A path written with a constant nothing read is not the class's own.
    if cgg_lang::jvm_constants::route_annotation_args(evidence)
        .and_then(cgg_lang::jvm_constants::path_parts)
        .is_some()
    {
        return None;
    }
    let evidence = match evidence.rsplit_once(" (on `") {
        Some((head, _)) if moved_from(evidence).is_some() => head,
        _ => evidence,
    };
    let key = evidence
        .trim()
        .trim_start_matches(['@', '['])
        .split(['(', ']'])
        .next()?
        .trim();
    let verb = key.rsplit('.').next()?;
    (!verb.is_empty() && verb.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then(|| verb.to_string())
}

/// Whether several functions of the file bind a name `mounts` mount, each
/// its own router (the `bp` of every test function): which mount is of
/// which router is not known.
fn rebound(f: Option<&&FileFacts>, mounts: &[&Mount<'_>]) -> bool {
    f.is_some_and(|f| {
        mounts.iter().filter_map(|m| m.arg).any(|arg| {
            let mut scopes = f
                .locals
                .iter()
                .filter(|l| l.name == arg)
                .map(|l| (l.start_byte, l.end_byte));
            scopes
                .next()
                .is_some_and(|first| scopes.any(|other| other != first))
        })
    })
}

/// The prefixes of `set` no other one extends at its front (`/api/users`
/// over the `/users` it was composed from): the one, or each of several,
/// all of them known and at most [`MOUNT_PREFIXES`].
fn outermost<'a>(set: impl Iterator<Item = &'a str> + Clone) -> Vec<&'a str> {
    let extends = |outer: &str, inner: &str| {
        let (o, i) = (outer.trim_end_matches('/'), inner.trim_end_matches('/'));
        let glued = i.starts_with(GLUED);
        let i = i.trim_start_matches(GLUED);
        o != i
            && o.ends_with(i)
            && (glued
                || i.is_empty()
                || i.starts_with('/')
                || o[..o.len() - i.len()].ends_with('/'))
    };
    let top: BTreeSet<&str> = set
        .clone()
        .filter(|p| !set.clone().any(|q| extends(q, p)))
        .collect();
    if top.len() > MOUNT_PREFIXES
        || top.len() > 1 && top.iter().any(|p| p.starts_with(OPEN))
    {
        return Vec::new();
    }
    top.into_iter().collect()
}

/// How many leading directories two `/`-separated paths share.
fn shared_dirs(a: &str, b: &str) -> usize {
    let dir = |p: &str| p.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    let (a, b) = (dir(a), dir(b));
    a.split('/')
        .zip(b.split('/'))
        .take_while(|(x, y)| x == y)
        .filter(|(x, _)| !x.is_empty())
        .count()
}

/// How well a client path matches a server route: `(exact, aligned
/// segments, agreeing literals)`, or `None`.
fn score(abs: bool, client: &[&str], server: &[String]) -> Option<(bool, usize, usize)> {
    let m = client.len().min(server.len());
    let mut lits = 0;
    for i in 0..m {
        let c = client[client.len() - 1 - i];
        let s = server[server.len() - 1 - i].as_str();
        if s == "{}" {
            // A written value fills a parameter (`/users/42`); a word
            // there is more likely a sibling route the tree does not
            // show (`/api/projects` against `/api/{value:int}`).
            if c != "{}" && !c.chars().any(|ch| ch.is_ascii_digit()) {
                return None;
            }
            continue;
        }
        if c == "{}" || c != s {
            return None;
        }
        lits += 1;
    }
    if lits == 0 {
        return None;
    }
    let exact = abs && client.len() == server.len();
    // One segment matches only whole: a shorter client path's base, or a
    // longer one's leading segments, are a mount the tree must write
    // (joined to the route by `served_routes`), never a guess.
    if !exact && m < 2 {
        return None;
    }
    Some((exact, m, lits))
}

pub fn edges(
    graph: &Graph,
    facts: &[FileFacts],
    entries: &[FrameworkEntry],
) -> Vec<CallEdge> {
    let has_client = facts.iter().any(|f| {
        f.view_refs.iter().any(|v| {
            v.kind == CALL_KIND && field(&v.detail, "protocol") == Some(PROTOCOL)
        })
    });
    if !has_client {
        return Vec::new();
    }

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
    let mut declared: BTreeMap<CallableId, &'static str> = BTreeMap::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == METHOD_KIND) {
            if let (Some(id), Some(m)) =
                (innermost(f.file, v.site_byte), method_word(&v.name))
            {
                declared.insert(id, m);
            }
        }
    }
    let mut declared_by_name: DeclaredMethods<'_> = BTreeMap::new();
    for (id, m) in &declared {
        if let Some(n) = graph.callables.get(id) {
            declared_by_name
                .entry((
                    n.qualified_name.as_str(),
                    declared_param_types(&n.signature_hint),
                ))
                .or_default()
                .insert(m);
        }
    }
    let mut routes = served_routes(facts, entries, &declared, &declared_by_name, graph);
    if routes.is_empty() {
        return Vec::new();
    }
    // A declarative client's own method (a Feign interface carrying
    // `@GetMapping`) is no server.
    let mut client_methods = BTreeSet::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == CALL_KIND) {
            if field(&v.detail, "protocol") == Some(PROTOCOL)
                && field(&v.detail, "shape") == Some("decl")
                && let Some(id) = innermost(f.file, v.site_byte)
            {
                client_methods.insert(id);
            }
        }
    }
    routes.retain(|r| !client_methods.contains(&r.target));
    // Index by last segment: a client's literal last segment meets routes
    // ending in it or in a parameter.
    let mut by_last: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, r) in routes.iter().enumerate() {
        if let Some(l) = r.segs.last() {
            by_last.entry(l.as_str()).or_default().push(i);
        }
    }
    let paths: BTreeMap<FileId, String> = facts
        .iter()
        .map(|f| (f.file, f.path.to_string_lossy().replace('\\', "/")))
        .collect();
    let path_of = |file: FileId| paths.get(&file).cloned().unwrap_or_default();
    let entry_lines: BTreeSet<(FileId, u32)> =
        entries.iter().map(|e| (e.file, e.site_line)).collect();

    let resolver = ResolverId::new("channel");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for f in facts {
        for v in f.view_refs.iter().filter(|v| v.kind == CALL_KIND) {
            if field(&v.detail, "protocol") != Some(PROTOCOL) {
                continue;
            }
            if field(&v.detail, "shape") != Some("decl")
                && entry_lines.contains(&(f.file, v.site_line))
            {
                continue;
            }
            let Some((method, path)) = v.name.split_once(' ') else {
                continue;
            };
            let method = (method != "*").then_some(method);
            // Keys are stored normalized; re-normalizing is the identity
            // and guards hand-made refs.
            let Some(path) = client_path(path, false) else {
                continue;
            };
            let here = path_of(f.file);
            let here_dir = here.rsplit_once('/').map_or("", |(d, _)| d);
            // The routes `path` matches best.
            let find = |path: &str| -> Option<(bool, Vec<usize>)> {
                let (abs, segs) = key_segments(path);
                let last = segs.last()?;
                // The path without its format, for the routes that take one.
                let bare = last
                    .rsplit_once('.')
                    .filter(|(stem, ext)| {
                        !stem.is_empty()
                            && HTTP_FORMATS.contains(ext)
                            && !stem.contains('.')
                    })
                    .map(|(stem, _)| {
                        let mut s = segs.clone();
                        *s.last_mut().expect("a last segment") = stem;
                        s
                    });
                let stem = bare.as_ref().and_then(|s| s.last()).filter(|s| **s != "{}");
                let candidates =
                    [Some(last), stem, Some(&"{}").filter(|_| *last != "{}")]
                        .into_iter()
                        .flatten()
                        .filter_map(|l| by_last.get(l))
                        .flatten();
                let mut best: Option<(bool, usize, usize)> = None;
                let mut matched: Vec<usize> = Vec::new();
                for &i in candidates {
                    let r = &routes[i];
                    if let Some(d) = &r.local_dir
                        && *d != here_dir
                        && *d != here
                    {
                        continue;
                    }
                    if let Some((a, b)) = r.local_lines
                        && (f.file != r.registration.0
                            || v.site_line < a
                            || v.site_line > b)
                    {
                        continue;
                    }
                    if let Some(m) = method
                        && !r.methods.is_empty()
                        && !r.methods.contains(&m)
                    {
                        continue;
                    }
                    let segs = bare.as_ref().filter(|_| r.format).unwrap_or(&segs);
                    let Some(sc) = score(abs && !r.open, segs, &r.segs) else {
                        continue;
                    };
                    match best {
                        Some(b) if sc < b => {}
                        Some(b) if sc == b => matched.push(i),
                        _ => {
                            best = Some(sc);
                            matched.clear();
                            matched.push(i);
                        }
                    }
                }
                best.map(|(exact, _, _)| (exact, matched))
            };
            // With the base another file gives it, when a route is served
            // there; a proxy may take the base off before the server.
            let based = field(&v.detail, "based").and_then(find);
            let Some((exact, mut matched)) = based.or_else(|| find(&path)) else {
                continue;
            };
            // A test's own routes, when it registers some that match.
            let own = |i: &usize| {
                let r = &routes[*i];
                r.registration.0 == f.file
                    && r.own_lines
                        .is_some_and(|(a, b)| a <= v.site_line && v.site_line <= b)
            };
            if matched.iter().any(own) {
                matched.retain(own);
            }
            // Copies of one route (versioned controllers, a test's own
            // app): the ones nearest the caller, when nearness tells. A
            // registration is as near as its nearest target, so its
            // middleware is kept with its handler.
            let mut reg_near: BTreeMap<(FileId, u32), usize> = BTreeMap::new();
            for &i in &matched {
                let r = &routes[i];
                let n = graph
                    .callables
                    .get(&r.target)
                    .map_or(0, |c| shared_dirs(&here, &path_of(c.file)));
                let slot = reg_near.entry(r.registration).or_default();
                *slot = (*slot).max(n);
            }
            let best_near = reg_near.values().copied().max().unwrap_or(0);
            matched.retain(|i| reg_near[&routes[*i].registration] == best_near);
            // What is counted is routes, not their targets: a
            // registration entering a middleware factory beside its
            // handler is one route. Several routes of one path are one
            // per method; when a route states none, which one serves is
            // unknown.
            // So are the methods of one class at one path, which its
            // framework tells apart by what the request carries.
            let owner = |r: &Route| {
                graph.callables.get(&r.target).and_then(|c| {
                    let own = c.qualified_name.strip_suffix(c.simple_name.as_str())?;
                    (own.len() > 1 && c.kind == CallableKind::Method).then_some(own)
                })
            };
            let mut registrations: BTreeSet<_> = BTreeSet::new();
            let mut by_registration: BTreeMap<_, BTreeSet<CallableId>> = BTreeMap::new();
            for &i in &matched {
                let r = &routes[i];
                registrations.insert(match (exact, owner(r)) {
                    (false, Some(own)) => (Some((own, &r.segs)), None, &r.methods),
                    _ => (None, Some(r.registration), &r.methods),
                });
                by_registration
                    .entry(r.registration)
                    .or_default()
                    .insert(r.target);
            }
            // Handlers of different registrations: which one answers is
            // not known.
            let answers: BTreeSet<&BTreeSet<CallableId>> =
                by_registration.values().collect();
            let uncertain = (answers.len() > 1).then_some(Uncertainty::Candidates);
            let methodless = matched.iter().any(|&i| routes[i].methods.is_empty());
            if registrations.len() > if exact && !methodless { CAP } else { 1 } {
                continue;
            }
            let handlers: BTreeSet<CallableId> =
                matched.iter().map(|&i| routes[i].target).collect();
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
                        via: Via::Dispatch(PROTOCOL.to_string()),
                        resolver: resolver.clone(),
                        weight: 1,
                        uncertain,
                        removed: false,
                    });
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_module_path_names_the_files_ending_in_it() {
        let paths = [
            "app/users.py",
            "app/users/__init__.py",
            "lib/super_users.py",
            "web/api/index.js",
            "users.py",
        ];
        let facts: Vec<FileFacts> = paths
            .iter()
            .enumerate()
            .map(|(i, p)| FileFacts::new(FileId(i as u64), p.into(), "python"))
            .collect();
        let stems = Stems::of(&facts);
        let named = |m: &str| {
            let mut v: Vec<u64> = stems.named(m).map(|f| f.0).collect();
            v.sort_unstable();
            v
        };
        assert_eq!(named("users"), [0, 1, 4]);
        assert_eq!(named("app/users"), [0, 1]);
        assert_eq!(named("web/api"), [3]);
        assert_eq!(named("api/index"), [3]);
        assert_eq!(named("pp/users"), [] as [u64; 0]);
        assert_eq!(stems.exact("users").count(), 1);
    }

    /// A route's reach is read off its path below the root: a `test/` or
    /// `mock/` directory the tree sits in confines nothing.
    #[test]
    fn test_and_mock_servers_are_read_below_the_root() {
        assert_eq!(
            test_dir("test/proj/api/app.js", "api/app.js", "javascript"),
            None
        );
        assert_eq!(
            test_dir("/x/mock/proj/app.js", "app.js", "javascript"),
            None
        );
        assert_eq!(
            test_dir("p/mock/server.js", "mock/server.js", "javascript"),
            Some("p/mock".to_string())
        );
        assert_eq!(
            test_dir("p/tests/app.test.js", "tests/app.test.js", "javascript"),
            Some("p/tests/app.test.js".to_string())
        );
    }

    fn segs(p: &str) -> Vec<String> {
        server_segments(p).unwrap()
    }

    #[test]
    fn verbs() {
        assert_eq!(verb_method("GetMapping"), Some("GET"));
        assert_eq!(verb_method("HttpPost"), Some("POST"));
        assert_eq!(verb_method("mapdelete"), Some("DELETE"));
        assert_eq!(verb_method("put"), Some("PUT"));
        assert_eq!(verb_method("route"), None);
        assert_eq!(verb_method("RequestMapping"), None);
        assert_eq!(owner_last("app.UserController.show"), "UserController");
        assert_eq!(owner_last("A::B::show"), "B");
    }

    #[test]
    fn scores() {
        let c = |p: &str| {
            let (a, s) = key_segments(p);
            (a, s.into_iter().map(str::to_string).collect::<Vec<_>>())
        };
        let sc = |cp: &str, sp: &str| {
            let (a, s) = c(cp);
            let s: Vec<&str> = s.iter().map(String::as_str).collect();
            score(a, &s, &segs(sp))
        };
        assert_eq!(sc("/users/{}", "/users/:id"), Some((true, 2, 1)));
        assert_eq!(sc("/api/v1/users/{}", "/users/:id"), Some((false, 2, 1)));
        assert_eq!(sc("users/{}", "/api/users/{id}"), Some((false, 2, 1)));
        assert_eq!(sc("/users/{}", "/users/me"), None);
        assert_eq!(sc("/api/users", "/users"), None);
        assert_eq!(sc("/admin/users", "/users"), None);
        assert_eq!(sc("users", "/users"), None);
        assert_eq!(sc("/login", "/login"), Some((true, 1, 1)));
        assert_eq!(server_segments("/{x}/{y}"), None);
        assert_eq!(sc("/a/{}", "/b/{y}"), None);
        assert_eq!(sc("/api/projects", "/api/{v}"), None);
        assert_eq!(sc("/users/42", "/users/:id"), Some((true, 2, 1)));
    }
}
