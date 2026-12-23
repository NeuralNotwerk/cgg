//! Which C# property names a file uses, and what its accessors belong to
//! (`--dead-code` only; [`cgg_core::PropertyUses`]).
//!
//! `x.Size` runs a getter, `x.Size = 3` a setter, and neither draws an edge
//! in the default graph. The dead-code report asks instead whether anything
//! in the tree names the property. Every place an expression can name one
//! counts, and a name that is really a local or a method counts too: a use
//! can only withhold a finding.

use std::collections::BTreeSet;

use cgg_core::{AccessorUse, INDEXER_NAME, PropertyAccessor, PropertyUses};
use tree_sitter::{Node, Tree};

/// Parents whose identifiers name a type, a namespace or a label.
const NOT_VALUES: &[&str] = &[
    "alias_qualified_name",
    "array_type",
    "attribute",
    "base_list",
    "explicit_interface_specifier",
    "function_pointer_type",
    "generic_name",
    "goto_statement",
    "implicit_parameter",
    "labeled_statement",
    "nullable_type",
    "pointer_type",
    "qualified_name",
    "ref_type",
    "scoped_type",
    "tuple_element",
    "type_argument_list",
    "type_parameter",
    "type_parameter_constraints_clause",
];

/// The property uses and accessors of one file.
pub(crate) fn collect(tree: &Tree, source: &[u8]) -> PropertyUses {
    let text = |n: Node| std::str::from_utf8(&source[n.byte_range()]).unwrap_or("");
    let mut accessors = Vec::new();
    let mut read: BTreeSet<&str> = BTreeSet::new();
    let mut written: BTreeSet<&str> = BTreeSet::new();
    let mut cursor = tree.walk();
    // The nodes around the cursor's, outermost first: `Node::parent` walks
    // down from the root each time.
    let mut around: Vec<Node> = Vec::new();
    'walk: loop {
        let n = cursor.node();
        let field = cursor.field_name();
        let mut descend = true;
        match n.kind() {
            _ if matches!(field, Some("type" | "returns")) => descend = false,
            "using_directive" => descend = false,
            "accessor_declaration" => {
                accessors.extend(accessor(n, &around, &text));
            }
            // Its own getter under `--property-edges`.
            "arrow_expression_clause" => {
                if let Some(p) =
                    around.last().filter(|p| p.kind() == "property_declaration")
                    && let Some(name) = p.child_by_field_name("name")
                {
                    accessors.push(PropertyAccessor {
                        start_byte: p.start_byte() as u32,
                        property: text(name).to_string(),
                        runs_on: AccessorUse::Read,
                    });
                }
            }
            "identifier" => {
                if let Some((at, around)) = value_position(n, field, &around) {
                    let (reads, writes) = usage(at, around);
                    let name = text(n);
                    if reads {
                        read.insert(name);
                    }
                    if writes {
                        written.insert(name);
                    }
                }
            }
            "element_access_expression" | "element_binding_expression" => {
                let (reads, writes) = usage(n, &around);
                if reads {
                    read.insert(INDEXER_NAME);
                }
                if writes {
                    written.insert(INDEXER_NAME);
                }
            }
            // `[ValueSource("Sizes")]`, `[ForeignKey("Owner")]`: whatever
            // reads the attribute looks the member up by that name.
            "string_literal_content"
                if around
                    .iter()
                    .nth_back(1)
                    .is_some_and(|p| p.kind() == "attribute_argument") =>
            {
                read.insert(text(n));
                written.insert(text(n));
            }
            _ => {}
        }
        if descend && cursor.goto_first_child() {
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

/// The property, indexer or event an accessor belongs to.
fn accessor<'s>(
    n: Node,
    around: &[Node],
    text: &impl Fn(Node) -> &'s str,
) -> Option<PropertyAccessor> {
    let owner = around.iter().nth_back(1)?;
    let property = match owner.kind() {
        "indexer_declaration" => INDEXER_NAME,
        _ => text(owner.child_by_field_name("name")?),
    };
    let mut c = n.walk();
    let (mut bodied, mut runs_on) = (false, AccessorUse::Any);
    for k in n.children(&mut c) {
        match k.kind() {
            "get" => runs_on = AccessorUse::Read,
            "set" | "init" => runs_on = AccessorUse::Write,
            "block" | "arrow_expression_clause" => bodied = true,
            _ => {}
        }
    }
    Some(PropertyAccessor {
        start_byte: n.start_byte() as u32,
        property: property.to_string(),
        runs_on: if bodied { runs_on } else { AccessorUse::Any },
    })
}

/// The expression an identifier names a member or variable in (`a.Size` for
/// its `Size`, else the identifier), `None` where it names a type, declares
/// something or labels an argument; with the nodes around that expression.
fn value_position<'t, 'a>(
    n: Node<'t>,
    field: Option<&str>,
    around: &'a [Node<'t>],
) -> Option<(Node<'t>, &'a [Node<'t>])> {
    let (p, outer) = around.split_last()?;
    match (p.kind(), field) {
        ("member_access_expression", Some("name")) => Some((*p, outer)),
        // `a?.Size`: the whole access is what is read or assigned.
        ("member_binding_expression", _) => outer.split_last().map(|(a, o)| (*a, o)),
        ("attribute_argument", Some("name")) => Some((n, around)),
        (_, Some("name")) => None,
        (k, _) if NOT_VALUES.contains(&k) => None,
        _ => Some((n, around)),
    }
}

/// Whether the expression `e` is read, and whether it is assigned.
fn usage(e: Node, around: &[Node]) -> (bool, bool) {
    let Some((p, outer)) = around.split_last() else {
        return (true, false);
    };
    let is = |f: &str| p.child_by_field_name(f).is_some_and(|c| c.id() == e.id());
    match p.kind() {
        "assignment_expression" if is("left") => {
            let plain = p.children(&mut p.walk()).any(|c| c.kind() == "=");
            // `Items = { 1, 2 }` adds to what the getter returns.
            let fills = p
                .child_by_field_name("right")
                .is_some_and(|r| r.kind() == "initializer_expression");
            (!plain || fills, true)
        }
        "postfix_unary_expression" | "prefix_unary_expression" => (true, true),
        "attribute_argument" if is("name") => (false, true),
        // `x with { Size = 3 }`: the name stands first.
        "with_initializer" if p.named_child(0).is_some_and(|c| c.id() == e.id()) => {
            (false, true)
        }
        // `(a.X, a.Y) = (1, 2)`
        "argument" => {
            let mut outer = outer.iter().rev();
            let assigned = outer
                .next()
                .filter(|t| t.kind() == "tuple_expression")
                .is_some_and(|t| {
                    outer
                        .next()
                        .and_then(|a| a.child_by_field_name("left"))
                        .is_some_and(|l| l.id() == t.id())
                });
            (!assigned, assigned)
        }
        _ => (true, false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn uses(src: &str) -> PropertyUses {
        let mut p = tree_sitter::Parser::new();
        p.set_language(&tree_sitter_c_sharp::LANGUAGE.into())
            .unwrap();
        collect(&p.parse(src, None).unwrap(), src.as_bytes())
    }

    #[test]
    fn a_name_is_read_assigned_or_both() {
        for (body, read, written) in [
            ("F(a.Size);", true, false),
            ("F(a?.Size);", true, false),
            ("F(Size);", true, false),
            ("a.Size = 1;", false, true),
            ("Size = 1;", false, true),
            ("a.Size += 1;", true, true),
            ("a.Size ??= 1;", true, true),
            ("a.Size++;", true, true),
            ("--a.Size;", true, true),
            ("new A { Size = 1 };", false, true),
            ("new A { Size = { 1 } };", true, true),
            ("var b = a with { Size = 1 };", false, true),
            ("(a.Size, b) = (1, 2);", false, true),
            ("var t = (a.Size, b);", true, false),
            ("if (a is { Size: 1 }) {}", true, false),
            ("if (a is { Size.Width: 1 }) {}", true, false),
            ("F($\"{Size}\");", true, false),
            ("F(nameof(Size));", true, false),
            ("a.Size.Reset();", true, false),
            ("a.Size();", true, false),
            // No use of a property.
            ("Size s = default;", false, false),
            ("List<Size> s = default;", false, false),
            ("F(Size: 1);", false, false),
            ("var Size = 1;", false, false),
            ("F(typeof(Size));", false, false),
        ] {
            let u = uses(&format!("class C {{ void M() {{ {body} }} }}"));
            let has = |v: &[String]| v.iter().any(|n| n == "Size");
            assert_eq!((has(&u.read), has(&u.written)), (read, written), "{body}");
        }
    }

    #[test]
    fn attribute_arguments_name_properties() {
        let u = uses("class C { [Source(\"Sizes\", Order = 3)] void M() { } }");
        assert!(u.read.iter().any(|n| n == "Sizes"), "{u:?}");
        assert!(u.written.iter().any(|n| n == "Order"), "{u:?}");
        assert!(!u.read.iter().any(|n| n == "Source"), "{u:?}");
    }

    #[test]
    fn accessors_carry_their_property() {
        let u = uses(
            "class C { int A { get; set; } int B { get { return 1; } set { F(); } }\n\
             int this[int i] { get => 1; } event E X { add { } remove { } }\n\
             int D => 4; }",
        );
        let got: Vec<(&str, AccessorUse)> = u
            .accessors
            .iter()
            .map(|a| (a.property.as_str(), a.runs_on))
            .collect();
        use AccessorUse::*;
        assert_eq!(
            got,
            [
                ("A", Any),
                ("A", Any),
                ("B", Read),
                ("B", Write),
                (INDEXER_NAME, Read),
                ("X", Any),
                ("X", Any),
                ("D", Read),
            ]
        );
    }
}
