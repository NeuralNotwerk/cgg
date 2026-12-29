//! Kotlin operators and infix calls: functions called through syntax.
//!
//! `a + b` calls `a.plus(b)`, `useCase(x)` calls `useCase.invoke(x)` when
//! `useCase` is a value, `val p by D()` calls `D.getValue`, `a shows b`
//! calls the infix `a.shows(b)`. The plugin records each such use whose
//! receiver has a name ([`cgg_core::FileFacts::operator_uses`]). Nearly
//! all are arithmetic on numbers, so:
//!
//! 1. [`admit`] keeps the uses some function of the tree could answer and
//!    lends them to the file's references, for type propagation to type
//!    their receivers like any call's;
//! 2. [`withdraw`] takes them back before anything links or counts calls;
//! 3. [`link`] draws an edge where the receiver's type is known and
//!    declares, inherits or is extended with the function. Nothing is
//!    guessed by name, and a use that binds nothing is not a miss.

use std::collections::{HashMap, HashSet};

use cgg_core::graph::{CallEdge, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{FileFacts, RefRecord};

use crate::cross_file::{KotlinExtensions, OverloadFit, enclosing_callable_id};
use crate::kotlin_scope::{Named, Reach};

/// The function an assignment operator falls back to: `a += b` is
/// `a = a.plus(b)` when `a` has no `plusAssign`.
fn unassigned(name: &str) -> Option<&str> {
    name.strip_suffix("Assign")
}

fn has_modifier(sig: &str, wanted: &[&str]) -> bool {
    sig.split_once("fun ")
        .is_some_and(|(m, _)| m.split_whitespace().any(|w| wanted.contains(&w)))
}

/// Whether a signature declares an `operator fun` or an `infix` one.
pub(crate) fn is_operator(sig: &str) -> bool {
    has_modifier(sig, &["operator", "infix"])
}

/// Whether `d` is what `==` calls: an operator by its base's word.
fn is_equals(d: &cgg_core::DefRecord) -> bool {
    d.simple_name == "equals" && has_modifier(&d.signature_hint, &["override"])
}

/// Lend the uses a declared operator or infix function could answer to
/// their file's references.
pub fn admit(all_facts: &mut [FileFacts]) {
    let declared: HashSet<String> = all_facts
        .iter()
        .filter(|f| f.language == "kotlin")
        .flat_map(|f| &f.definitions)
        .filter(|d| {
            (is_operator(&d.signature_hint) || is_equals(d))
                && !d.attributes.iter().any(|a| a.starts_with("derive:"))
        })
        .map(|d| d.simple_name.clone())
        .collect();
    for f in all_facts {
        for r in std::mem::take(&mut f.operator_uses) {
            if declared.contains(&r.name)
                || unassigned(&r.name).is_some_and(|n| declared.contains(n))
            {
                f.references.push(r);
            }
        }
    }
}

/// Take the lent uses back, their receivers typed.
pub fn withdraw(all_facts: &mut [FileFacts]) {
    let lent = |r: &RefRecord| r.context.starts_with(cgg_core::OPERATOR_USE_CONTEXT);
    for f in all_facts.iter_mut().filter(|f| f.language == "kotlin") {
        // `admit` put them last.
        let from = f.references.partition_point(|r| !lent(r));
        f.operator_uses = f.references.split_off(from);
    }
}

/// Draw into `edges` the edges of the uses whose receiver's type answers
/// them. `f(x)` is recorded as a call of `f` too: a certain edge to a
/// function `f` stands instead of the value's `invoke`, and a guessed one
/// falls to it.
pub(crate) fn link(
    graph: &Graph,
    facts: &[FileFacts],
    ext: &KotlinExtensions,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    signatures: &HashMap<CallableId, &str>,
    edges: &mut Vec<CallEdge>,
) {
    if facts.iter().all(|f| f.operator_uses.is_empty()) {
        return;
    }
    let mut out = Vec::new();
    // (caller, site, function called), as a call of the name bound them.
    let site = |e: &CallEdge| {
        let name = graph.callables.get(&e.dst)?.simple_name.as_str();
        Some((e.src, e.site_byte, name))
    };
    let certain: HashSet<(CallableId, u32, &str)> = graph
        .edges
        .iter()
        .chain(edges.iter())
        .filter(|e| e.confidence == Confidence::High)
        .filter_map(site)
        .collect();
    let mut entered: HashSet<(CallableId, u32, &str)> = HashSet::new();
    let mut by_span: HashMap<(FileId, u32, u32), CallableId> = HashMap::new();
    for c in graph.callables.values().filter(|c| c.language == "kotlin") {
        by_span.insert((c.file, c.start_byte, c.end_byte), c.id);
    }
    for f in facts.iter().filter(|f| !f.operator_uses.is_empty()) {
        let mut imports: HashMap<String, Vec<String>> = HashMap::new();
        for i in &f.imports {
            imports
                .entry(i.alias.clone())
                .or_default()
                .push(i.path.clone());
        }
        for r in &f.operator_uses {
            let Some(src) = enclosing_callable_id(&by_span, f, r.site_byte) else {
                continue;
            };
            let value = r
                .context
                .strip_prefix(cgg_core::OPERATOR_USE_CONTEXT)
                .filter(|v| !v.is_empty());
            if value.is_some_and(|v| certain.contains(&(src, r.site_byte, v))) {
                continue;
            }
            let bound = std::iter::once(r.name.as_str())
                .chain(unassigned(&r.name))
                .find_map(|name| {
                    bind(graph, ext, by_simple, signatures, &imports, src, r, name)
                });
            let Some((found, exact)) = bound else {
                continue;
            };
            let exact = exact && !r.weak_receiver_type && found.len() == 1;
            if exact && let Some(v) = value {
                entered.insert((src, r.site_byte, v));
            }
            for dst in found.into_iter().filter(|&d| d != src) {
                out.push(CallEdge {
                    src,
                    dst,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence: if exact {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    },
                    via: Via::Direct,
                    resolver: ResolverId::new("cross-file:operator"),
                    weight: 1,
                    uncertain: if exact {
                        None
                    } else if r.weak_receiver_type {
                        Some(Uncertainty::GuessedType)
                    } else {
                        Some(Uncertainty::Candidates)
                    },
                    removed: false,
                });
            }
        }
    }
    edges.retain(|e| {
        e.confidence == Confidence::High || site(e).is_none_or(|s| !entered.contains(&s))
    });
    edges.extend(out);
}

/// What `name` on the receiver of `r` is, and whether that is certain: a
/// member of its type, or an extension on it in scope.
#[allow(clippy::too_many_arguments)]
fn bind(
    graph: &Graph,
    ext: &KotlinExtensions,
    by_simple: &HashMap<(String, String), Vec<CallableId>>,
    signatures: &HashMap<CallableId, &str>,
    imports: &HashMap<String, Vec<String>>,
    src: CallableId,
    r: &RefRecord,
    name: &str,
) -> Option<(Vec<CallableId>, bool)> {
    let caller = graph.callables.get(&src)?;
    let ty = if r.receiver_hint == "this" {
        ext.scopes.implicit_types(caller).into_iter().next()?
    } else {
        ext.receiver_type(caller, r)
    };
    let fit = OverloadFit::new("kotlin", r.arity, signatures).of(r);
    let open = match &ty {
        Named::Class(c) => {
            match ext.scopes.member_of(c, name, &|v| fit.any_fits(graph, v)) {
                Reach::Declares {
                    members, certain, ..
                } => {
                    let set = crate::dispatch::without_kotlin_actuals(graph, members);
                    let set = crate::cross_file::narrow_by_types(graph, r, set);
                    let set = crate::cross_file::narrow_by_arity(
                        graph, "kotlin", r.arity, set, signatures,
                    );
                    return Some((by_argument(set, r, signatures), certain));
                }
                Reach::Open => true,
                Reach::Closed => false,
            }
        }
        Named::Std(t) if cgg_core::stdlib::kotlin_builtin_operator(t, name) => {
            return None;
        }
        Named::Std(_) | Named::Outside(_) => false,
        Named::Unknown => return None,
    };
    let named = by_simple.get(&("kotlin".to_string(), name.to_string()))?;
    let (found, exact) = ext.on_type(graph, &ty, named, caller.file, imports, &fit)?;
    Some((by_argument(found, r, signatures), exact && !open))
}

/// The one overload declared for exactly the type of the use's literal
/// argument (`dir / "name"` among `div(String)`, `div(Path)`), else all.
fn by_argument(
    set: Vec<CallableId>,
    r: &RefRecord,
    signatures: &HashMap<CallableId, &str>,
) -> Vec<CallableId> {
    let Some(ty) = r.arg_type.as_deref().filter(|_| set.len() > 1) else {
        return set;
    };
    let mut takes = set.iter().copied().filter(|c| {
        let sig = signatures.get(c).copied().unwrap_or_default();
        crate::type_hints::declared_param_types(sig)
            .is_some_and(|p| p.first().is_some_and(|p| p == ty))
    });
    match (takes.next(), takes.next()) {
        (Some(one), None) => vec![one],
        _ => set,
    }
}
