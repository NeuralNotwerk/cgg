//! Handler factories: a registrar argument that is a call
//! (`app.get("/x", makeHandler(db))`) registers whatever the call
//! returns. When the call binds, by the ordinary resolution of its own
//! call site, to exactly one in-tree callable at `high`, and that
//! callable's body returns a function, the route is served by code
//! written inside the factory — so the factory is the route's entry
//! (`EntryShape::HandlerFactory`). Under the closure model a closure's
//! calls belong to the function holding it, so no node is minted for
//! the returned closure.
//!
//! This module joins the two halves: which callable each recorded
//! factory call bound to ([`bound_factories`]), and the framework pass's
//! lookup of the factories that passed the return check
//! ([`FactoryTargets`]). Whether a body returns a function is read off
//! the tree by `cgg_lang::factories`, in the driver, for the few
//! callables [`bound_factories`] names.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::{Confidence, Graph, Via};
use cgg_core::{CallableId, FileFacts, FileId};

/// A call outside every callable (no edge has a source to hang on) and
/// what its resolver bound it to. Recorded by `intra_file` and
/// `cross_file` for every such call they bind, and for a handler factory
/// (the sites [`FileFacts::factory_call_sites`] names) also when an
/// intra-file set could not be narrowed. Read here, for handler
/// factories, and by the dead-code pass, whose top-level roots are the
/// callables a bound call names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TopLevelBinding {
    pub file: FileId,
    pub site_byte: u32,
    pub site_line: u32,
    pub name: String,
    /// Every candidate the resolver kept, in its order. An intra-file
    /// set it could not narrow is recorded too (at `medium`), so a
    /// cross-file reading never overrides the file's own declarations.
    pub targets: Vec<CallableId>,
    pub confidence: Confidence,
    /// The resolver narrowed the call to these targets. False only for a
    /// handler factory's intra-file set it could not narrow, which the
    /// dead-code pass does not read as a call of each.
    pub bound: bool,
    /// The site names exactly its targets, so the dead-code pass credits
    /// nothing else by the name: a bare value at module level naming a
    /// free function of its file (`on_handoff=on_handoff`). A call keeps
    /// the by-name credit too, which stands in for calls of the name the
    /// resolvers leave unbound elsewhere (an OCaml `M.f`, a minified
    /// bundle).
    pub exclusive: bool,
}

/// One handler factory whose call bound to a single callable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundFactory {
    /// The factory record's key in the framework pass: its file, the
    /// first byte of the call, and the callee's name.
    pub file: FileId,
    pub site_byte: u32,
    pub name: String,
    /// The callable the call binds to.
    pub target: CallableId,
}

/// Every handler factory whose call bound to one in-tree callable, keyed
/// as the framework pass reads a factory record: `(file, record site
/// byte, name)`, with the callables the route runs. Those are the
/// factory itself, plus the nested callable it returns by name (`def
/// view(): …; return view`), when its body returns a function written
/// in it; none when it returns anything else (`bindIgnErr(Form{})`
/// returning a library's handler, a path builder returning a string).
/// A factory absent from the map is undecided: its call bound to
/// nothing, to several callables, to a constructor or only by name.
pub type FactoryTargets = HashMap<(FileId, u32, String), Vec<CallableId>>;

/// Merge the intra-file and cross-file top-level bindings: the file's
/// own reading wins, as it does for a call inside a callable.
pub fn merge_top_level(
    intra: Vec<TopLevelBinding>,
    cross: Vec<TopLevelBinding>,
) -> Vec<TopLevelBinding> {
    let seen: HashSet<(FileId, u32, String)> = intra
        .iter()
        .map(|b| (b.file, b.site_byte, b.name.clone()))
        .collect();
    let mut out = intra;
    out.extend(
        cross
            .into_iter()
            .filter(|b| !seen.contains(&(b.file, b.site_byte, b.name.clone()))),
    );
    out
}

/// Each recorded handler factory whose call bound, structurally
/// certain, to exactly one callable of the name it calls: a call inside
/// a callable through the graph's edges at its site, one at top level
/// through `top_level`. A guessed, fanned-out or refused call binds
/// nothing, and neither does a construction (`Handler()` landing on a
/// constructor of another name). In input order.
pub fn bound_factories(
    graph: &Graph,
    facts: &[FileFacts],
    top_level: &[TopLevelBinding],
) -> Vec<BoundFactory> {
    // A call site or factory record: its file, first byte and name.
    type Site<'a> = (FileId, u32, &'a str);
    // The call sites wanted, with the factory each answers for.
    let mut wanted: HashMap<Site, Vec<Site>> = HashMap::new();
    for f in facts {
        for h in &f.handler_factories {
            let Some(i) = f.factory_call_site(h) else {
                continue;
            };
            let call = &f.references[i];
            wanted
                .entry((f.file, call.site_byte, call.name.as_str()))
                .or_default()
                .push((f.file, h.record.site_byte, h.record.name.as_str()));
        }
    }
    if wanted.is_empty() {
        return Vec::new();
    }
    // Every direct edge at a wanted site, by (file, byte, callee name).
    let mut at_site: HashMap<Site, Vec<(CallableId, Confidence)>> = HashMap::new();
    for e in &graph.edges {
        if !matches!(e.via, Via::Direct) {
            continue;
        }
        let (Some(src), Some(dst)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        else {
            continue;
        };
        let key = (src.file, e.site_byte, dst.simple_name.as_str());
        if wanted.contains_key(&key) {
            at_site.entry(key).or_default().push((e.dst, e.confidence));
        }
    }
    let top: HashMap<Site, &TopLevelBinding> = top_level
        .iter()
        .map(|b| ((b.file, b.site_byte, b.name.as_str()), b))
        .collect();

    let mut out = Vec::new();
    for f in facts {
        for h in &f.handler_factories {
            let Some(i) = f.factory_call_site(h) else {
                continue;
            };
            let call = &f.references[i];
            let key = (f.file, call.site_byte, call.name.as_str());
            let target = if let Some(edges) = at_site.get(&key) {
                match edges.as_slice() {
                    [(id, Confidence::High)] => Some(*id),
                    _ => None,
                }
            } else if let Some(b) = top.get(&key) {
                match b.targets.as_slice() {
                    [id] if b.confidence == Confidence::High => Some(*id),
                    _ => None,
                }
            } else {
                None
            };
            // The callee must carry the name the call writes: step 6's
            // `Widget()` → `Widget.__init__` is a construction, and an
            // object is not a function the router calls.
            let Some(target) = target.filter(|t| {
                graph
                    .callables
                    .get(t)
                    .is_some_and(|n| n.simple_name == call.name && !n.synthetic)
            }) else {
                continue;
            };
            out.push(BoundFactory {
                file: f.file,
                site_byte: h.record.site_byte,
                name: h.record.name.clone(),
                target,
            });
        }
    }
    out
}

/// The framework pass's lookup: every bound factory, with the callables
/// `served` names for its target (none when the target returns no
/// function).
pub fn factory_targets(
    bound: &[BoundFactory],
    served: &HashMap<CallableId, Vec<CallableId>>,
) -> FactoryTargets {
    bound
        .iter()
        .map(|b| {
            let targets = served.get(&b.target).cloned().unwrap_or_default();
            ((b.file, b.site_byte, b.name.clone()), targets)
        })
        .collect()
}
