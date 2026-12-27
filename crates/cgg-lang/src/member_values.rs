//! The values the body of a type declares: C#, Dart, Swift, Groovy, Scala
//! and C++ fields and properties, which a bare call may run instead of a
//! function of the name declared further out
//! [`cgg_core::FileFacts::member_scopes`]).

use cgg_core::facts::{MemberScope, MemberValue};
use cgg_core::{FileFacts, ViewRef};
use tree_sitter::Node;

/// Marks a [`ViewRef`] of a delegate type a C# file declares.
pub const CS_DELEGATE_KIND: &str = "cs-delegate";

/// Before a C++ base that depends on a template parameter (`Base<T>`,
/// [`MemberScope::bases`]).
pub const DEPENDENT: &str = "typename ";

/// Records the type `node` declares or extends, `owner` being its path as
/// its members' qualified names spell it.
pub(crate) fn record(
    lang: &str,
    node: Node,
    src: &[u8],
    owner: String,
    bases: &[String],
    facts: &mut FileFacts,
) {
    let mut out = Values {
        src,
        found: Vec::new(),
    };
    match lang {
        "csharp" => out.primary_parameters(node),
        "scala" => out.scala_parameters(node),
        _ => {}
    }
    // Dart: `extension type Id(Cb raw)`.
    if let Some(p) = node.child_by_field_name("representation")
        && let Some(name) = p.child_by_field_name("name")
    {
        out.push(name, p, "", false);
    }
    let mut c = node.walk();
    let body = node.child_by_field_name("body").or_else(|| {
        // Scala: `new T { … }`.
        node.named_children(&mut c)
            .find(|n| n.kind() == "template_body")
    });
    if let Some(body) = body {
        let mut c = body.walk();
        for m in body.named_children(&mut c) {
            match lang {
                "csharp" => out.csharp(m),
                "dart" => out.dart(m),
                "swift" => out.swift(m),
                "scala" => out.scala(m),
                "cpp" => out.cpp(m),
                _ => out.groovy(m),
            }
        }
    }
    facts.member_scopes.push(MemberScope {
        extends: lang == "swift"
            && node
                .child_by_field_name("declaration_kind")
                .is_some_and(|k| k.kind() == "extension"),
        owner,
        // The arguments of `new T(a) { … }` are written outside its body.
        start_byte: body
            .filter(|_| node.kind() == "instance_expression")
            .unwrap_or(node)
            .start_byte() as u32,
        end_byte: node.end_byte() as u32,
        bases: bases.to_vec(),
        values: out.found,
    });
}

/// Records the C# `delegate_declaration` `node`.
pub(crate) fn record_delegate(node: Node, src: &[u8], facts: &mut FileFacts) {
    if let Some(name) = node.child_by_field_name("name") {
        facts.view_refs.push(ViewRef {
            kind: CS_DELEGATE_KIND.into(),
            name: name.utf8_text(src).unwrap_or("").to_string(),
            site_line: node.start_position().row as u32 + 1,
            site_byte: node.start_byte() as u32,
            detail: String::new(),
        });
    }
}

struct Values<'s> {
    src: &'s [u8],
    found: Vec<MemberValue>,
}

impl<'s> Values<'s> {
    fn text(&self, n: Node) -> &'s str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn push(&mut self, name: Node, decl: Node, type_name: &str, private: bool) {
        self.found.push(MemberValue {
            name: self.text(name).to_string(),
            start_byte: decl.start_byte() as u32,
            end_byte: decl.end_byte() as u32,
            type_name: type_name.to_string(),
            private,
        });
    }

    /// Whether `decl` carries one of the `words` as a modifier.
    fn modified(&self, decl: Node, words: &[&str]) -> bool {
        let mut c = decl.walk();
        decl.children(&mut c).any(|m| words.contains(&self.text(m)))
    }

    /// The last name of the C# type `ty`, when a value of it may be called;
    /// empty when one always can.
    fn csharp_callable(&self, ty: Node) -> Option<&'s str> {
        match ty.kind() {
            "nullable_type" => self.csharp_callable(ty.child_by_field_name("type")?),
            "qualified_name" => self.csharp_callable(ty.child_by_field_name("name")?),
            "generic_name" => ty.named_child(0).map(|n| self.text(n)),
            "function_pointer_type" => Some(""),
            "identifier" if self.text(ty) == "dynamic" => Some(""),
            "identifier" => Some(self.text(ty)),
            _ => None,
        }
    }

    /// `class A(Action hook)`: in scope in the class's body alone, but for
    /// a record's, which are properties.
    fn primary_parameters(&mut self, node: Node) {
        let record = node.kind().starts_with("record");
        let mut c = node.walk();
        let lists = node
            .children(&mut c)
            .filter(|n| n.kind() == "parameter_list");
        for list in lists {
            for p in list.named_children(&mut list.walk()) {
                if let Some(name) = p.child_by_field_name("name")
                    && let Some(ty) = p
                        .child_by_field_name("type")
                        .and_then(|t| self.csharp_callable(t))
                {
                    self.push(name, p, ty, !record);
                }
            }
        }
    }

    fn csharp(&mut self, m: Node) {
        let private = !self.modified(m, &["public", "protected", "internal"]);
        match m.kind() {
            "field_declaration" | "event_field_declaration" => {
                let mut c = m.walk();
                let Some(var) = m
                    .named_children(&mut c)
                    .find(|n| n.kind() == "variable_declaration")
                else {
                    return;
                };
                let ty = if m.kind() == "event_field_declaration" {
                    Some("")
                } else {
                    var.child_by_field_name("type")
                        .and_then(|t| self.csharp_callable(t))
                };
                let Some(ty) = ty else { return };
                for d in var.named_children(&mut var.walk()) {
                    if d.kind() == "variable_declarator"
                        && let Some(name) = d.child_by_field_name("name")
                    {
                        self.push(name, d, ty, private);
                    }
                }
            }
            "property_declaration" => {
                let mut c = m.walk();
                // `Action I.Hook`: reached through the interface alone.
                if m.children(&mut c)
                    .any(|k| k.kind() == "explicit_interface_specifier")
                {
                    return;
                }
                if let Some(name) = m.child_by_field_name("name")
                    && let Some(ty) = m
                        .child_by_field_name("type")
                        .and_then(|t| self.csharp_callable(t))
                {
                    self.push(name, m, ty, private);
                }
            }
            _ => {}
        }
    }

    fn dart(&mut self, m: Node) {
        for decl in m.named_children(&mut m.walk()) {
            if decl.kind() != "declaration" {
                continue;
            }
            for list in decl.named_children(&mut decl.walk()) {
                // `void Function() get hook;`: one with a body is a
                // callable, which the call enters.
                if list.kind() == "getter_signature"
                    && let Some(name) = list.child_by_field_name("name")
                {
                    self.push(name, decl, "", false);
                }
                if !matches!(
                    list.kind(),
                    "initialized_identifier_list"
                        | "static_final_declaration_list"
                        | "identifier_list"
                ) {
                    continue;
                }
                for item in list.named_children(&mut list.walk()) {
                    let name = match item.kind() {
                        "identifier" => Some(item),
                        _ => item.child_by_field_name("name"),
                    };
                    if let Some(name) = name {
                        self.push(name, item, "", false);
                    }
                }
            }
        }
    }

    fn swift(&mut self, m: Node) {
        if !matches!(
            m.kind(),
            "property_declaration" | "protocol_property_declaration"
        ) {
            return;
        }
        let private = m
            .children(&mut m.walk())
            .filter(|n| n.kind() == "modifiers")
            .any(|n| self.modified(n, &["private", "fileprivate"]));
        for pat in m.children_by_field_name("name", &mut m.walk()) {
            // `let (a, b) = …` nests a pattern for each.
            let mut stack = vec![pat];
            while let Some(p) = stack.pop() {
                for n in p.named_children(&mut p.walk()) {
                    match n.kind() {
                        "simple_identifier" => self.push(n, m, "", private),
                        "pattern" => stack.push(n),
                        _ => {}
                    }
                }
            }
        }
    }

    /// `class A(hook: () => Unit)`: seen in the class's body alone, unless
    /// it is a `val`, a `var` or a case class's.
    fn scala_parameters(&mut self, node: Node) {
        let case = self.modified(node, &["case"]);
        let mut c = node.walk();
        for list in node.children_by_field_name("class_parameters", &mut c) {
            for p in list.named_children(&mut list.walk()) {
                if p.kind() == "class_parameter"
                    && let Some(name) = p.child_by_field_name("name")
                {
                    let member = self.modified(p, &["val", "var"]);
                    let private = !case && !member || self.scala_private(p);
                    self.push(name, p, "", private);
                }
            }
        }
    }

    fn scala_private(&self, m: Node) -> bool {
        let mut c = m.walk();
        m.children(&mut c)
            .filter(|n| n.kind() == "modifiers")
            .any(|n| self.text(n).split_whitespace().any(|w| w == "private"))
    }

    fn scala(&mut self, m: Node) {
        if !matches!(
            m.kind(),
            "val_definition" | "var_definition" | "val_declaration" | "var_declaration"
        ) {
            return;
        }
        let private = self.scala_private(m);
        let named = m
            .child_by_field_name("pattern")
            .or_else(|| m.child_by_field_name("name"));
        match named {
            Some(n) if n.kind() == "identifier" => self.push(n, m, "", private),
            // `val (a, b) = …`, `val a, b = …`.
            Some(n) if matches!(n.kind(), "tuple_pattern" | "identifiers") => {
                for n in n.named_children(&mut n.walk()) {
                    if n.kind() == "identifier" {
                        self.push(n, m, "", private);
                    }
                }
            }
            _ => {}
        }
    }

    /// A data member a call may run; one of a built-in type cannot be.
    fn cpp(&mut self, m: Node) {
        match m.kind() {
            "field_declaration" if !m.has_error() => {
                let built_in = m.child_by_field_name("type").is_none_or(|t| {
                    matches!(t.kind(), "primitive_type" | "sized_type_specifier")
                });
                // `union { void (*hook)(); int x; };`: the class's own.
                if let Some(inner) = m
                    .child_by_field_name("type")
                    .filter(|t| {
                        matches!(t.kind(), "union_specifier" | "struct_specifier")
                    })
                    .filter(|t| t.child_by_field_name("name").is_none())
                    .filter(|_| m.child_by_field_name("declarator").is_none())
                    .and_then(|t| t.child_by_field_name("body"))
                {
                    let mut c = inner.walk();
                    for n in inner.named_children(&mut c) {
                        self.cpp(n);
                    }
                }
                let mut c = m.walk();
                for d in m.children_by_field_name("declarator", &mut c) {
                    if let Some((name, pointer)) = cpp_member_name(d)
                        && (pointer || !built_in)
                    {
                        self.push(name, m, "", false);
                    }
                }
            }
            k if k.starts_with("preproc_") => {
                let mut c = m.walk();
                for n in m.named_children(&mut c) {
                    self.cpp(n);
                }
            }
            _ => {}
        }
    }

    fn groovy(&mut self, m: Node) {
        if m.kind() != "field_declaration"
            || crate::locals::groovy_declaration_has_error(m)
        {
            return;
        }
        let private = self.modified(m, &["private"]);
        for d in m.named_children(&mut m.walk()) {
            if d.kind() == "variable_declarator"
                && let Some(name) = d.child_by_field_name("name")
            {
                self.push(name, d, "", private);
            }
        }
    }
}

/// The name of the data member the C++ declarator `d` declares, and whether
/// it is a pointer to a function (`void (*hook)(int)`); `None` for a member
/// function.
fn cpp_member_name(d: Node) -> Option<(Node, bool)> {
    let mut n = d;
    let mut called = false;
    loop {
        match n.kind() {
            "field_identifier" => return Some((n, called)),
            "function_declarator" => {
                n = n.child_by_field_name("declarator")?;
                let mut c = n.walk();
                let points = n.kind() == "parenthesized_declarator"
                    && n.named_children(&mut c).any(|k| {
                        matches!(k.kind(), "pointer_declarator" | "reference_declarator")
                    });
                if !points {
                    return None;
                }
                called = true;
            }
            "pointer_declarator"
            | "reference_declarator"
            | "parenthesized_declarator"
            | "attributed_declarator" => {
                let mut c = n.walk();
                n = n.child_by_field_name("declarator").or_else(|| {
                    n.named_children(&mut c).find(|k| {
                        k.kind() == "field_identifier"
                            || k.kind().ends_with("_declarator")
                    })
                })?;
            }
            _ => return None,
        }
    }
}
