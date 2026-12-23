//! Routes a registration names through a constant of another file:
//! `r.GET(routes.Users, h)`, `app.get(USERS, h)` with `USERS` imported;
//! the prefix a mount is written with (`app.use(API + "/x", r)`); and the
//! base of a JS/TS client's URL (`` fetch(`${API}/users`) ``).
//!
//! The extractor reads one file, so it records the constant's name at the
//! call ([`cgg_lang::ROUTE_CONSTANT_KIND`]); [`settle`] finds the files
//! that name can mean, reads the constant there and routes the call's
//! references with it. Nothing is guessed: files that disagree on the
//! value, or a value that is no URL path, leave the call route-less.

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, RefRecord};

/// The most files one constant is looked for in: a Go package of more
/// spells its routes some other way.
const MAX_CANDIDATES: usize = 256;

/// Files by language family, then by last module segment.
type ByLast<'a> = HashMap<&'a str, HashMap<&'a str, Vec<usize>>>;

/// Where a name is declared, as far as its spelling and imports say.
#[derive(Default)]
struct Home {
    /// Module path segments to try, best first; empty for a Go name of
    /// the file's own package.
    modules: Vec<Vec<String>>,
    /// The object, class or enum the constant is a member of, if any.
    owner: Option<String>,
    name: String,
}

fn family(lang: &str) -> &str {
    match lang {
        "typescript" => "javascript",
        "kotlin" => "java",
        l => l,
    }
}

/// `UserRoutes`, `user_routes` and `user-routes` name one module.
fn fold(seg: &str) -> String {
    seg.chars()
        .filter(|c| !matches!(c, '_' | '-'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn segments(path: &str) -> Vec<String> {
    let mut segs: Vec<&str> = path
        .trim_matches(|c| matches!(c, '"' | '\''))
        .split(['/', '\\', ':', '.'])
        .map(str::trim)
        .filter(|s| {
            !s.is_empty() && !matches!(*s, "crate" | "self" | "super" | "@" | "~")
        })
        .collect();
    // `./routes.js`; Go's `x/routes/v2` is package `routes`.
    if segs.len() > 1
        && let Some(last) = segs.last()
        && (matches!(*last, "js" | "ts" | "mjs" | "cjs" | "jsx" | "tsx")
            || last
                .strip_prefix('v')
                .is_some_and(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())))
    {
        segs.pop();
    }
    segs.into_iter().map(fold).collect()
}

/// The module path of a file: its directories and stem; the directory
/// alone for a Go file (a package) and an `index`/`__init__`/`mod` file.
fn module_of(f: &FileFacts) -> Vec<String> {
    let path = f.path.with_extension("");
    let mut segs: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => s.to_str().map(fold),
            _ => None,
        })
        .collect();
    let stem = f.path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if f.language == "go" || matches!(stem, "index" | "__init__" | "mod") {
        segs.pop();
    }
    segs
}

/// Where the constant written `text` in `f` is declared.
fn home(f: &FileFacts, text: &str) -> Option<Home> {
    let mut parts: Vec<&str> = text.split(['.', ':']).filter(|s| !s.is_empty()).collect();
    let name = parts.pop()?.to_string();
    let head = parts.first().copied().unwrap_or(&name);
    let member = |orig: Option<&str>| -> Option<String> {
        match (parts.len(), orig) {
            (0, _) => None,
            (1, orig) => orig.map(str::to_string),
            (_, _) => parts.last().map(|p| (*p).to_string()),
        }
    };
    if f.language == "go" {
        if parts.is_empty() {
            return Some(Home {
                name,
                ..Home::default()
            });
        }
        let imp = f.imports.iter().find(|i| {
            i.kind == "import"
                && (i.alias == head
                    || (i.alias.is_empty()
                        && segments(&i.path).last() == Some(&fold(head))))
        })?;
        return Some(Home {
            modules: vec![segments(&imp.path)],
            owner: None,
            name,
        });
    }
    for i in &f.imports {
        if matches!(i.kind.as_str(), "package" | "package-root" | "crate-root") {
            continue;
        }
        let segs = segments(&i.path);
        // `USERS, ROUTES as R`: the binding of the head, and what the
        // module calls it.
        let bound = i.alias.split(',').find_map(|a| {
            let a = a.trim();
            let (orig, local) = a.rsplit_once(" as ").unwrap_or((a, a));
            (local.trim() == head).then(|| orig.trim())
        });
        if let Some(orig) = bound {
            // `from app import paths` binds the module `app.paths`; `import
            // * as P` and `mod paths` the module itself.
            if i.kind != "from-import" {
                let own = segs.last() == Some(&fold(&name)) && parts.is_empty();
                let mut module = segs;
                if own {
                    module.pop();
                }
                return Some(Home {
                    modules: vec![module],
                    owner: member(None),
                    name,
                });
            }
            let mut inner = segs.clone();
            inner.push(fold(orig));
            return Some(Home {
                modules: if parts.is_empty() {
                    vec![segs]
                } else {
                    vec![inner, segs]
                },
                owner: member(Some(orig)),
                name: if parts.is_empty() {
                    orig.to_string()
                } else {
                    name
                },
            });
        }
        // `use App\Paths`, `import com.x.Paths`, `use crate::paths::USERS`.
        if i.alias.is_empty() && segs.last() == Some(&fold(head)) {
            let mut module = segs;
            if parts.is_empty() {
                module.pop();
            }
            return Some(Home {
                modules: vec![module],
                owner: member(None),
                name,
            });
        }
    }
    // A class or module of the same package or crate needs no import.
    if parts.is_empty() || matches!(family(&f.language), "javascript" | "python") {
        return None;
    }
    Some(Home {
        modules: vec![parts.iter().map(|p| fold(p)).collect()],
        owner: None,
        name,
    })
}

/// The constant a mount's prefix starts at and what is written after it,
/// when this file does not declare the constant.
fn mount_constant(v: &cgg_core::facts::ViewRef) -> Option<(&str, &str)> {
    if v.kind != cgg_lang::http::MOUNT_KIND {
        return None;
    }
    let of = |key: &str| v.detail.lines().find_map(|l| l.strip_prefix(key));
    Some((of("constant=")?, of("tail=").unwrap_or("")))
}

/// The constant a JS/TS client request's URL starts at, and the path after
/// it, when this file gives the constant no value.
fn client_base(f: &FileFacts, v: &cgg_core::facts::ViewRef) -> Option<(String, String)> {
    if v.kind != cgg_lang::channels::CALL_KIND || family(&f.language) != "javascript" {
        return None;
    }
    let name = v
        .detail
        .lines()
        .find_map(|l| l.strip_prefix(cgg_lang::http::BASE_FIELD))?;
    let (_, path) = v.name.split_once(' ')?;
    Some((name.to_string(), path.to_string()))
}

/// Route every registration, and place every mount, that names a constant
/// of another file.
///
/// Costs nothing where no call does. Each candidate file is read once and
/// each constant looked up once per file, whatever number of calls name it.
pub(crate) fn settle(facts: &mut [&mut FileFacts]) {
    if !facts.iter().any(|f| {
        f.view_refs.iter().any(|v| {
            v.kind == cgg_lang::ROUTE_CONSTANT_KIND
                || mount_constant(v).is_some()
                || client_base(f, v).is_some()
        })
    }) {
        return;
    }
    // Files by family and last module segment, each with its whole path.
    let modules: Vec<Vec<String>> = facts.iter().map(|f| module_of(f)).collect();
    let mut by_last: ByLast = HashMap::new();
    for (i, f) in facts.iter().enumerate() {
        if let Some(last) = modules[i].last() {
            by_last
                .entry(family(&f.language))
                .or_default()
                .entry(last)
                .or_default()
                .push(i);
        }
    }
    let mut texts: HashMap<usize, Option<String>> = HashMap::new();
    type Read = fn(&str, Option<&str>, &str) -> Option<String>;
    let mut memo: HashMap<(usize, Option<String>, String, bool), Option<String>> =
        HashMap::new();
    // The value of the constant `name` as file `i` means it: a route, or
    // the `base` of a client's URL.
    let mut read = |i: usize, f: &FileFacts, name: &str, base: bool| -> Option<String> {
        let read: Read = if base {
            cgg_lang::base_constant_in
        } else {
            cgg_lang::route_constant_in
        };
        let home = home(f, name)?;
        let mut value: Option<String> = None;
        for at in candidates(f, i, &home, &modules, &by_last) {
            let key = (at, home.owner.clone(), home.name.clone(), base);
            let here = memo.entry(key).or_insert_with(|| {
                let text = texts.entry(at).or_insert_with(|| {
                    let bytes = std::fs::read(&facts[at].path).ok()?;
                    (cgg_lang::longest_line_bytes(&bytes)
                        <= cgg_lang::MINIFIED_LINE_BYTES)
                        .then(|| String::from_utf8(bytes).ok())
                        .flatten()
                });
                read(text.as_deref()?, home.owner.as_deref(), &home.name)
            });
            if let Some(here) = here {
                if value.as_ref().is_some_and(|v| v != here) {
                    return None;
                }
                value = Some(here.clone());
            }
        }
        value
    };
    let mut routes: Vec<(usize, Vec<Call>)> = Vec::new();
    // `(file, view ref, path)` of each mount whose prefix is now known.
    let mut mounts: Vec<(usize, usize, String)> = Vec::new();
    // `(file, view ref, path)` of each request whose base is now known.
    let mut requests: Vec<(usize, usize, String)> = Vec::new();
    for (i, f) in facts.iter().enumerate() {
        let mut calls = Vec::new();
        let mut known: HashMap<&str, Option<String>> = HashMap::new();
        let mut bases: HashMap<String, Option<String>> = HashMap::new();
        for (at, v) in f.view_refs.iter().enumerate() {
            if let Some((name, tail)) = mount_constant(v) {
                if let Some(value) =
                    known.entry(name).or_insert_with(|| read(i, f, name, false))
                {
                    mounts.push((i, at, format!("{value}{tail}")));
                }
                continue;
            }
            if let Some((name, path)) = client_base(f, v) {
                let base = bases
                    .entry(name)
                    .or_insert_with_key(|name| read(i, f, name, true));
                if let Some(p) = base
                    .as_ref()
                    .and_then(|b| cgg_lang::http::based_path(b, &path))
                {
                    requests.push((i, at, p));
                }
                continue;
            }
            if v.kind != cgg_lang::ROUTE_CONSTANT_KIND {
                continue;
            }
            let mut parts = v.detail.splitn(3, '\n');
            let (Some(Ok(end)), Some(context), Some(own)) = (
                parts.next().map(str::parse::<u32>),
                parts.next(),
                parts.next(),
            ) else {
                continue;
            };
            let value = if own.is_empty() {
                known
                    .entry(v.name.as_str())
                    .or_insert_with(|| read(i, f, &v.name, false))
                    .clone()
            } else {
                Some(own.to_string())
            };
            calls.push(Call {
                start: v.site_byte,
                end,
                context: context.to_string(),
                route: value,
            });
        }
        if calls.iter().any(|c| c.route.is_some()) {
            calls.sort_by_key(|c| (c.start, std::cmp::Reverse(c.end)));
            routes.push((i, calls));
        }
    }
    for (i, at, path) in mounts {
        let v = &mut facts[i].view_refs[at];
        v.name = path.replace("//", "/");
        let known: Vec<&str> = v
            .detail
            .lines()
            .filter(|l| {
                !["open=", "computed=", "constant=", "tail="]
                    .iter()
                    .any(|k| l.starts_with(k))
            })
            .collect();
        v.detail = known.join("\n");
    }
    for (i, at, path) in requests {
        let detail = &mut facts[i].view_refs[at].detail;
        detail.push_str(&format!("\n{}{path}", cgg_lang::http::BASED_FIELD));
    }
    for (i, calls) in routes {
        let f = &mut *facts[i];
        for r in f
            .references
            .iter_mut()
            .chain(f.handler_factories.iter_mut().map(|h| &mut h.record))
        {
            if let Some(route) = route_at(&calls, r) {
                r.route = route;
            }
        }
    }
}

/// A registrar call whose route is a constant.
struct Call {
    start: u32,
    end: u32,
    context: String,
    route: Option<String>,
}

/// How many calls before a reference [`route_at`] tries: registrations
/// nest a few deep at most.
const MAX_CALL_SCAN: usize = 16;

/// The route of the innermost of `calls` that hands over `r`.
fn route_at(calls: &[Call], r: &RefRecord) -> Option<String> {
    if !r.route.is_empty() || r.context.is_empty() {
        return None;
    }
    let last = calls.partition_point(|c| c.start <= r.site_byte);
    calls[..last]
        .iter()
        .rev()
        .take(MAX_CALL_SCAN)
        .find(|c| r.site_byte < c.end && c.context == r.context)?
        .route
        .clone()
}

/// The files that may declare what `home` describes, by index.
fn candidates(
    f: &FileFacts,
    i: usize,
    home: &Home,
    modules: &[Vec<String>],
    by_last: &ByLast,
) -> Vec<usize> {
    let of = |last: &str| {
        by_last
            .get(family(&f.language))
            .and_then(|m| m.get(last))
            .map_or(&[][..], Vec::as_slice)
    };
    if home.modules.is_empty() {
        // Go: the package is the directory.
        let Some(last) = modules[i].last() else {
            return Vec::new();
        };
        let mine: Vec<usize> = of(last)
            .iter()
            .copied()
            .filter(|j| *j != i && modules[*j] == modules[i])
            .collect();
        return if mine.len() <= MAX_CANDIDATES {
            mine
        } else {
            Vec::new()
        };
    }
    for module in &home.modules {
        let Some(last) = module.last() else { continue };
        let shared = |j: usize| {
            modules[j]
                .iter()
                .rev()
                .zip(module.iter().rev())
                .take_while(|(a, b)| a == b)
                .count()
        };
        let near = |j: usize| {
            modules[j]
                .iter()
                .zip(&modules[i])
                .take_while(|(a, b)| a == b)
                .count()
        };
        // The closest match of the written path, then the nearest file.
        let Some(best) = of(last).iter().map(|j| (shared(*j), near(*j))).max() else {
            continue;
        };
        let mine: Vec<usize> = of(last)
            .iter()
            .copied()
            .filter(|j| (shared(*j), near(*j)) == best)
            .collect();
        // Several directories equally near name several modules.
        let dirs: HashSet<&[String]> = mine.iter().map(|j| &modules[*j][..]).collect();
        if dirs.len() == 1 && mine.len() <= MAX_CANDIDATES {
            return mine;
        }
        return Vec::new();
    }
    Vec::new()
}
