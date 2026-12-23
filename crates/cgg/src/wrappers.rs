//! Registrar wrappers: which files call one, and what each call means.
//!
//! `function addRoute(p, h) { app.get(p, h) }` hands its caller's
//! callback to the registrar. The extractor records the wrapper
//! ([`cgg_lang::REGISTRAR_WRAPPER_KIND`]); [`calls`] finds the files
//! calling one, which the pipeline extracts again with each such call
//! read as a call of the registrar. A wrapper of a wrapper only shows in
//! that second reading, so the pipeline repeats up to [`MAX_DEPTH`] times.

use std::collections::{HashMap, HashSet};

use cgg_core::{DefVariant, FileFacts};
use cgg_lang::{WrapperCalls, WrapperTarget};

/// How many wrappers deep a registration is followed.
pub(crate) const MAX_DEPTH: usize = 3;

/// How many bases up a wrapper method is looked for.
const MAX_BASES: usize = 8;

struct Wrapper<'a> {
    /// The class declaring it; empty for a module-level function.
    owner: &'a str,
    registrar: &'a str,
    /// The defining file, by index.
    file: usize,
    target: WrapperTarget,
}

fn family(lang: &str) -> Option<&'static str> {
    match lang {
        "javascript" | "typescript" => Some("js"),
        "python" => Some("python"),
        "go" => Some("go"),
        _ => None,
    }
}

fn last(path: &str) -> &str {
    path.rsplit(['.', ':']).next().unwrap_or(path)
}

/// Whether `registrar`, written in `f`, constructs a class the tree itself
/// declares (`self.routes.append(Route(method, path, h))` in a framework's
/// own router): a class some framework also has, which `f` does not import
/// from it. Its construction registers nothing.
fn constructs_own_class<'a>(
    classes: &mut Option<HashSet<(&'static str, &'a str)>>,
    facts: &[Option<&'a FileFacts>],
    f: &FileFacts,
    registrar: &str,
) -> bool {
    // Go's exported functions are capitalized as well.
    if f.language == "go"
        || registrar.contains(['.', ':'])
        || !registrar.starts_with(|c: char| c.is_uppercase())
    {
        return false;
    }
    let Some(fam) = family(&f.language) else {
        return false;
    };
    classes
        .get_or_insert_with(|| {
            facts
                .iter()
                .flatten()
                .filter_map(|f| Some((family(&f.language)?, f)))
                .flat_map(|(fam, f)| {
                    f.classes.iter().map(move |c| (fam, last(&c.class_qn)))
                })
                .collect()
        })
        .contains(&(fam, registrar))
        && !cgg_resolve::frameworks::imports_a_framework_with(f, registrar)
}

/// The wrappers one name stands for, by language family.
fn collect<'a>(
    facts: &[Option<&'a FileFacts>],
) -> HashMap<(&'static str, &'a str), Vec<Wrapper<'a>>> {
    let mut out: HashMap<(&'static str, &str), Vec<Wrapper>> = HashMap::new();
    let mut classes: Option<HashSet<(&'static str, &str)>> = None;
    for (i, f) in facts.iter().enumerate() {
        let Some(f) = f else { continue };
        let Some(fam) = family(&f.language) else {
            continue;
        };
        if !f
            .view_refs
            .iter()
            .any(|v| v.kind == cgg_lang::REGISTRAR_WRAPPER_KIND)
        {
            continue;
        }
        let sites: HashMap<(u32, &str), &str> = f
            .view_refs
            .iter()
            .filter(|v| v.kind == cgg_lang::WRAPPER_SITE_KIND)
            .filter_map(|v| {
                Some(((v.site_byte, v.name.as_str()), v.detail.split_once(':')?.1))
            })
            .collect();
        for v in &f.view_refs {
            if v.kind != cgg_lang::REGISTRAR_WRAPPER_KIND {
                continue;
            }
            if !cgg_resolve::frameworks::forwards_to_a_router(f, &v.detail) {
                continue;
            }
            if constructs_own_class(&mut classes, facts, f, &v.detail) {
                continue;
            }
            let (owner, name) = v.name.rsplit_once("::").unwrap_or(("", &v.name));
            // A wrapper of a wrapper registers where the inner one does.
            let site = match sites.get(&(v.site_byte, v.detail.as_str())) {
                Some(site) => (*site).to_string(),
                None => format!("{}:{}", v.site_byte, f.path.display()),
            };
            out.entry((fam, name)).or_default().push(Wrapper {
                owner,
                registrar: &v.detail,
                file: i,
                target: WrapperTarget {
                    registrar: v.detail.clone(),
                    site,
                },
            });
        }
    }
    out
}

/// The one wrapper `candidates` agree on: two that forward to different
/// registrars, or sit in different files, say nothing.
fn agreed<'w, 'a: 'w>(
    mut candidates: impl Iterator<Item = &'w Wrapper<'a>>,
) -> Option<&'w Wrapper<'a>> {
    let first = candidates.next()?;
    candidates
        .all(|w| w.registrar == first.registrar && w.file == first.file)
        .then_some(first)
}

/// Whether file `i` can name what file `at` defines: its own file, its
/// directory (a Go package), or an import of a module path naming the
/// defining file's stem (its directory, for an `index`/`__init__`).
fn reachable(facts: &[Option<&FileFacts>], i: usize, at: usize) -> bool {
    let (Some(f), Some(def)) = (facts[i], facts[at]) else {
        return false;
    };
    if at == i || (f.language == "go" && def.path.parent() == f.path.parent()) {
        return true;
    }
    let stem = def.path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let wanted = if matches!(stem, "index" | "__init__") {
        def.path
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("")
    } else {
        stem
    };
    !wanted.is_empty()
        && f.imports.iter().any(|imp| {
            imp.path
                .trim_matches(|c| c == '"' || c == '\'')
                .split(['/', '.', '\\'])
                .any(|seg| seg == wanted)
        })
}

/// One file's receivers, indexed once: a file may hold thousands of calls
/// of one wrapper.
struct Receivers<'a> {
    /// (start, end, furthest end so far, owner, receiver variable) of
    /// each method, by start.
    methods: Vec<(u32, u32, u32, &'a str, &'a str)>,
    /// Name to its (span start, span end, type) declarations.
    types: HashMap<&'a str, Vec<(u32, u32, &'a str)>>,
}

impl<'a> Receivers<'a> {
    fn of(f: &'a FileFacts) -> Self {
        let mut methods: Vec<_> = f
            .definitions
            .iter()
            .filter(|d| {
                !matches!(
                    d.variant,
                    DefVariant::FreeFunction
                        | DefVariant::AsyncFunction
                        | DefVariant::NamedClosure
                )
            })
            .filter_map(|d| {
                let head = d
                    .qualified_name
                    .strip_suffix(d.simple_name.as_str())?
                    .trim_end_matches(['.', ':']);
                // Go names its own receiver: `func (s *Server) routes()`.
                let var = d
                    .signature_hint
                    .trim_start()
                    .strip_prefix("func")
                    .and_then(|s| s.trim_start().strip_prefix('('))
                    .and_then(|s| s.split([' ', ')']).next())
                    .unwrap_or("");
                Some((d.start_byte, d.end_byte, 0, last(head), var))
            })
            .collect();
        methods.sort_by_key(|m| (m.0, std::cmp::Reverse(m.1)));
        let mut furthest = 0;
        for m in &mut methods {
            furthest = furthest.max(m.1);
            m.2 = furthest;
        }
        let mut types: HashMap<&str, Vec<(u32, u32, &str)>> = HashMap::new();
        for t in &f.scoped_types {
            types.entry(&t.name).or_default().push((
                t.start_byte,
                t.end_byte,
                &t.type_name,
            ));
        }
        for t in &f.local_types {
            types.entry(&t.var_name).or_default().push((
                t.scope_byte,
                u32::MAX,
                &t.type_name,
            ));
        }
        for spans in types.values_mut() {
            spans.sort_unstable();
        }
        Self { methods, types }
    }

    fn enclosing_method(&self, at: u32) -> Option<(&'a str, &'a str)> {
        let end = self.methods.partition_point(|m| m.0 <= at);
        self.methods[..end]
            .iter()
            .rev()
            .take_while(|m| m.2 > at)
            .find(|m| at < m.1)
            .map(|m| (m.3, m.4))
    }

    /// The class a call written through `receiver` at `at` is made on:
    /// the enclosing one for `this`/`self`/Go's own receiver, else the
    /// type the variable or field was declared or built with.
    fn class_at(&self, receiver: &str, at: u32) -> Option<&'a str> {
        if receiver.is_empty() {
            return None;
        }
        if let Some(spans) = self.types.get(receiver) {
            let end = spans.partition_point(|s| s.0 <= at);
            if let Some(s) = spans[..end].iter().rev().find(|s| at < s.1) {
                let ty = s.2.trim_start_matches(['*', '&']).trim();
                return Some(last(ty)).filter(|t| !t.is_empty());
            }
        }
        let (owner, var) = self.enclosing_method(at)?;
        (matches!(receiver, "this" | "self" | "cls") || receiver == var).then_some(owner)
    }
}

/// The files that call an in-tree registrar wrapper, by index into
/// `facts`, each with the calls that are one.
///
/// A module-level function counts by name, in the files that can reach it
/// ([`reachable`]). A method counts call by call, where the receiver's
/// class is known to be its owner or to derive from it. Wrappers that
/// share a name and disagree count for neither ([`agreed`]).
pub(crate) fn calls(facts: &[Option<&FileFacts>]) -> Vec<(usize, WrapperCalls)> {
    let wrappers = collect(facts);
    if wrappers.is_empty() {
        return Vec::new();
    }
    let mut bases: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    if wrappers.values().flatten().any(|w| !w.owner.is_empty()) {
        for f in facts.iter().flatten() {
            let Some(fam) = family(&f.language) else {
                continue;
            };
            let of_methods = f.definitions.iter().filter_map(|d| {
                let (head, _) = d.qualified_name.rsplit_once(['.', ':'])?;
                Some((head.trim_end_matches(':'), &d.base_types))
            });
            for (class, declared) in f
                .classes
                .iter()
                .map(|c| (c.class_qn.as_str(), &c.base_types))
                .chain(of_methods)
            {
                if declared.is_empty() {
                    continue;
                }
                let list = bases.entry((fam, last(class))).or_default();
                for b in declared {
                    let b = last(b.split(['<', '[', '(']).next().unwrap_or(b).trim());
                    if !b.is_empty() && !list.contains(&b) {
                        list.push(b);
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    for (i, f) in facts.iter().enumerate() {
        let Some(f) = f else { continue };
        let Some(fam) = family(&f.language) else {
            continue;
        };
        let mut mine = WrapperCalls::default();
        let mut receivers: Option<Receivers> = None;
        let mut functions: HashMap<&str, bool> = HashMap::new();
        for r in &f.references {
            if r.receiver_hint == cgg_core::VALUE_REF_HINT
                || r.receiver_hint == cgg_core::STRING_REF_HINT
            {
                continue;
            }
            let Some(named) = wrappers.get(&(fam, r.name.as_str())) else {
                continue;
            };
            functions.entry(&r.name).or_insert_with(|| {
                let free = || named.iter().filter(|w| w.owner.is_empty());
                let own = agreed(free().filter(|w| w.file == i));
                let w = if free().any(|w| w.file == i) {
                    own
                } else {
                    agreed(free().filter(|w| reachable(facts, i, w.file)))
                };
                if let Some(w) = w {
                    mine.by_name.insert(r.name.clone(), w.target.clone());
                }
                w.is_some()
            });
            if named.iter().all(|w| w.owner.is_empty()) {
                continue;
            }
            let receivers = receivers.get_or_insert_with(|| Receivers::of(f));
            let Some(class) = receivers.class_at(r.receiver_hint.trim(), r.site_byte)
            else {
                continue;
            };
            let mut chain = vec![class];
            let mut at = 0;
            let found = loop {
                let Some(&c) = chain.get(at) else {
                    break None;
                };
                let of = || named.iter().filter(|w| w.owner == c);
                if of().next().is_some() {
                    let near = |w: &&Wrapper| reachable(facts, i, w.file);
                    break if of().any(|w| near(&w)) {
                        agreed(of().filter(near))
                    } else {
                        agreed(of())
                    };
                }
                if at < MAX_BASES {
                    for b in bases.get(&(fam, c)).into_iter().flatten() {
                        if !chain.contains(b) {
                            chain.push(b);
                        }
                    }
                }
                at += 1;
            };
            if let Some(w) = found {
                mine.by_site
                    .insert((r.site_byte, r.name.clone()), w.target.clone());
            }
        }
        if !mine.is_empty() {
            out.push((i, mine));
        }
    }
    out
}
