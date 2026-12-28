//! Which names a Dart file reads and assigns, and what its getters and
//! setters belong to (`--dead-code` only; [`cgg_core::PropertyUses`]).
//!
//! `box.size` runs `int get size`, `box.size = 3` runs `set size(v)`, a bare
//! `size` either, at the top of a file too, and none draws an edge. A name
//! that is really a local or a field counts as well: a use can only withhold
//! a finding.

use std::collections::BTreeSet;

use cgg_core::{AccessorUse, FileFacts, PropertyAccessor, PropertyUses};
use tree_sitter::{Node, Tree};

/// The property uses and accessors of one file.
pub(super) fn collect(tree: &Tree, source: &[u8]) -> PropertyUses {
    let text = |n: Node| std::str::from_utf8(&source[n.byte_range()]).unwrap_or("");
    let mut accessors = Vec::new();
    let mut read: BTreeSet<&str> = BTreeSet::new();
    let mut written: BTreeSet<&str> = BTreeSet::new();
    let mut cursor = tree.walk();
    // The nodes around the cursor's, outermost first, and the declaration a
    // getter's or setter's signature belongs to.
    let mut around: Vec<Node> = Vec::new();
    'walk: loop {
        let n = cursor.node();
        match n.kind() {
            "getter_signature" | "setter_signature" => {
                let holder = around
                    .iter()
                    .rev()
                    .find(|a| a.kind().ends_with("declaration"));
                if let Some((holder, name)) = holder.zip(n.child_by_field_name("name")) {
                    accessors.push(PropertyAccessor {
                        start_byte: holder.start_byte() as u32,
                        property: text(name).to_string(),
                        runs_on: if n.kind() == "getter_signature" {
                            AccessorUse::Read
                        } else {
                            AccessorUse::Write
                        },
                    });
                }
            }
            k if k.starts_with("identifier")
                && !matches!(cursor.field_name(), Some("name")) =>
            {
                let name = text(n);
                match around.last().map(|p| p.kind()) {
                    // The name of a named argument.
                    Some("label") => {
                        let pattern = around.iter().rev().nth(1);
                        if pattern.is_some_and(|p| p.kind() == "object_pattern") {
                            read.insert(name);
                        }
                    }
                    Some("assignable_expression" | "cascade_selector") => {
                        written.insert(name);
                        read.insert(name);
                    }
                    _ => {
                        read.insert(name);
                    }
                }
            }
            // `Foo(:final size)` reads `size`.
            "variable_pattern" => {
                if let Some(name) = n.child_by_field_name("name") {
                    read.insert(text(name));
                }
            }
            _ => {}
        }
        if cursor.goto_first_child() {
            around.push(n);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
            around.pop();
        }
    }
    let owned = |names: BTreeSet<&str>| names.into_iter().map(str::to_string).collect();
    PropertyUses {
        accessors,
        read: owned(read),
        written: owned(written),
    }
}

/// The constructors `entered` without a call (`Foo::named`: by a subclass's
/// constructor, an annotation) are uses too, of the members that carry the
/// name.
pub(super) fn constructors(facts: &mut FileFacts, entered: BTreeSet<String>) {
    let members = facts.definitions.iter().filter_map(|d| {
        let (rest, name) = d.qualified_name.rsplit_once("::")?;
        let class = rest.rsplit("::").next()?;
        Some(PropertyAccessor {
            start_byte: d.start_byte,
            property: format!("{class}::{name}"),
            runs_on: AccessorUse::Read,
        })
    });
    let uses = &mut facts.property_uses;
    let known: std::collections::HashSet<u32> =
        uses.accessors.iter().map(|a| a.start_byte).collect();
    uses.accessors
        .extend(members.filter(|a| !known.contains(&a.start_byte)));
    uses.read.extend(entered);
    uses.read.sort_unstable();
}
