//! Entries of Go types.
//!
//! Go writes no base list: a controller embeds the framework's type
//! (`type UserController struct { web.Controller }`), a gRPC service the
//! generated `UnimplementedGreeterServer`. A rule's `base_types` are
//! matched against what a method's receiver type embeds, at any depth and
//! through the tree's own types. An interface is satisfied without a word:
//! a rule's `interfaces` list the methods one asks for, and a type whose
//! method set covers them all is entered through them. A function may also
//! be handed over in a struct field (`cobra.Command{RunE: run}`), which a
//! rule's `fields` name.

use std::collections::{HashMap, HashSet};

use cgg_core::frameworks::{
    EntryShape, FrameworkEntry, FrameworkRule, TrustKind, interface_methods,
};
use cgg_core::graph::{CallableKind, CallableNode, Graph};
use cgg_core::{FieldValue, FileFacts, ids::FileId};

use super::{
    Detection, base_type_matches, callable_matches_methods, file_in_rule_paths,
    import_matches, matched_only_with_arguments, tool_owner_route,
};
use crate::go_fields::{Embedded, GoTypes};
use crate::go_iface::{GoMethodSets, dir_of};

/// What each Go method's receiver type embeds.
pub(super) struct GoEmbeds {
    chains: Vec<Vec<Embedded>>,
    of_method: HashMap<(FileId, u32), usize>,
}

impl GoEmbeds {
    pub(super) fn build(facts: &[FileFacts]) -> Self {
        let (chains, of_method) = GoTypes::build(facts).embedded_by_method();
        Self { chains, of_method }
    }
}

/// A method the framework can call: a declared one, by an exported name.
fn callable_from_outside(node: &CallableNode) -> bool {
    node.language == "go"
        && !node.synthetic
        && node.simple_name.starts_with(char::is_uppercase)
        && !node.attributes.iter().any(|a| a == "abstract")
}

fn entry(rule: &FrameworkRule, node: &CallableNode, evidence: String) -> FrameworkEntry {
    FrameworkEntry {
        framework: rule.id.clone(),
        kind: rule.kind,
        shape: EntryShape::BaseType,
        route: if rule.kind == TrustKind::Tool {
            tool_owner_route(&node.qualified_name)
        } else {
            String::new()
        },
        target: node.id,
        target_name: node.qualified_name.clone(),
        evidence,
        file: node.file,
        site_line: node.start_line,
        node: rule.node,
    }
}

/// The exported methods, those `methods` names or all, of every type
/// embedding one of the rule's `base_types`. A plain name
/// (`Controller`) is the type of a package the rule's `detect` names; a
/// pattern (`Unimplemented*Server`) also takes generated code, in a file
/// carrying the rule's evidence.
pub(super) fn match_embeds(
    graph: &Graph,
    embeds: &GoEmbeds,
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.language != "go" || rule.base_types.is_empty() {
        return;
    }
    let named = |e: &Embedded| {
        let written = e.path.rsplit('/').next().unwrap_or(&e.path);
        rule.base_types.iter().any(|w| {
            base_type_matches(std::slice::from_ref(w), written)
                && (rule.detect.is_empty()
                    || rule.detect.iter().any(|p| import_matches(&e.path, p))
                    || w.contains('*')
                        && evidence.file_carries(&rule.id, &rule.language, e.file))
        })
    };
    let hits: Vec<Option<&Embedded>> = embeds
        .chains
        .iter()
        .map(|c| c.iter().find(|e| named(e)))
        .collect();
    for node in graph.callables.values() {
        if !callable_from_outside(node) {
            continue;
        }
        let Some(hit) = embeds
            .of_method
            .get(&(node.file, node.start_byte))
            .and_then(|i| hits[*i])
        else {
            continue;
        };
        if !(rule.methods.is_empty() || callable_matches_methods(rule, node))
            || matched_only_with_arguments(rule, node)
            || !file_in_rule_paths(graph, rule, node.file)
        {
            continue;
        }
        let written = hit.path.rsplit('/').next().unwrap_or(&hit.path);
        out.push(entry(rule, node, format!("embeds `{written}`")));
    }
}

/// The methods of each of the rule's `interfaces` in every type whose
/// method set covers it, promoted ones included, declared in a package
/// where some file carries the rule's evidence: having the methods is no
/// proof the framework is handed the type.
pub(super) fn match_interfaces(
    graph: &Graph,
    sets: &GoMethodSets,
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.language != "go" || rule.interfaces.is_empty() {
        return;
    }
    let dirs: HashSet<String> = graph
        .files
        .values()
        .filter(|f| evidence.file_carries(&rule.id, &rule.language, f.id))
        .map(|f| dir_of(std::path::Path::new(&*f.path_in_tree())))
        .collect();
    let mut entered = HashSet::new();
    for spec in &rule.interfaces {
        let Some(methods) = interface_methods(spec) else {
            continue;
        };
        for (dir, ids) in sets.covering(&methods) {
            if !dirs.contains(dir) {
                continue;
            }
            for id in ids {
                let Some(node) = graph.callables.get(&id) else {
                    continue;
                };
                if !callable_from_outside(node)
                    || !file_in_rule_paths(graph, rule, node.file)
                    || !entered.insert(id)
                {
                    continue;
                }
                let names: Vec<&str> = methods.iter().map(|(n, _)| *n).collect();
                out.push(entry(
                    rule,
                    node,
                    format!("its type has `{}`", names.join("`, `")),
                ));
            }
        }
    }
}

/// The functions written into the rule's `fields`: `Command.RunE` of a
/// package the rule's `detect` names.
pub(super) fn match_fields(
    graph: &Graph,
    facts: &[FileFacts],
    rule: &FrameworkRule,
    out: &mut Vec<FrameworkEntry>,
) {
    if rule.language != "go" || rule.fields.is_empty() {
        return;
    }
    let mut handed: HashMap<(FileId, u32), Vec<(FileId, &FieldValue)>> = HashMap::new();
    for f in facts {
        for v in &f.field_values {
            let Some((_, ty)) = v.owner.rsplit_once('.') else {
                continue;
            };
            let listed = rule.fields.iter().any(|w| {
                w.rsplit_once('.')
                    .is_some_and(|(t, n)| n == v.field && (ty.is_empty() || t == ty))
            });
            if listed && rule.detect.iter().any(|p| import_matches(&v.owner, p)) {
                for at in &v.targets {
                    handed.entry(*at).or_default().push((f.file, v));
                }
            }
        }
    }
    if handed.is_empty() {
        return;
    }
    let callables = graph.callables.values();
    for node in callables.filter(|c| !c.synthetic || c.kind == CallableKind::Closure) {
        let Some(sites) = handed.get(&(node.file, node.start_byte)) else {
            continue;
        };
        if !file_in_rule_paths(graph, rule, node.file) {
            continue;
        }
        for (file, v) in sites {
            let package = v.owner.rsplit('/').next().unwrap_or(&v.owner);
            let package = package.trim_end_matches('.');
            out.push(FrameworkEntry {
                // Written in place.
                shape: if v.through.is_empty() && v.site_byte == node.start_byte {
                    EntryShape::Closure
                } else {
                    EntryShape::Registrar
                },
                file: *file,
                site_line: v.site_line,
                ..entry(rule, node, format!("`{package}` field `{}`", v.field))
            });
        }
    }
}
