//! Which JS/TS property names a file uses, and what its accessors belong to
//! (`--dead-code` only; [`cgg_core::PropertyUses`]).
//!
//! `box.size` runs `get size()`, `box.size = 3` runs `set size(v)`, and
//! neither draws an edge. The dead-code report asks instead whether anything
//! names the property. A name that is really a method or a plain field counts
//! too: a use can only withhold a finding.

use std::collections::BTreeSet;

use cgg_core::{AccessorUse, PropertyAccessor, PropertyUses};
use tree_sitter::{Node, Tree};

/// Which accessors a use runs.
#[derive(Clone, Copy)]
struct Usage {
    read: bool,
    written: bool,
}

const READ: Usage = Usage {
    read: true,
    written: false,
};
const WRITTEN: Usage = Usage {
    read: false,
    written: true,
};
const BOTH: Usage = Usage {
    read: true,
    written: true,
};

/// The property uses and accessors of one file.
pub(super) fn collect(tree: &Tree, source: &[u8]) -> PropertyUses {
    let text = |n: Node| std::str::from_utf8(&source[n.byte_range()]).unwrap_or("");
    let unquoted = |n: Node| text(n).trim_matches(['"', '\'', '`']);
    let mut accessors = Vec::new();
    let mut read: BTreeSet<&str> = BTreeSet::new();
    let mut written: BTreeSet<&str> = BTreeSet::new();
    let mut cursor = tree.walk();
    // The nodes around the cursor's, outermost first: `Node::parent` walks
    // down from the root each time.
    let mut around: Vec<Node> = Vec::new();
    'walk: loop {
        let n = cursor.node();
        let used = match n.kind() {
            "member_expression" => n
                .child_by_field_name("property")
                .map(|p| (text(p), usage(n, &around))),
            // `box["size"]`
            "subscript_expression" => n
                .child_by_field_name("index")
                .filter(|k| k.kind() == "string")
                .map(|k| (unquoted(k), usage(n, &around))),
            // `const { size, weight: w = 1 } = box`
            "shorthand_property_identifier_pattern" => Some((text(n), READ)),
            "pair_pattern" => n.child_by_field_name("key").map(|k| (unquoted(k), READ)),
            // `Object.assign(box, { size: 3 })`
            "pair" if assigned_from(&around, &text) => {
                n.child_by_field_name("key").map(|k| (unquoted(k), WRITTEN))
            }
            "shorthand_property_identifier" if assigned_from(&around, &text) => {
                Some((text(n), WRITTEN))
            }
            // `jest.spyOn(box, "size", "get")`, `Reflect.get(box, "size")`
            "string" if named_to_a_reader(n, &around, &text) => Some((unquoted(n), BOTH)),
            "method_definition" => {
                accessors.extend(accessor(n, &unquoted));
                None
            }
            _ => None,
        };
        if let Some((name, usage)) = used {
            if usage.read {
                read.insert(name);
            }
            if usage.written {
                written.insert(name);
            }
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

/// `get size() {…}`, `set size(v) {…}`, in a class or an object literal.
fn accessor<'s>(n: Node, name: &impl Fn(Node) -> &'s str) -> Option<PropertyAccessor> {
    let mut c = n.walk();
    let runs_on = n.children(&mut c).find_map(|k| match k.kind() {
        "get" => Some(AccessorUse::Read),
        "set" => Some(AccessorUse::Write),
        _ => None,
    })?;
    Some(PropertyAccessor {
        start_byte: n.start_byte() as u32,
        property: name(n.child_by_field_name("name")?).to_string(),
        runs_on,
    })
}

/// How the member access `e` is used.
fn usage(e: Node, around: &[Node]) -> Usage {
    let Some(p) = around.last() else {
        return READ;
    };
    let is = |f: &str| p.child_by_field_name(f).is_some_and(|c| c.id() == e.id());
    match p.kind() {
        "assignment_expression" | "for_in_statement" if is("left") => WRITTEN,
        "augmented_assignment_expression" if is("left") => BOTH,
        "update_expression" => BOTH,
        // `[a.size, b.size] = pair`
        "array_pattern" | "pair_pattern" | "rest_pattern" => WRITTEN,
        "assignment_pattern" if is("left") => WRITTEN,
        _ => READ,
    }
}

/// Whether a key stands in an object `Object.assign` copies onto another.
fn assigned_from<'s>(around: &[Node], text: &impl Fn(Node) -> &'s str) -> bool {
    let mut outer = around.iter().rev();
    outer.next().is_some_and(|o| o.kind() == "object")
        && outer.next().is_some_and(|a| a.kind() == "arguments")
        && outer.next().is_some_and(|c| {
            c.child_by_field_name("function")
                .is_some_and(|f| text(f) == "Object.assign")
        })
}

/// Whether a string names the property a call reads, sets or replaces.
fn named_to_a_reader<'s>(
    n: Node,
    around: &[Node],
    text: &impl Fn(Node) -> &'s str,
) -> bool {
    let mut outer = around.iter().rev();
    outer
        .next()
        .filter(|a| a.kind() == "arguments")
        .and_then(|a| a.named_child(1))
        .is_some_and(|second| second.id() == n.id())
        && outer
            .next()
            .and_then(|c| c.child_by_field_name("function"))
            .is_some_and(|f| {
                let f = text(f);
                f.starts_with("Reflect.")
                    || f.ends_with("spyOn")
                    || f.ends_with("spyOnProperty")
            })
}
