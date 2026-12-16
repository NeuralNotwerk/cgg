//! `--externals`: which in-tree callable each callback hand-off names.
//!
//! `cgg_lang::externals` records every argument of a call that may hand
//! a callable over (`hub.register(on_tick)`, `bus.on('x',
//! handlers.onTick)`, `.layer(from_fn(log_request::log_requests))`) as
//! a [`ExternalUseKind::CallbackArg`]. This pass says which callable each
//! one names, with the resolver's own machinery, and nothing else:
//!
//! * every record is first read as the value reference it is, through
//!   [`crate::value_refs::prune`] — a name a parameter or local in scope
//!   binds, a field or property, a name no callable of the language
//!   carries is data, not a callable, and names nothing;
//! * a bare name the file defines is the file's one callable of that
//!   name (several are not guessed at); a member of the object itself
//!   (`self.m`, `this::m`) is the one callable of that name owned by a
//!   class enclosing the site;
//! * anything else — a name an import binds, a path through a module,
//!   package or type — is bound only where the resolver binds it to
//!   exactly one callable with certainty: the module-scoped lookup
//!   ([`crate::modules::FileModules`]) for Python, JS/TS, Go and Lua, and
//!   for every other language a `high` edge of [`crate::cross_file`],
//!   run over the hand-off records alone.
//!
//! Every fact's references are swapped out for the hand-off records while
//! this runs and restored before it returns; it adds no edge to the graph
//! and writes no audit record.

use std::collections::{HashMap, HashSet};

use cgg_core::externals::ExternalUseKind;
use cgg_core::graph::{CallableKind, CallableNode, Confidence, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, RefRecord};

/// The `form`s `cgg_lang::externals` writes on a hand-off record (kept
/// literal: this crate does not depend on `cgg-lang`).
const FORM_BARE: &str = "callback-argument";
const FORM_OWN: &str = "callback-member";
const FORM_PATH: &str = "callback-path";

/// Languages whose module-scoped lookup [`crate::modules::FileModules`]
/// judges: a hand-off through one of their imports is bound there, at
/// module level as well as inside a function.
const MODULE_LANGS: &[&str] = &["python", "javascript", "typescript", "go", "lua"];

/// Languages whose bare names reach the members of a class enclosing the
/// site (`Register(Go)` inside a C# class names its own `Go`). Elsewhere a
/// method is never named bare (Python, JS/TS, Go, Rust, Lua, PHP strings).
const CLASS_SCOPE_LANGS: &[&str] = &[
    "csharp", "swift", "dart", "scala", "cpp", "kotlin", "solidity",
];

/// What `c`'s qualified name holds before its simple name (`app.main` of
/// `app.main.helper`, `Demo.Svc` of `Demo.Svc.Go`, empty for a bare
/// `onTick`); `None` when the qualified name does not end in it.
fn container(c: &CallableNode) -> Option<&str> {
    let head = c.qualified_name.strip_suffix(c.simple_name.as_str())?;
    if !head.is_empty()
        && !head.ends_with(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
    {
        return None;
    }
    Some(
        head.trim_end_matches(|ch: char| {
            !(ch.is_alphanumeric() || ch == '_' || ch == '>')
        }),
    )
}

/// Whether the qualified name `qn` lies within the scope `scope`.
fn within(qn: &str, scope: &str) -> bool {
    scope.is_empty()
        || qn == scope
        || qn.strip_prefix(scope).is_some_and(|rest| {
            rest.starts_with(|ch: char| !(ch.is_alphanumeric() || ch == '_'))
        })
}

/// Whether a bare name at `site` of this file can name `t`, one of the
/// file's callables, by the language's scoping: a member only from inside
/// its own class, and only where class bodies are scopes; anything else
/// from inside the scope that declares it, or, outside every callable,
/// when no other callable holds it.
fn visible_bare(
    t: &CallableNode,
    site: u32,
    own: &[&CallableNode],
    packages: &[String],
) -> bool {
    let Some(scope) = container(t) else {
        return false;
    };
    let enclosing: Vec<&&CallableNode> = own
        .iter()
        .filter(|c| c.start_byte <= site && site < c.end_byte)
        .collect();
    let member = matches!(
        t.kind,
        CallableKind::Method
            | CallableKind::Constructor
            | CallableKind::Destructor
            | CallableKind::Property
    ) && !packages.iter().any(|p| p == scope);
    if member {
        return CLASS_SCOPE_LANGS.contains(&t.language.as_str())
            && enclosing.iter().any(|e| within(&e.qualified_name, scope));
    }
    if enclosing.is_empty() {
        return !own.iter().any(|c| {
            c.id != t.id
                && c.start_byte <= t.start_byte
                && t.end_byte <= c.end_byte
                && (c.start_byte, c.end_byte) != (t.start_byte, t.end_byte)
        });
    }
    enclosing.iter().any(|e| within(&e.qualified_name, scope))
}

/// The callable each hand-off argument names, keyed by the argument's
/// file and first byte (`ExternalUse::site_byte`).
#[derive(Debug, Default)]
pub struct HandoffBindings {
    by_site: HashMap<(FileId, u32), CallableId>,
}

impl HandoffBindings {
    /// The callable the argument at `byte` of `file` hands over.
    pub fn get(&self, file: FileId, byte: u32) -> Option<CallableId> {
        self.by_site.get(&(file, byte)).copied()
    }

    pub fn len(&self) -> usize {
        self.by_site.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_site.is_empty()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Bare,
    Own,
    Path,
}

/// A hand-off record as the value reference it is.
fn record(
    lang: &str,
    form: Form,
    name: &str,
    qualifier: &str,
    line: u32,
    byte: u32,
) -> RefRecord {
    let receiver_hint = match form {
        Form::Bare => String::new(),
        // Only its being a receiver matters (`value_refs::prune` reads a
        // member of the object itself as no bare name).
        Form::Own => if matches!(lang, "python" | "swift" | "rust") {
            "self"
        } else {
            "this"
        }
        .to_string(),
        Form::Path => qualifier.to_string(),
    };
    RefRecord {
        name: name.to_string(),
        path_receiver: form == Form::Path
            && matches!(lang, "rust" | "cpp")
            && !qualifier.is_empty(),
        receiver_hint,
        site_line: line,
        site_byte: byte,
        value_ref: true,
        ..Default::default()
    }
}

/// Bind every hand-off of the run. Free on a run with none.
pub fn bind(
    graph: &Graph,
    facts: &mut [FileFacts],
    fanout_cap: usize,
    components: &crate::components::ComponentRoots,
) -> HandoffBindings {
    let mut out = HandoffBindings::default();
    let has_any = |f: &FileFacts| {
        f.external_uses
            .iter()
            .any(|u| u.kind == ExternalUseKind::CallbackArg)
    };
    if !facts.iter().any(has_any) {
        return out;
    }
    let _s = cgg_core::profile::span("post::externals::handoffs");
    // Each file's records stand in for its references while this runs.
    let mut saved: Vec<Vec<RefRecord>> = Vec::with_capacity(facts.len());
    let mut forms: HashMap<(FileId, u32), Form> = HashMap::new();
    for f in facts.iter_mut() {
        let lang = f.language.clone();
        let mut synth: Vec<RefRecord> = Vec::new();
        for u in f
            .external_uses
            .iter()
            .filter(|u| u.kind == ExternalUseKind::CallbackArg)
        {
            let form = match u.form.as_str() {
                FORM_BARE => Form::Bare,
                FORM_OWN => Form::Own,
                FORM_PATH => Form::Path,
                _ => continue,
            };
            if forms.insert((f.file, u.site_byte), form).is_some() {
                continue;
            }
            synth.push(record(
                &lang,
                form,
                &u.module,
                &u.alias,
                u.site_line,
                u.site_byte,
            ));
        }
        saved.push(std::mem::replace(&mut f.references, synth));
    }
    // A name a local or parameter binds, a field, a name no callable
    // carries: data, never a callable (the value-reference reading).
    crate::value_refs::prune(facts);

    // The run's callables per file, by span and by simple name.
    let mut by_file: HashMap<FileId, Vec<&cgg_core::graph::CallableNode>> =
        HashMap::new();
    for c in graph.callables.values().filter(|c| !c.synthetic) {
        by_file.entry(c.file).or_default().push(c);
    }
    let callable_names: HashMap<CallableId, &str> = graph
        .callables
        .values()
        .map(|c| (c.id, c.simple_name.as_str()))
        .collect();

    // Same-file readings, and which records go to the resolver.
    let mut cross: HashSet<(FileId, u32)> = HashSet::new();
    for f in facts.iter() {
        let own = by_file.get(&f.file).map(Vec::as_slice).unwrap_or(&[]);
        for r in &f.references {
            let Some(&form) = forms.get(&(f.file, r.site_byte)) else {
                continue;
            };
            let named: Vec<&&cgg_core::graph::CallableNode> =
                own.iter().filter(|c| c.simple_name == r.name).collect();
            match form {
                Form::Own => {
                    // The classes whose bodies hold the site.
                    let owners: HashSet<&str> = own
                        .iter()
                        .filter(|c| {
                            c.start_byte <= r.site_byte && r.site_byte < c.end_byte
                        })
                        .filter_map(|c| crate::names::owner_from_qn(&c.qualified_name))
                        .collect();
                    let hits: Vec<_> = named
                        .iter()
                        .filter(|c| {
                            crate::names::owner_from_qn(&c.qualified_name)
                                .is_some_and(|o| owners.contains(o))
                        })
                        .collect();
                    match hits.as_slice() {
                        [one] => {
                            out.by_site.insert((f.file, r.site_byte), one.id);
                        }
                        // Inherited, perhaps: the resolver's base chain.
                        [] => {
                            cross.insert((f.file, r.site_byte));
                        }
                        _ => {}
                    }
                }
                Form::Bare => {
                    // The file's one callable of that name the site can
                    // see; several are not guessed at, and none leaves the
                    // name to an import.
                    let seen: Vec<_> = named
                        .iter()
                        .filter(|c| visible_bare(c, r.site_byte, own, &f.packages))
                        .collect();
                    match seen.as_slice() {
                        [one] => {
                            out.by_site.insert((f.file, r.site_byte), one.id);
                        }
                        [] => {
                            cross.insert((f.file, r.site_byte));
                        }
                        _ => {}
                    }
                }
                Form::Path => {
                    cross.insert((f.file, r.site_byte));
                }
            }
        }
    }

    if !cross.is_empty() {
        // A hand-off written as a call of its own (PHP `X::m(...)`) was
        // resolved already, as that call: its edge is the reading.
        let mut at_site: HashMap<(FileId, u32), Vec<&cgg_core::graph::CallEdge>> =
            HashMap::new();
        for e in &graph.edges {
            if let Some(src) = graph.callables.get(&e.src)
                && cross.contains(&(src.file, e.site_byte))
            {
                at_site.entry((src.file, e.site_byte)).or_default().push(e);
            }
        }
        let names: HashMap<(FileId, u32), &str> = facts
            .iter()
            .flat_map(|f| {
                f.references
                    .iter()
                    .map(move |r| ((f.file, r.site_byte), r.name.as_str()))
            })
            .collect();
        for (site, edges) in at_site {
            let Some(name) = names.get(&site) else {
                continue;
            };
            let hits: Vec<_> = edges
                .iter()
                .filter(|e| callable_names.get(&e.dst) == Some(name))
                .collect();
            if let [e] = hits.as_slice()
                && e.confidence == Confidence::High
            {
                out.by_site.insert(site, e.dst);
            }
            if !hits.is_empty() {
                cross.remove(&site);
            }
        }
    }

    if !cross.is_empty() {
        // Through a module binding: the module-scoped lookup, wherever
        // the site is.
        let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
        // Sites the module-scoped lookup answered, bound or not.
        let mut decided: HashSet<(FileId, u32)> = HashSet::new();
        if facts
            .iter()
            .any(|f| MODULE_LANGS.contains(&f.language.as_str()))
        {
            let ix = crate::modules::ModuleIndex::build(graph, facts, &vocab);
            for f in facts
                .iter()
                .filter(|f| MODULE_LANGS.contains(&f.language.as_str()))
            {
                if !f
                    .references
                    .iter()
                    .any(|r| cross.contains(&(f.file, r.site_byte)))
                {
                    continue;
                }
                let mods = crate::modules::FileModules::build(&ix, f, &vocab);
                let locals = crate::scope::FileLocals::build(f);
                for r in f.references.iter().filter(|r| {
                    cross.contains(&(f.file, r.site_byte))
                        && forms.get(&(f.file, r.site_byte)) != Some(&Form::Own)
                }) {
                    if locals.shadows_receiver_head(r) {
                        decided.insert((f.file, r.site_byte));
                        continue;
                    }
                    let Some(scoped) =
                        mods.resolve(&ix, &f.language, f.file, r, None, &[], &|_, _| {
                            None
                        })
                    else {
                        // Not through a module binding (a Go function of
                        // the package's other files): the resolver below.
                        continue;
                    };
                    decided.insert((f.file, r.site_byte));
                    if let crate::modules::Scoped::Bound {
                        cids,
                        certain: true,
                    } = scoped
                        && let [one] = cids.as_slice()
                        && callable_names.get(one) == Some(&r.name.as_str())
                    {
                        out.by_site.insert((f.file, r.site_byte), *one);
                    }
                }
            }
        }
        // Every other site — other languages, a member of the object
        // itself (inherited, through the base chain), a name no module
        // binding covers: the cross-file resolver over these records
        // alone, keeping a site it binds to exactly one callable with
        // certainty.
        let mut any = false;
        for f in facts.iter_mut() {
            let file = f.file;
            f.references.retain(|r| {
                cross.contains(&(file, r.site_byte))
                    && !decided.contains(&(file, r.site_byte))
            });
            any |= !f.references.is_empty();
        }
        if any {
            let cf = crate::cross_file::resolve(
                graph, facts, fanout_cap, false, false, components,
            );
            let mut at: HashMap<(FileId, u32), (HashSet<CallableId>, bool)> =
                HashMap::new();
            for e in &cf.edges {
                let Some(src) = graph.callables.get(&e.src) else {
                    continue;
                };
                if !cross.contains(&(src.file, e.site_byte)) {
                    continue;
                }
                let slot = at
                    .entry((src.file, e.site_byte))
                    .or_insert_with(|| (HashSet::new(), true));
                slot.0.insert(e.dst);
                slot.1 &= e.confidence == Confidence::High;
            }
            let names: HashMap<(FileId, u32), &str> = facts
                .iter()
                .flat_map(|f| {
                    f.references
                        .iter()
                        .map(move |r| ((f.file, r.site_byte), r.name.as_str()))
                })
                .collect();
            for (site, (dsts, certain)) in at {
                if !certain || dsts.len() != 1 {
                    continue;
                }
                let Some(&dst) = dsts.iter().next() else {
                    continue;
                };
                let named = names.get(&site);
                if named.is_none() || callable_names.get(&dst) != named {
                    continue;
                }
                // A bare name the resolver read as one of the file's own
                // callables still has to be one the site can see.
                if forms.get(&site) == Some(&Form::Bare)
                    && let Some(t) = graph.callables.get(&dst)
                    && t.file == site.0
                {
                    let packages = facts
                        .iter()
                        .find(|f| f.file == site.0)
                        .map(|f| f.packages.as_slice())
                        .unwrap_or(&[]);
                    let own = by_file.get(&site.0).map(Vec::as_slice).unwrap_or(&[]);
                    if !visible_bare(t, site.1, own, packages) {
                        continue;
                    }
                }
                out.by_site.insert(site, dst);
            }
        }
    }

    for (f, refs) in facts.iter_mut().zip(saved) {
        f.references = refs;
    }
    out
}
