//! Members a compiler or AST transform generates and the source never
//! writes, shared by the plugins that mint them: Kotlin data classes,
//! Scala case classes, C# positional records and Groovy properties and
//! transforms (Java's Lombok and records live in `java_lombok.rs`).
//!
//! Each member is a `DefRecord` tagged `derive:<lang>.<origin>`, which
//! makes it a `synthetic` graph node: a call target, never a dead-code
//! candidate. Its span is zero-width, at a byte of its own that no other
//! definition of the file starts at and no real definition spans, so no
//! call site falls inside it and no two definitions share a start byte.

use std::collections::HashSet;

use cgg_core::{DefRecord, DefVariant, FileFacts, Vis};
use tree_sitter::Node;

/// One generated member.
pub(crate) struct Generated {
    pub owner: String,
    /// Separator between owner and name (`.` or Scala's `::`).
    pub sep: &'static str,
    pub name: String,
    pub variant: DefVariant,
    pub signature: String,
    pub vis: Vis,
    /// `derive:<lang>.<origin>`.
    pub attr: String,
    /// Bytes to place the member in first (the declaration it comes
    /// from), then `body`.
    pub near: (u32, u32),
    pub body: (u32, u32),
}

/// Append `members` to `facts`, each at a free byte. A member whose
/// owner already declares one of the same name and parameter count
/// (`declared`, lowercased name when `fold_case`) is skipped, as the
/// compiler skips it.
pub(crate) fn emit(
    facts: &mut FileFacts,
    source: &[u8],
    members: Vec<Generated>,
    declared: &HashSet<(String, String, usize)>,
    fold_case: bool,
) {
    if members.is_empty() {
        return;
    }
    let mut taken: HashSet<u32> =
        facts.definitions.iter().map(|d| d.start_byte).collect();
    let spans: Vec<(u32, u32)> = facts
        .definitions
        .iter()
        .filter(|d| d.end_byte > d.start_byte)
        // One covers the fields between the first value and the last.
        .filter(|d| {
            d.simple_name != cgg_core::INSTANCE_INITIALIZER_NAME
                && d.simple_name != cgg_core::STATIC_INITIALIZER_NAME
        })
        .map(|d| (d.start_byte, d.end_byte))
        .collect();
    let spans = cgg_core::nesting::NestedSpans::new(spans);
    let newlines: Vec<u32> = source
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i as u32)
        .collect();
    // A whole-class span (Kotlin's constructor, a Scala class) holds
    // every member; only a span strictly inside the member's `body`
    // range counts as a real member to stay out of.
    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    for m in members {
        let key_name = if fold_case {
            m.name.to_lowercase()
        } else {
            m.name.clone()
        };
        let arity = arity_of(&m.signature);
        if declared.contains(&(m.owner.clone(), key_name, arity)) {
            continue;
        }
        if !seen.insert((m.owner.clone(), m.name.clone(), m.signature.clone())) {
            continue;
        }
        let inside_member = |b: u32| {
            spans.holding(b).into_iter().any(|i| {
                let (s, e) = spans.span(i);
                s >= m.body.0 && e <= m.body.1 && (s, e) != m.body
            })
        };
        let Some(b) = (m.near.0..m.near.1)
            .chain(m.body.0..m.body.1)
            .find(|&b| !taken.contains(&b) && !inside_member(b))
        else {
            continue;
        };
        taken.insert(b);
        let line = newlines.partition_point(|&nl| nl < b) as u32 + 1;
        facts.definitions.push(DefRecord {
            simple_name: m.name.clone(),
            qualified_name: if m.owner.is_empty() {
                m.name.clone()
            } else {
                format!("{}{}{}", m.owner, m.sep, m.name)
            },
            variant: m.variant,
            start_line: line,
            end_line: line,
            start_byte: b,
            end_byte: b,
            signature_hint: m.signature,
            visibility: String::new(),
            vis: m.vis,
            attributes: vec![m.attr],
            ..Default::default()
        });
    }
}

/// Parameter count of a signature written `name(a, b)`: commas at depth
/// one inside the first parentheses.
pub(crate) fn arity_of(sig: &str) -> usize {
    let Some(open) = sig.find('(') else {
        return 0;
    };
    let mut depth = 0i32;
    let mut count = 0usize;
    let mut any = false;
    for c in sig[open..].chars() {
        match c {
            '(' | '<' | '[' | '{' => depth += 1,
            ')' | '>' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            ',' if depth == 1 => count += 1,
            c if depth == 1 && !c.is_whitespace() => any = true,
            _ => {}
        }
    }
    if any { count + 1 } else { 0 }
}

/// `name` with its first character uppercased.
pub(crate) fn cap(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// (owner, name, parameter count) of every definition the file already
/// has, split at the last `sep`; names lowercased when `fold_case`.
pub(crate) fn declared(
    facts: &FileFacts,
    sep: &str,
    fold_case: bool,
) -> HashSet<(String, String, usize)> {
    facts
        .definitions
        .iter()
        .map(|d| {
            let (owner, name) = d
                .qualified_name
                .rsplit_once(sep)
                .unwrap_or(("", d.qualified_name.as_str()));
            let name = if fold_case {
                name.to_lowercase()
            } else {
                name.to_string()
            };
            (owner.to_string(), name, arity_of(&d.signature_hint))
        })
        .collect()
}

fn text<'a>(n: Node, src: &'a [u8]) -> &'a str {
    n.utf8_text(src).unwrap_or("")
}

fn range(n: Node) -> (u32, u32) {
    (n.start_byte() as u32, n.end_byte() as u32)
}

#[allow(clippy::too_many_arguments)] // one per `Generated` field
fn member(
    owner: &str,
    sep: &'static str,
    name: &str,
    variant: DefVariant,
    signature: String,
    attr: &str,
    near: (u32, u32),
    body: (u32, u32),
) -> Generated {
    Generated {
        owner: owner.to_string(),
        sep,
        name: name.to_string(),
        variant,
        signature,
        vis: Vis::Public,
        attr: attr.to_string(),
        near,
        body,
    }
}

// ---------------------------------------------------------------------
// Kotlin: `data class` members.
// ---------------------------------------------------------------------

/// `copy`, `componentN`, `equals`, `hashCode` and `toString` of every
/// `data class`. The owner is the class's own constructor definition
/// (the Kotlin plugin emits one at the class node).
pub(crate) fn kotlin(root: Node, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        let mut c = n.walk();
        stack.extend(n.children(&mut c));
        if n.kind() != "class_declaration" {
            continue;
        }
        let is_data = n.children(&mut n.walk()).any(|m| {
            m.kind() == "modifiers"
                && m.children(&mut m.walk())
                    .any(|x| x.kind() == "class_modifier" && text(x, src) == "data")
        });
        if !is_data {
            continue;
        }
        let Some(owner) = facts
            .definitions
            .iter()
            .find(|d| {
                d.start_byte == n.start_byte() as u32
                    && d.variant == DefVariant::Constructor
            })
            .map(|d| d.qualified_name.clone())
        else {
            continue;
        };
        let class_name = owner.rsplit('.').next().unwrap_or(&owner).to_string();
        let params: Vec<(String, String)> = n
            .children(&mut n.walk())
            .filter(|x| x.kind() == "primary_constructor")
            .flat_map(|pc| {
                let mut c = pc.walk();
                pc.children(&mut c)
                    .filter(|x| x.kind() == "class_parameter")
                    .filter_map(|p| {
                        let mut c = p.walk();
                        let kids: Vec<Node> = p.named_children(&mut c).collect();
                        let at =
                            kids.iter().position(|k| k.kind() == "simple_identifier")?;
                        let ty = kids
                            .get(at + 1)
                            .map(|k| text(*k, src).to_string())
                            .unwrap_or_default();
                        Some((text(kids[at], src).to_string(), ty))
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let near = range(n);
        let attr = "derive:kotlin.data";
        let copy_params: Vec<String> = params
            .iter()
            .map(|(p, t)| format!("{p}: {t} = this.{p}"))
            .collect();
        out.push(member(
            &owner,
            ".",
            "copy",
            DefVariant::InherentMethod,
            format!("fun copy({}): {class_name}", copy_params.join(", ")),
            attr,
            near,
            near,
        ));
        for (i, (_, t)) in params.iter().enumerate() {
            let name = format!("component{}", i + 1);
            out.push(member(
                &owner,
                ".",
                &name,
                DefVariant::InherentMethod,
                format!("operator fun {name}(): {t}"),
                attr,
                near,
                near,
            ));
        }
        for (name, sig) in [
            ("equals", "override fun equals(other: Any?): Boolean"),
            ("hashCode", "override fun hashCode(): Int"),
            ("toString", "override fun toString(): String"),
        ] {
            out.push(member(
                &owner,
                ".",
                name,
                DefVariant::InherentMethod,
                sig.into(),
                attr,
                near,
                near,
            ));
        }
    }
    let declared = declared(facts, ".", false);
    emit(facts, src, out, &declared, false);
}

// ---------------------------------------------------------------------
// Scala: `case class` members.
// ---------------------------------------------------------------------

/// `copy`, `equals`, `hashCode`, `toString` and the companion's `apply`
/// and `unapply` of every `case class`. Scala names are `Outer::Inner::m`,
/// without the package.
pub(crate) fn scala(root: Node, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    scala_walk(root, src, &mut Vec::new(), &mut out);
    let declared = declared(facts, "::", false);
    emit(facts, src, out, &declared, false);
}

fn scala_walk(n: Node, src: &[u8], scope: &mut Vec<String>, out: &mut Vec<Generated>) {
    let named = matches!(
        n.kind(),
        "class_definition" | "object_definition" | "trait_definition"
    );
    let name = n
        .child_by_field_name("name")
        .map(|x| text(x, src).to_string())
        .filter(|_| named);
    if let Some(name) = &name {
        scope.push(name.clone());
        let is_case = n.kind() == "class_definition"
            && n.children(&mut n.walk())
                .any(|x| !x.is_named() && text(x, src) == "case");
        if is_case {
            let owner = scope.join("::");
            let params: Vec<(String, String)> = n
                .child_by_field_name("class_parameters")
                .map(|ps| {
                    let mut c = ps.walk();
                    ps.named_children(&mut c)
                        .filter(|p| p.kind() == "class_parameter")
                        .filter_map(|p| {
                            Some((
                                text(p.child_by_field_name("name")?, src).to_string(),
                                p.child_by_field_name("type")
                                    .map(|t| text(t, src).to_string())
                                    .unwrap_or_default(),
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let near = range(n);
            let attr = "derive:scala.case";
            let list: Vec<String> =
                params.iter().map(|(p, t)| format!("{p}: {t}")).collect();
            let defaults: Vec<String> = params
                .iter()
                .map(|(p, t)| format!("{p}: {t} = this.{p}"))
                .collect();
            for (m, variant, sig) in [
                (
                    "copy",
                    DefVariant::InherentMethod,
                    format!("def copy({}): {name}", defaults.join(", ")),
                ),
                (
                    "apply",
                    DefVariant::StaticMethod,
                    format!("def apply({}): {name}", list.join(", ")),
                ),
                (
                    "unapply",
                    DefVariant::StaticMethod,
                    format!("def unapply(x: {name}): Option[Any]"),
                ),
                (
                    "equals",
                    DefVariant::InherentMethod,
                    "override def equals(that: Any): Boolean".into(),
                ),
                (
                    "hashCode",
                    DefVariant::InherentMethod,
                    "override def hashCode(): Int".into(),
                ),
                (
                    "toString",
                    DefVariant::InherentMethod,
                    "override def toString(): String".into(),
                ),
            ] {
                out.push(member(&owner, "::", m, variant, sig, attr, near, near));
            }
        }
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        scala_walk(child, src, scope, out);
    }
    if name.is_some() {
        scope.pop();
    }
}

// ---------------------------------------------------------------------
// C#: positional records.
// ---------------------------------------------------------------------

/// The primary constructor, `Deconstruct`, `ToString`, `Equals`,
/// `GetHashCode` and `PrintMembers` of every positional `record`.
pub(crate) fn csharp(root: Node, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut scope = Vec::new();
    // A file-scoped `namespace A.B;` heads every name after it.
    let mut c = root.walk();
    if let Some(ns) = root
        .children(&mut c)
        .find(|x| x.kind() == "file_scoped_namespace_declaration")
        .and_then(|x| x.child_by_field_name("name"))
    {
        scope.push(text(ns, src).to_string());
    }
    csharp_walk(root, src, &mut scope, &mut out);
    let declared = declared(facts, ".", false);
    emit(facts, src, out, &declared, false);
}

fn csharp_walk(n: Node, src: &[u8], scope: &mut Vec<String>, out: &mut Vec<Generated>) {
    let pushes = matches!(
        n.kind(),
        "namespace_declaration"
            | "class_declaration"
            | "struct_declaration"
            | "record_declaration"
            | "record_struct_declaration"
            | "interface_declaration"
    );
    let name = n
        .child_by_field_name("name")
        .map(|x| text(x, src).to_string())
        .filter(|_| pushes);
    if let Some(name) = &name {
        scope.push(name.clone());
        let params =
            (matches!(n.kind(), "record_declaration" | "record_struct_declaration"))
                .then(|| {
                    let mut c = n.walk();
                    n.children(&mut c).find(|x| x.kind() == "parameter_list")
                })
                .flatten();
        if let Some(ps) = params {
            let owner = scope.join(".");
            let list: Vec<(String, String)> = {
                let mut c = ps.walk();
                ps.named_children(&mut c)
                    .filter(|p| p.kind() == "parameter")
                    .filter_map(|p| {
                        Some((
                            text(p.child_by_field_name("name")?, src).to_string(),
                            p.child_by_field_name("type")
                                .map(|t| text(t, src).to_string())
                                .unwrap_or_default(),
                        ))
                    })
                    .collect()
            };
            let near = range(n);
            let attr = "derive:csharp.record";
            let ctor: Vec<String> =
                list.iter().map(|(p, t)| format!("{t} {p}")).collect();
            let outs: Vec<String> =
                list.iter().map(|(p, t)| format!("out {t} {p}")).collect();
            for (m, variant, sig) in [
                (name.as_str(), DefVariant::Constructor, format!("public {name}({})", ctor.join(", "))),
                ("Deconstruct", DefVariant::InherentMethod, format!("public void Deconstruct({})", outs.join(", "))),
                ("ToString", DefVariant::InherentMethod, "public override string ToString()".into()),
                ("Equals", DefVariant::InherentMethod, format!("public virtual bool Equals({name}? other)")),
                ("GetHashCode", DefVariant::InherentMethod, "public override int GetHashCode()".into()),
                ("PrintMembers", DefVariant::InherentMethod, "protected virtual bool PrintMembers(System.Text.StringBuilder builder)".into()),
            ] {
                out.push(member(&owner, ".", m, variant, sig, attr, near, near));
            }
        }
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        csharp_walk(child, src, scope, out);
    }
    if name.is_some() {
        scope.pop();
    }
}

// ---------------------------------------------------------------------
// Groovy: properties and `groovy.transform` AST transforms.
// ---------------------------------------------------------------------

/// A class field declared with no access modifier is a property: Groovy
/// generates `getX`/`isX` and, unless it is `final`, `setX`. The
/// `groovy.transform` annotations add constructors (`@Canonical`,
/// `@TupleConstructor`, `@Immutable`), `toString`, `equals`/`hashCode`,
/// and `@Builder`'s `builder()` and builder class.
pub(crate) fn groovy(root: Node, src: &[u8], facts: &mut FileFacts) {
    let mut out = Vec::new();
    let mut scope = Vec::new();
    let mut transforms = false;
    let mut c = root.walk();
    for x in root.children(&mut c) {
        match x.kind() {
            "package_declaration" => {
                let t = text(x, src)
                    .trim_start_matches("package")
                    .trim()
                    .trim_end_matches(';')
                    .trim();
                if !t.is_empty() {
                    scope.push(t.to_string());
                }
            }
            "import_declaration" => {
                transforms |= text(x, src).contains("groovy.transform");
            }
            _ => {}
        }
    }
    groovy_walk(root, src, &mut scope, transforms, &mut out);
    let declared = declared(facts, ".", false);
    emit(facts, src, out, &declared, false);
}

fn groovy_walk(
    n: Node,
    src: &[u8],
    scope: &mut Vec<String>,
    transforms: bool,
    out: &mut Vec<Generated>,
) {
    let is_class = n.kind() == "class_declaration";
    let name = n
        .child_by_field_name("name")
        .map(|x| text(x, src).to_string())
        .filter(|_| {
            is_class || matches!(n.kind(), "interface_declaration" | "enum_declaration")
        });
    if let Some(name) = &name {
        scope.push(name.clone());
        if is_class && let Some(body) = n.child_by_field_name("body") {
            groovy_class(n, body, name, &scope.join("."), src, transforms, out);
        }
    }
    let mut c = n.walk();
    for child in n.children(&mut c) {
        groovy_walk(child, src, scope, transforms, out);
    }
    if name.is_some() {
        scope.pop();
    }
}

fn groovy_class(
    class: Node,
    body: Node,
    name: &str,
    owner: &str,
    src: &[u8],
    transforms: bool,
    out: &mut Vec<Generated>,
) {
    let body_r = range(body);
    let header = (class.start_byte() as u32, body_r.0);
    // Properties: (name, type, final, field range).
    let mut props: Vec<(String, String, bool, (u32, u32))> = Vec::new();
    let mut c = body.walk();
    for f in body
        .children(&mut c)
        .filter(|x| x.kind() == "field_declaration")
    {
        let decl_text = text(f, src);
        let head = f
            .child_by_field_name("type")
            .map(|t| &decl_text[..(t.start_byte() - f.start_byte())])
            .unwrap_or("");
        let words: Vec<&str> = head.split_whitespace().collect();
        if words
            .iter()
            .any(|w| matches!(*w, "private" | "protected" | "public" | "static"))
        {
            continue;
        }
        let is_final = words.contains(&"final");
        let ty = f
            .child_by_field_name("type")
            .map(|t| text(t, src).to_string())
            .unwrap_or_default();
        let mut dc = f.walk();
        for d in f
            .children(&mut dc)
            .filter(|x| x.kind() == "variable_declarator")
        {
            if let Some(n) = d.child_by_field_name("name") {
                props.push((text(n, src).to_string(), ty.clone(), is_final, range(f)));
            }
        }
    }
    for (p, ty, is_final, near) in &props {
        let attr = "derive:groovy.property";
        let stem = cap(p);
        out.push(member(
            owner,
            ".",
            &format!("get{stem}"),
            DefVariant::InherentMethod,
            format!("{ty} get{stem}()"),
            attr,
            *near,
            body_r,
        ));
        if ty == "boolean" {
            out.push(member(
                owner,
                ".",
                &format!("is{stem}"),
                DefVariant::InherentMethod,
                format!("boolean is{stem}()"),
                attr,
                *near,
                body_r,
            ));
        }
        if !is_final {
            out.push(member(
                owner,
                ".",
                &format!("set{stem}"),
                DefVariant::InherentMethod,
                format!("void set{stem}({ty} {p})"),
                attr,
                *near,
                body_r,
            ));
        }
    }
    // `groovy.transform` annotations, by their last segment.
    let anns: Vec<String> = {
        let mut c = class.walk();
        class
            .children(&mut c)
            .filter(|x| x.kind() == "annotation")
            .filter_map(|a| a.child_by_field_name("name"))
            .map(|n| {
                let t = text(n, src);
                t.rsplit('.').next().unwrap_or(t).to_string()
            })
            .collect()
    };
    let qualified_transform = {
        let mut c = class.walk();
        class.children(&mut c).any(|x| {
            x.kind() == "annotation" && text(x, src).contains("groovy.transform")
        })
    };
    if !(transforms || qualified_transform) {
        return;
    }
    let has = |a: &str| anns.iter().any(|x| x == a);
    let all: Vec<String> = props
        .iter()
        .map(|(p, t, _, _)| format!("{t} {p}"))
        .collect();
    if has("Canonical")
        || has("TupleConstructor")
        || has("Immutable")
        || has("MapConstructor")
    {
        let attr = "derive:groovy.TupleConstructor";
        out.push(member(
            owner,
            ".",
            name,
            DefVariant::Constructor,
            format!("{name}({})", all.join(", ")),
            attr,
            header,
            body_r,
        ));
    }
    if has("Canonical") || has("ToString") || has("Immutable") {
        out.push(member(
            owner,
            ".",
            "toString",
            DefVariant::InherentMethod,
            "String toString()".into(),
            "derive:groovy.ToString",
            header,
            body_r,
        ));
    }
    if has("Canonical") || has("EqualsAndHashCode") || has("Immutable") {
        for (m, sig) in [
            ("equals", "boolean equals(Object other)"),
            ("hashCode", "int hashCode()"),
            ("canEqual", "boolean canEqual(Object other)"),
        ] {
            out.push(member(
                owner,
                ".",
                m,
                DefVariant::InherentMethod,
                sig.into(),
                "derive:groovy.EqualsAndHashCode",
                header,
                body_r,
            ));
        }
    }
    if has("Builder") {
        let attr = "derive:groovy.Builder";
        let bclass = format!("{name}Builder");
        let bqn = format!("{owner}.{bclass}");
        out.push(member(
            owner,
            ".",
            "builder",
            DefVariant::StaticMethod,
            format!("static {bclass} builder()"),
            attr,
            header,
            body_r,
        ));
        for (p, t, _, near) in &props {
            out.push(member(
                &bqn,
                ".",
                p,
                DefVariant::InherentMethod,
                format!("{bclass} {p}({t} {p})"),
                attr,
                *near,
                body_r,
            ));
        }
        out.push(member(
            &bqn,
            ".",
            "build",
            DefVariant::InherentMethod,
            format!("{name} build()"),
            attr,
            header,
            body_r,
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::LanguagePlugin;

    fn synthetic(plugin: &dyn LanguagePlugin, path: &str, src: &str) -> Vec<String> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&plugin.ts_language()).unwrap();
        let tree = parser.parse(src, None).unwrap();
        let facts = plugin.extract(
            &crate::ExtractCtx::plain(),
            cgg_core::FileId::new(0),
            std::path::Path::new(path),
            &tree,
            src.as_bytes(),
        );
        let mut v: Vec<String> = facts
            .definitions
            .into_iter()
            .filter(|d| d.attributes.iter().any(|a| a.starts_with("derive:")))
            .map(|d| d.qualified_name)
            .collect();
        v.sort();
        v
    }

    #[test]
    fn kotlin_data_class_members() {
        let n = synthetic(
            &crate::plugins::kotlin::KotlinPlugin,
            "a.kt",
            "data class U(val id: String, var name: String) {\n  override fun toString() = id\n}\nclass Plain(val x: Int)\n",
        );
        assert_eq!(
            n,
            [
                "U.component1",
                "U.component2",
                "U.copy",
                "U.equals",
                "U.hashCode"
            ]
        );
    }

    #[test]
    fn scala_case_class_members() {
        let n = synthetic(
            &crate::plugins::scala::ScalaPlugin,
            "a.scala",
            "object M { case class U(id: String) }\nclass Plain(x: Int)\n",
        );
        assert_eq!(
            n,
            [
                "M::U::apply",
                "M::U::copy",
                "M::U::equals",
                "M::U::hashCode",
                "M::U::toString",
                "M::U::unapply"
            ]
        );
    }

    #[test]
    fn csharp_positional_record_members() {
        let n = synthetic(
            &crate::plugins::csharp::CSharpPlugin,
            "a.cs",
            "namespace N { public record U(string Id); public record V { public string X { get; init; } } }\n",
        );
        assert_eq!(
            n,
            [
                "N.U.Deconstruct",
                "N.U.Equals",
                "N.U.GetHashCode",
                "N.U.PrintMembers",
                "N.U.ToString",
                "N.U.U"
            ]
        );
    }

    #[test]
    fn groovy_properties_and_transforms() {
        let n = synthetic(
            &crate::plugins::groovy::GroovyPlugin,
            "a.groovy",
            "import groovy.transform.ToString\n@ToString class U {\n  String name\n  final int id = 1\n  private String hidden\n  static String S\n  String getName() { name }\n}\n",
        );
        assert_eq!(n, ["U.getId", "U.setName", "U.toString"]);
    }

    #[test]
    fn arity_counts_top_level_parameters() {
        assert_eq!(arity_of("fun f()"), 0);
        assert_eq!(arity_of("fun copy(a: Map<K, V> = x, b: Int = 1): T"), 2);
        assert_eq!(arity_of("void Deconstruct(out string A)"), 1);
    }
}
