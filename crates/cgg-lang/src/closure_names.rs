//! Names of minted closures, told apart on a shared line.
//!
//! Every plugin that mints a node for an anonymous closure names it by
//! its line: `handler_at_12` (`describe`/route callbacks), a JS/TS
//! options-object handler's `route.handler_at_12`, Rust's `async_at_12`.
//! Two on one line (`describe('a', () => { it('b', () => {}); })`) took
//! one name between them. [`tell_apart`] adds the 1-based byte column to
//! each of those (`handler_at_12_15`), and to no other: a closure alone
//! on its line keeps the line form.

use std::collections::{BTreeSet, HashMap};

use cgg_core::{DefVariant, FileFacts};

/// Rename the minted closures of `facts` that share their name, with the
/// references that register them. Run once per file, on what the plugin
/// extracted.
pub fn tell_apart(facts: &mut FileFacts, source: &[u8]) {
    let minted = |d: &cgg_core::DefRecord| {
        d.variant == DefVariant::NamedClosure
            && d.attributes
                .iter()
                .any(|a| a == "synthetic" || a == "spawned")
            && d.simple_name
                .rsplit_once("_at_")
                .is_some_and(|(_, n)| n.parse() == Ok(d.start_line))
    };
    let mut starts: HashMap<&str, BTreeSet<u32>> = HashMap::new();
    for d in facts.definitions.iter().filter(|d| minted(d)) {
        starts
            .entry(d.simple_name.as_str())
            .or_default()
            .insert(d.start_byte);
    }
    starts.retain(|_, at| at.len() > 1);
    if starts.is_empty() {
        return;
    }
    let starts: HashMap<String, BTreeSet<u32>> = starts
        .into_iter()
        .map(|(n, at)| (n.to_string(), at))
        .collect();
    // Line starts once: a bundle holds thousands of closures on one line.
    let mut lines: Vec<u32> = vec![0];
    lines.extend(
        source
            .iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i as u32 + 1),
    );
    let column = |at: u32| at - lines[lines.partition_point(|l| *l <= at) - 1] + 1;
    // (name, start byte) -> new name.
    let renamed: HashMap<(String, u32), String> = starts
        .iter()
        .flat_map(|(name, at)| {
            at.iter()
                .map(move |b| ((name.clone(), *b), format!("{name}_{}", column(*b))))
        })
        .collect();
    let mut nested: Vec<(u32, u32, String, String)> = Vec::new();
    for d in &mut facts.definitions {
        if !minted(d) {
            continue;
        }
        let key = (d.simple_name.clone(), d.start_byte);
        let Some(new) = renamed.get(&key) else {
            continue;
        };
        let old_qn = d.qualified_name.clone();
        if let Some(head) = d.qualified_name.strip_suffix(d.simple_name.as_str()) {
            d.qualified_name = format!("{head}{new}");
        }
        d.simple_name.clone_from(new);
        nested.push((d.start_byte, d.end_byte, old_qn, d.qualified_name.clone()));
    }
    let spawns = facts.language == "rust";
    for r in &mut facts.references {
        let Some(at) = starts.get(&r.name) else {
            continue;
        };
        // A registration's reference sits on its closure; Rust's spawn
        // edge on the spawn call, whose closure is the next one.
        let at = if spawns {
            at.range(r.site_byte..).next()
        } else {
            at.get(&r.site_byte)
        };
        if let Some(new) = at.and_then(|b| renamed.get(&(r.name.clone(), *b))) {
            r.name.clone_from(new);
        }
    }
    // Rust qualifies a closure by the one holding it.
    if spawns {
        for (start, end, old, new) in nested {
            for d in &mut facts.definitions {
                if start < d.start_byte
                    && d.end_byte <= end
                    && let Some(rest) = d.qualified_name.strip_prefix(&old)
                    && rest.starts_with("::")
                {
                    d.qualified_name = format!("{new}{rest}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{DefRecord, FileId, RefRecord, VALUE_REF_HINT};

    fn closure(name: &str, line: u32, start: u32, end: u32, attr: &str) -> DefRecord {
        DefRecord {
            simple_name: name.into(),
            qualified_name: format!("m::{name}"),
            variant: DefVariant::NamedClosure,
            start_line: line,
            start_byte: start,
            end_byte: end,
            attributes: vec![attr.into()],
            ..Default::default()
        }
    }

    fn reference(name: &str, at: u32, hint: &str) -> RefRecord {
        RefRecord {
            name: name.into(),
            receiver_hint: hint.into(),
            site_byte: at,
            ..Default::default()
        }
    }

    #[test]
    fn only_closures_sharing_a_line_take_a_column() {
        let mut f = FileFacts::new(FileId::new(0), "a.js".into(), "javascript");
        f.definitions = vec![
            closure("handler_at_1", 1, 2, 8, "synthetic"),
            closure("handler_at_2", 2, 12, 30, "synthetic"),
            closure("handler_at_2", 2, 20, 28, "synthetic"),
        ];
        f.references = vec![
            reference("handler_at_1", 2, VALUE_REF_HINT),
            reference("handler_at_2", 20, VALUE_REF_HINT),
            reference("handler_at_2", 12, VALUE_REF_HINT),
        ];
        // Line 2 starts at byte 10.
        tell_apart(&mut f, b"123456789\n12345678901234567890");
        let names: Vec<&str> = f.definitions.iter().map(|d| &*d.qualified_name).collect();
        assert_eq!(
            names,
            ["m::handler_at_1", "m::handler_at_2_3", "m::handler_at_2_11"]
        );
        let refs: Vec<&str> = f.references.iter().map(|r| &*r.name).collect();
        assert_eq!(refs, ["handler_at_1", "handler_at_2_11", "handler_at_2_3"]);
    }

    #[test]
    fn a_rust_spawn_reaches_its_own_block() {
        let mut f = FileFacts::new(FileId::new(0), "a.rs".into(), "rust");
        let mut inner = closure("async_at_1", 1, 30, 40, "spawned");
        inner.qualified_name = "m::async_at_1::async_at_1".into();
        f.definitions = vec![closure("async_at_1", 1, 10, 50, "spawned"), inner];
        f.references = vec![
            reference("async_at_1", 4, ""),
            reference("async_at_1", 20, ""),
        ];
        tell_apart(&mut f, &[b' '; 60]);
        let names: Vec<&str> = f.definitions.iter().map(|d| &*d.qualified_name).collect();
        assert_eq!(
            names,
            ["m::async_at_1_11", "m::async_at_1_11::async_at_1_31"]
        );
        let refs: Vec<&str> = f.references.iter().map(|r| &*r.name).collect();
        assert_eq!(refs, ["async_at_1_11", "async_at_1_31"]);
    }
}
