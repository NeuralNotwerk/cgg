//! Cypress custom commands: `cy.login()` (or `cy.get(s).login()`, chained
//! off the global) runs the function a `Cypress.Commands.add("login", f)`
//! of the run registers, or the wrapper an `overwrite("login", …)` puts
//! around it. The JS/TS plugin records each literal registration as a
//! `cypress-command` view ref (`cgg_lang::plugins::javascript::
//! CYPRESS_COMMAND_KIND`) naming its handler; this pass links each call to
//! the handlers registered under its name that are in effect where it is
//! (its own spec file's, else the support files' of the nearest Cypress
//! project), up to [`CAP`], as
//! `Via::Dispatch("cypress-command")` at `medium`: the name is a string
//! key, and which support files a spec loads is configuration cgg does
//! not read. The call never reaches a same-named method by name
//! (`cgg_resolve::heads` makes it Cypress's), so a page object's `login`
//! is no longer its target.

use std::collections::{BTreeMap, BTreeSet};

use cgg_core::FileFacts;
use cgg_core::graph::{CallEdge, CallableKind, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::plugins::javascript::CYPRESS_COMMAND_KIND;

/// More handlers of one command than this links none: the name is then
/// no key to one function.
const CAP: usize = 5;

fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

/// The leading identifier of a receiver as written (`cy` of
/// `cy.get(s)`).
fn receiver_head(receiver: &str) -> &str {
    let end = receiver
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '$'))
        .map_or(receiver.len(), |(i, _)| i);
    &receiver[..end]
}

/// Whether `f` imports `name` from a package rather than a file of the
/// tree (`import { mount } from "cypress/react"`): the handler is then the
/// library's, whatever the tree defines under that name.
fn imports_from_a_package(f: &FileFacts, name: &str) -> bool {
    f.imports.iter().any(|i| {
        let spec = i.path.trim().trim_matches(|c| c == '"' || c == '\'');
        !spec.starts_with(['.', '/'])
            && i.alias.split(',').any(|item| {
                let item = item.trim();
                item.rsplit(" as ").next().unwrap_or(item).trim() == name
            })
    })
}

/// A spec file by its name (`login.cy.ts`, `a.spec.js`): one Cypress runs
/// on its own. Files under `cypress/support/` are not.
fn is_spec(f: &FileFacts) -> bool {
    f.path.file_name().is_some_and(|n| {
        cgg_core::testfile::classify_test_file(std::path::Path::new(n), &f.language)
            .is_some()
    })
}

pub fn command_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let regs: Vec<(&FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| js(&f.language))
        .flat_map(|f| {
            f.view_refs
                .iter()
                .filter(|v| v.kind == CYPRESS_COMMAND_KIND)
                .map(move |v| (f, v))
        })
        .collect();
    if regs.is_empty() {
        return Vec::new();
    }
    let receiver = cgg_core::stdlib::CYPRESS_COMMAND_RECEIVER;
    // Each file's callables, and every JS/TS callable by simple name.
    let mut by_file: BTreeMap<FileId, Vec<(u32, u32, CallableId)>> = BTreeMap::new();
    let mut by_name: BTreeMap<&str, Vec<CallableId>> = BTreeMap::new();
    for c in graph.callables.values().filter(|c| js(&c.language)) {
        by_file
            .entry(c.file)
            .or_default()
            .push((c.start_byte, c.end_byte, c.id));
        // A handler handed over by name is a function or a closure bound
        // to one, never a member (the `Chainable.mount` a typing
        // declaration writes for the command) or a bodiless declaration.
        if matches!(c.kind, CallableKind::Function | CallableKind::Closure)
            && !c.attributes.iter().any(|a| a == "abstract")
        {
            by_name
                .entry(c.simple_name.as_str())
                .or_default()
                .push(c.id);
        }
    }
    for v in by_file.values_mut() {
        v.sort();
    }
    for v in by_name.values_mut() {
        v.sort();
    }
    let innermost = |file: FileId, at: u32| -> Option<CallableId> {
        by_file
            .get(&file)?
            .iter()
            .filter(|(s, e, _)| *s <= at && at < *e)
            .min_by_key(|(s, e, _)| e - s)
            .map(|(_, _, id)| *id)
    };
    // Command name -> the handlers registered under it, with the file
    // that registers each.
    let mut handlers: BTreeMap<&str, BTreeSet<(CallableId, FileId)>> = BTreeMap::new();
    for (f, v) in &regs {
        let target = if let Some(byte) = field(&v.detail, "closure") {
            let Ok(byte) = byte.parse::<u32>() else {
                continue;
            };
            by_file
                .get(&f.file)
                .and_then(|cs| cs.iter().find(|(s, _, _)| *s == byte))
                .map(|(_, _, id)| *id)
        } else if let Some(name) = field(&v.detail, "handler")
            && !imports_from_a_package(f, name)
        {
            // The registering file's own function of the name, else the
            // run's only one.
            let all = by_name.get(name).map_or(&[][..], |v| v.as_slice());
            let own: Vec<CallableId> = all
                .iter()
                .copied()
                .filter(|id| graph.callables[id].file == f.file)
                .collect();
            match (own.as_slice(), all) {
                ([one], _) => Some(*one),
                ([], [one]) => Some(*one),
                _ => None,
            }
        } else {
            None
        };
        if let Some(t) = target {
            handlers
                .entry(v.name.as_str())
                .or_default()
                .insert((t, f.file));
        }
    }
    // Cypress runs each spec file in isolation, after the support files: a
    // registration in a spec (`overwrite("hubPublish", …)` inside one
    // `*.cy.ts`) holds for the calls in that spec only, and replaces the
    // support files' there. A call in any other file reaches the support
    // files' registrations, those of the Cypress project nearest it first
    // (a monorepo's packages each have their own).
    let spec_files: BTreeSet<FileId> = facts
        .iter()
        .filter(|f| js(&f.language) && is_spec(f))
        .map(|f| f.file)
        .collect();
    let dirs: BTreeMap<FileId, Vec<&str>> = facts
        .iter()
        .filter(|f| js(&f.language))
        .map(|f| {
            let p = if f.root_path.is_empty() {
                f.path.to_str().unwrap_or("")
            } else {
                f.root_path.as_str()
            };
            let mut comps: Vec<&str> = p.split('/').collect();
            comps.pop();
            (f.file, comps)
        })
        .collect();
    let shared = |a: FileId, b: FileId| -> usize {
        match (dirs.get(&a), dirs.get(&b)) {
            (Some(x), Some(y)) => x.iter().zip(y).take_while(|(p, q)| p == q).count(),
            _ => 0,
        }
    };
    let targets_for = |caller: FileId, regs: &BTreeSet<(CallableId, FileId)>| {
        let own: Vec<CallableId> = regs
            .iter()
            .filter(|(_, file)| *file == caller && spec_files.contains(file))
            .map(|(id, _)| *id)
            .collect();
        if !own.is_empty() {
            return own;
        }
        let support: Vec<(CallableId, FileId)> = regs
            .iter()
            .filter(|(_, file)| !spec_files.contains(file))
            .copied()
            .collect();
        let best = support
            .iter()
            .map(|(_, file)| shared(caller, *file))
            .max()
            .unwrap_or(0);
        support
            .into_iter()
            .filter(|(_, file)| shared(caller, *file) == best)
            .map(|(id, _)| id)
            .collect()
    };
    let resolver = ResolverId::new("cypress-command");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for f in facts.iter().filter(|f| js(&f.language)) {
        if !f.harness_globals.iter().any(|g| g == receiver) {
            continue;
        }
        for r in &f.references {
            if r.value_ref || receiver_head(&r.receiver_hint) != receiver {
                continue;
            }
            let Some(regs) = handlers.get(r.name.as_str()) else {
                continue;
            };
            let targets = targets_for(f.file, regs);
            if targets.len() > CAP {
                continue;
            }
            let Some(src) = innermost(f.file, r.site_byte) else {
                continue;
            };
            for &dst in &targets {
                if dst != src && seen.insert((src, dst, r.site_byte)) {
                    out.push(CallEdge {
                        src,
                        dst,
                        site_line: r.site_line,
                        site_byte: r.site_byte,
                        confidence: Confidence::Medium,
                        via: Via::Dispatch("cypress-command".into()),
                        resolver: resolver.clone(),
                        weight: 1,
                        uncertain: None,
                        removed: false,
                    });
                }
            }
        }
    }
    out
}
