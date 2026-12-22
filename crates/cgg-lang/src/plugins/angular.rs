//! Decorated TypeScript classes a dependency-injection container builds,
//! and Angular's templates, read after the TypeScript walk.
//!
//! - **Injector-constructed classes**: a class decorated `@Injectable`,
//!   `@Component`, `@Controller`, … is recorded as an attributed container
//!   (`cgg_core::frameworks::rules::CLASS_ANNOTATION_MARKERS`), so the rule
//!   whose container it is (`angular`, `nestjs-di`, `inversify`, …) roots
//!   its constructor, which only the injector calls.
//! - **Templates**: a `@Component`'s template (the `templateUrl` file
//!   beside it, or the inline `template`) and the `host` bindings of a
//!   component or directive call the class's members: event bindings
//!   (`(click)="save()"`) on user events, and the expressions change
//!   detection evaluates (`{{ label(x) }}`, `[disabled]="busy()"`,
//!   `*ngIf="canEdit()"`, `@if (canEdit()) {`) on every render. Each call
//!   or read of a member the class declares, written bare (`save()`,
//!   `total`, `[displayWith]="displayFn"`; never `form.reset()`), is a
//!   [`cgg_core::MarkupBinding`] of kind `angular`: an entry of the
//!   `angular-template` rule, never an edge.
//!
//! A structural reader, not a template parser: it looks at attribute
//! values, `{{ … }}` interpolations and `@`-block conditions.

use std::path::Path;

use cgg_core::{DefVariant, FileFacts, MarkupBinding};

use crate::TreeFiles;
use tree_sitter::{Node, Tree};

/// Markup kind of the bindings this module records.
pub(crate) const KIND: &str = "angular";

/// Templates larger than this are not read (generated or vendored).
const MAX_TEMPLATE_BYTES: u64 = 2 * 1024 * 1024;

/// The event key of a binding change detection evaluates (interpolation,
/// property, structural and control-flow expressions).
const RENDER_EVENT: &str = "render";

/// Records the injector-built classes of a file, and, where it imports
/// `@angular/core`, what their templates call.
pub(crate) fn collect(
    tree: &Tree,
    source: &[u8],
    path: &Path,
    tree_files: Option<&TreeFiles>,
    facts: &mut FileFacts,
) {
    // A marker decorator is imported by name (`import { Injectable } from
    // '@nestjs/common'`), or written through a namespace import: a file
    // whose text has none is not walked.
    if !names_a_marker(source) {
        return;
    }
    let angular = facts
        .imports
        .iter()
        .any(|i| i.path == "@angular/core" || i.path.starts_with("@angular/core/"));
    let mut classes: Vec<Node> = Vec::new();
    find_classes(tree.root_node(), &mut classes);
    for class in classes {
        let Some(name) = class
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .filter(|n| !n.is_empty())
        else {
            continue;
        };
        let decorators = decorators_of(class);
        let markers: Vec<String> = decorators
            .iter()
            .filter_map(|d| d.utf8_text(source).ok())
            .filter(|t| {
                cgg_core::frameworks::rules::is_class_annotation_marker("typescript", t)
            })
            .map(|t| decorator_name(t).to_string())
            .collect();
        if markers.is_empty() {
            continue;
        }
        facts
            .attributed_containers
            .push(cgg_core::AttributedContainer {
                start_byte: class.start_byte() as u32,
                end_byte: class.end_byte() as u32,
                attributes: markers,
                owner: name.to_string(),
            });
        if !angular {
            continue;
        }
        for d in &decorators {
            let Some(text) = d.utf8_text(source).ok() else {
                continue;
            };
            let verb = decorator_name(text);
            if !matches!(verb, "Component" | "Directive") {
                continue;
            }
            let Some(obj) = decorator_object(*d) else {
                continue;
            };
            read_metadata(
                obj,
                source,
                path,
                tree_files,
                class,
                name,
                verb == "Component",
                facts,
            );
        }
    }
}

/// Whether the text writes a class decorator some rule's container builds
/// classes by (`@Injectable(`, `@core.Component(`).
fn names_a_marker(source: &[u8]) -> bool {
    use std::sync::LazyLock;
    static MARKER: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
        let names = cgg_core::frameworks::rules::CLASS_ANNOTATION_MARKERS
            .iter()
            .find(|(l, _)| *l == "typescript")
            .map(|(_, n)| n.join("|"))
            .unwrap_or_default();
        regex::bytes::Regex::new(&format!(r"@(?:[\w$]+\.)*(?:{names})\b"))
            .expect("marker names are plain words")
    });
    MARKER.is_match(source)
}

/// Every class declaration of the tree, in source order.
fn find_classes<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let mut c = node.walk();
    for child in node.named_children(&mut c) {
        if matches!(
            child.kind(),
            "class_declaration" | "abstract_class_declaration"
        ) {
            out.push(child);
        }
        find_classes(child, out);
    }
}

/// A class's decorators: its own, and an `export`'s written before it
/// (`@Component({…}) export class C {}`).
fn decorators_of(class: Node) -> Vec<Node> {
    let mut out = Vec::new();
    if let Some(p) = class.parent().filter(|p| p.kind() == "export_statement") {
        let mut c = p.walk();
        out.extend(p.named_children(&mut c).filter(|n| n.kind() == "decorator"));
    }
    let mut c = class.walk();
    out.extend(
        class
            .named_children(&mut c)
            .filter(|n| n.kind() == "decorator"),
    );
    out
}

/// `Component` of `@Component({…})`, `@core.Component(…)`.
fn decorator_name(text: &str) -> &str {
    let t = text.trim().trim_start_matches('@');
    let t = t.split(['(', '<']).next().unwrap_or(t).trim();
    t.rsplit('.').next().unwrap_or(t)
}

/// The metadata object of `@Component({…})`.
fn decorator_object(decorator: Node) -> Option<Node> {
    let mut c = decorator.walk();
    let call = decorator
        .named_children(&mut c)
        .find(|n| n.kind() == "call_expression")?;
    let args = call.child_by_field_name("arguments")?;
    let mut ac = args.walk();
    args.named_children(&mut ac).find(|n| n.kind() == "object")
}

/// The text of a string or template-literal value, with its first line
/// (1-based) in the file. A template literal with substitutions is read
/// as written.
fn string_value(v: Node, source: &[u8]) -> Option<(String, u32)> {
    if !matches!(v.kind(), "string" | "template_string") {
        return None;
    }
    let raw = v.utf8_text(source).ok()?;
    let inner = raw
        .get(1..raw.len().saturating_sub(1))
        .unwrap_or("")
        .to_string();
    Some((inner, v.start_position().row as u32 + 1))
}

fn key_text(k: Node, source: &[u8]) -> Option<String> {
    let t = k.utf8_text(source).ok()?;
    Some(
        t.trim_matches(|c| c == '\'' || c == '"' || c == '`')
            .to_string(),
    )
}

/// What a template's expressions can name of their component.
#[derive(Default)]
pub(crate) struct Members {
    /// Its methods, getters and function-valued fields.
    own: Vec<String>,
    /// Its fields and constructor parameter properties, with the class
    /// each is declared as.
    typed: Vec<(String, String)>,
}

/// The fields of `class` declared as another class: `store: Store`,
/// `constructor(public store: Store)`, `store = inject(Store)`, `user?:
/// User | null`. A generic, a union of two classes or an array names no
/// one class.
fn typed_fields(class: Node, source: &[u8]) -> Vec<(String, String)> {
    let Some(body) = class.child_by_field_name("body") else {
        return Vec::new();
    };
    let text = |n: Node| n.utf8_text(source).unwrap_or("").trim().to_string();
    let class_like =
        |t: &str| t.starts_with(|c: char| c.is_ascii_uppercase()) && is_plain_name(t);
    let annotated = |n: Node| -> Option<String> {
        let t = text(n.child_by_field_name("type")?);
        let mut named = t
            .trim_start_matches(':')
            .split('|')
            .map(str::trim)
            .filter(|p| !matches!(*p, "null" | "undefined"));
        let one = named.next()?.to_string();
        (named.next().is_none() && class_like(&one)).then_some(one)
    };
    let mut out = Vec::new();
    let mut c = body.walk();
    for member in body.named_children(&mut c) {
        match member.kind() {
            "public_field_definition" => {
                let Some(name) = member.child_by_field_name("name").map(text) else {
                    continue;
                };
                let injected = || {
                    let v = member.child_by_field_name("value")?;
                    let callee = text(v.child_by_field_name("function")?);
                    let args = v.child_by_field_name("arguments")?;
                    let first = text(args.named_child(0)?);
                    (callee == "inject" && class_like(&first)).then_some(first)
                };
                if let Some(t) = annotated(member).or_else(injected) {
                    out.push((name, t));
                }
            }
            "method_definition"
                if member
                    .child_by_field_name("name")
                    .is_some_and(|n| text(n) == "constructor") =>
            {
                let Some(params) = member.child_by_field_name("parameters") else {
                    continue;
                };
                let mut pc = params.walk();
                for p in params.named_children(&mut pc) {
                    // Only a parameter with a modifier is a field.
                    let mut mc = p.walk();
                    let property = p.children(&mut mc).any(|m| {
                        matches!(m.kind(), "accessibility_modifier" | "readonly")
                    });
                    if let Some(name) = p
                        .child_by_field_name("pattern")
                        .filter(|_| property)
                        .map(text)
                        && let Some(t) = annotated(p)
                    {
                        out.push((name, t));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

fn is_plain_name(t: &str) -> bool {
    !t.is_empty()
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Names a template binds itself (`*ngFor="let store of stores"`, `@for
/// (store of stores; …)`, `#store`, `… as store`, `@let store = …`),
/// which hide the component's field of that name.
fn template_locals(text: &str) -> Vec<&str> {
    use std::sync::LazyLock;
    static LOCAL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"\b(?:let|as)[\s-]+([\w$]+)|\s#([\w$]+)|@for\s*\(\s*([\w$]+)\s+of\b",
        )
        .expect("a constant pattern")
    });
    LOCAL
        .captures_iter(text)
        .filter_map(|c| c.iter().skip(1).flatten().next().map(|m| m.as_str()))
        .collect()
}

/// Reads a `@Component`/`@Directive` metadata object's `templateUrl`,
/// `template` and `host`.
fn read_metadata(
    obj: Node,
    source: &[u8],
    path: &Path,
    tree_files: Option<&TreeFiles>,
    class: Node,
    class_name: &str,
    component: bool,
    facts: &mut FileFacts,
) {
    let members = Members {
        own: members_of(facts, class_name),
        typed: typed_fields(class, source),
    };
    if members.own.is_empty() && members.typed.is_empty() {
        return;
    }
    let mut out: Vec<MarkupBinding> = Vec::new();
    let mut c = obj.walk();
    for pair in obj.named_children(&mut c).filter(|n| n.kind() == "pair") {
        let (Some(k), Some(v)) = (
            pair.child_by_field_name("key"),
            pair.child_by_field_name("value"),
        ) else {
            continue;
        };
        let Some(key) = key_text(k, source) else {
            continue;
        };
        match key.as_str() {
            "templateUrl" if component => {
                let Some((rel, _)) = string_value(v, source) else {
                    continue;
                };
                let Some(text) = read_sibling(path, &rel, tree_files) else {
                    continue;
                };
                read_template(&text, 1, &members, &mut out);
            }
            "template" if component => {
                if let Some((text, line)) = string_value(v, source) {
                    read_template(&text, line, &members, &mut out);
                }
            }
            "host" if v.kind() == "object" => {
                let mut hc = v.walk();
                for hp in v.named_children(&mut hc).filter(|n| n.kind() == "pair") {
                    let (Some(hk), Some(hv)) = (
                        hp.child_by_field_name("key"),
                        hp.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    let (Some(attr), Some((expr, line))) =
                        (key_text(hk, source), string_value(hv, source))
                    else {
                        continue;
                    };
                    binding(&attr, &expr, line, &members, &mut out);
                }
            }
            _ => {}
        }
    }
    for b in out {
        if !facts.markup_bindings.contains(&b) {
            facts.markup_bindings.push(b);
        }
    }
}

/// The members of `class` a template can reach, by simple name: methods,
/// getters and function-valued fields.
fn members_of(facts: &FileFacts, class: &str) -> Vec<String> {
    let prefix = format!("{class}.");
    facts
        .definitions
        .iter()
        .filter(|d| {
            d.qualified_name
                .strip_prefix(&prefix)
                .is_some_and(|rest| !rest.contains('.'))
                && d.variant != DefVariant::Constructor
        })
        .map(|d| d.simple_name.clone())
        .collect()
}

/// The `templateUrl` file, relative to the component's file: read only
/// when the walk admitted it (`TreeFiles::admit`), so a URL climbing out of
/// the tree, an ignored file or a symlink leaving the tree reads nothing.
fn read_sibling(
    path: &Path,
    rel: &str,
    tree_files: Option<&TreeFiles>,
) -> Option<String> {
    let rel = rel.trim();
    if rel.is_empty() || rel.contains("://") || Path::new(rel).is_absolute() {
        return None;
    }
    tree_files?.read_text(&path.parent()?.join(rel), MAX_TEMPLATE_BYTES)
}

/// Reads a template's bindings; `first_line` is the line its text starts
/// on in the file it was read from.
pub(crate) fn read_template(
    text: &str,
    first_line: u32,
    members: &Members,
    out: &mut Vec<MarkupBinding>,
) {
    let hidden = template_locals(text);
    let shown;
    let members = if members
        .typed
        .iter()
        .any(|(f, _)| hidden.contains(&f.as_str()))
    {
        shown = Members {
            own: members.own.clone(),
            typed: members
                .typed
                .iter()
                .filter(|(f, _)| !hidden.contains(&f.as_str()))
                .cloned()
                .collect(),
        };
        &shown
    } else {
        members
    };
    let line_at = |at: usize| first_line + text[..at].matches('\n').count() as u32;
    let bytes = text.as_bytes();
    // Attribute values inside tags.
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_alphabetic()) {
            let end = tag_end(bytes, i + 1);
            for (attr, value, at) in tag_attributes(text, i + 1, end) {
                binding(attr, value, line_at(at), members, out);
            }
            i = end;
            continue;
        }
        // `{{ expr }}`
        if bytes[i] == b'{' && bytes.get(i + 1) == Some(&b'{') {
            if let Some(close) = text[i + 2..].find("}}") {
                let expr = &text[i + 2..i + 2 + close];
                binding("{{}}", expr, line_at(i), members, out);
                i += 2 + close + 2;
                continue;
            }
        }
        // `@if (expr) {`, `@for (x of xs(); track x.id)`, `@switch (e)`,
        // `@defer (when ready())`, `@let v = expr;`
        if bytes[i] == b'@' && bytes.get(i + 1).is_some_and(|b| b.is_ascii_lowercase()) {
            let word: String = text[i + 1..]
                .chars()
                .take_while(|c| c.is_ascii_alphabetic())
                .collect();
            let rest = &text[i + 1 + word.len()..];
            let trimmed = rest.trim_start();
            let lead = rest.len() - trimmed.len();
            if word == "let" {
                if let Some(semi) = trimmed.find(';') {
                    binding("@let", &trimmed[..semi], line_at(i), members, out);
                }
            } else if matches!(
                word.as_str(),
                "if" | "for" | "switch" | "case" | "defer" | "else"
            ) && trimmed.starts_with('(')
            {
                if let Some(close) = matching_paren(trimmed) {
                    let expr = &trimmed[1..close];
                    binding(&format!("@{word}"), expr, line_at(i), members, out);
                    i += 1 + word.len() + lead + close;
                    continue;
                }
            }
        }
        i += 1;
    }
}

/// Where a tag opened at `from` ends (its `>` outside quotes).
fn tag_end(bytes: &[u8], from: usize) -> usize {
    let mut q: Option<u8> = None;
    let mut i = from;
    while i < bytes.len() {
        match (q, bytes[i]) {
            (None, b'"' | b'\'') => q = Some(bytes[i]),
            (Some(c), b) if b == c => q = None,
            (None, b'>') => return i + 1,
            _ => {}
        }
        i += 1;
    }
    bytes.len()
}

/// The quoted `name="value"` attributes of a tag's text, with the byte
/// offset of each name.
fn tag_attributes(text: &str, from: usize, to: usize) -> Vec<(&str, &str, usize)> {
    let mut out = Vec::new();
    let b = text.as_bytes();
    let mut i = from;
    while i < to {
        if b[i].is_ascii_whitespace() {
            let s = i + 1;
            let mut j = s;
            while j < to && !b[j].is_ascii_whitespace() && b[j] != b'=' && b[j] != b'>' {
                j += 1;
            }
            let name = &text[s..j];
            let mut k = j;
            while k < to && b[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < to && b[k] == b'=' && !name.is_empty() {
                k += 1;
                while k < to && b[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < to && (b[k] == b'"' || b[k] == b'\'') {
                    let q = b[k];
                    if let Some(end) = text[k + 1..to].find(q as char) {
                        out.push((name, &text[k + 1..k + 1 + end], s));
                        i = k + 1 + end + 1;
                        continue;
                    }
                }
            }
            i = j.max(i + 1);
            continue;
        }
        i += 1;
    }
    out
}

/// The index of the `)` closing the `(` at 0.
fn matching_paren(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    let mut q: Option<char> = None;
    for (i, c) in s.char_indices() {
        match (q, c) {
            (None, '"' | '\'' | '`') => q = Some(c),
            (Some(x), c) if c == x => q = None,
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// The event key of an attribute: `(click)`/`on-click` for an event
/// binding, [`RENDER_EVENT`] for one change detection evaluates, `None`
/// for a plain attribute or a two-way binding (which names a property).
fn event_of(attr: &str) -> Option<String> {
    if attr.starts_with("[(") || attr.starts_with("bindon-") {
        return None;
    }
    if attr.starts_with('(') && attr.ends_with(')') {
        return Some(attr.to_string());
    }
    if let Some(e) = attr.strip_prefix("on-") {
        return Some(format!("({e})"));
    }
    if (attr.starts_with('[') && attr.ends_with(']'))
        || attr.starts_with("bind-")
        || attr.starts_with('*')
        || attr == "{{}}"
        || attr.starts_with('@')
    {
        return Some(RENDER_EVENT.to_string());
    }
    None
}

/// Records the members `expr` reaches under the attribute `attr`.
fn binding(
    attr: &str,
    expr: &str,
    line: u32,
    members: &Members,
    out: &mut Vec<MarkupBinding>,
) {
    let Some(event) = event_of(attr) else {
        // An interpolated plain attribute (`title="{{ label() }}"`).
        if expr.contains("{{") {
            let mut rest = expr;
            while let Some(s) = rest.find("{{") {
                let Some(e) = rest[s + 2..].find("}}") else {
                    break;
                };
                binding("{{}}", &rest[s + 2..s + 2 + e], line, members, out);
                rest = &rest[s + 2 + e + 2..];
            }
        }
        return;
    };
    for path in read_paths(expr) {
        // `save()`, or `store.save()` through a field declared `Store`:
        // the handler `Store.save`.
        let handler = match path.split_once('.') {
            None if members.own.iter().any(|m| m == &path) => path,
            Some((field, member)) => {
                let Some((_, class)) = members.typed.iter().find(|(f, _)| f == field)
                else {
                    continue;
                };
                format!("{class}.{member}")
            }
            None => continue,
        };
        let b = MarkupBinding {
            kind: KIND.into(),
            event: event.clone(),
            handler,
            line,
        };
        if !out.contains(&b) {
            out.push(b);
        }
    }
}

/// The members an expression reads: a name without a receiver, a call
/// (`save()`), a getter (`total`) or a method handed on (`[displayWith]=
/// "displayFn"`, `trackBy: byId`), and the first member read of one
/// (`store.save()`, `user?.name` as `user.name`), `this.` dropped; nothing
/// deeper (`a.b.c()` is `a.b`). String literals and pipe names (`| date`)
/// are skipped.
fn read_paths(expr: &str) -> Vec<String> {
    let b = expr.as_bytes();
    let mut out: Vec<String> = Vec::new();
    // How many names precede the current one in its path, and the first.
    let mut depth = 0usize;
    let mut head = String::new();
    let mut i = 0;
    let mut after_pipe = false;
    while i < b.len() {
        let c = b[i];
        if c == b'\'' || c == b'"' || c == b'`' {
            i += 1;
            while i < b.len() && b[i] != c {
                i += 1;
            }
            i += 1;
            continue;
        }
        if c == b'|' && b.get(i + 1) != Some(&b'|') && (i == 0 || b[i - 1] != b'|') {
            after_pipe = true;
            i += 1;
            continue;
        }
        if c.is_ascii_alphabetic() || c == b'_' || c == b'$' {
            let s = i;
            while i < b.len()
                && (b[i].is_ascii_alphanumeric() || b[i] == b'_' || b[i] == b'$')
            {
                i += 1;
            }
            let name = &expr[s..i];
            let mut p = s;
            while p > 0 && b[p - 1] == b' ' {
                p -= 1;
            }
            let receiver = p > 0 && b[p - 1] == b'.';
            // What the dot follows: a name (`a.b`, `a?.b`, `a!.b`), or a
            // call or an element, whose value is no field.
            let mut q = p.saturating_sub(1);
            while receiver && q > 0 && matches!(b[q - 1], b'?' | b'!') {
                q -= 1;
            }
            let of_name = receiver
                && q > 0
                && (b[q - 1].is_ascii_alphanumeric() || matches!(b[q - 1], b'_' | b'$'));
            let pipe = after_pipe;
            after_pipe = false;
            if pipe {
                depth = 2;
                continue;
            }
            depth = match (receiver, of_name) {
                (false, _) => 0,
                (true, true) => depth + 1,
                (true, false) => 2,
            };
            if depth == 0 && name == "this" {
                // The next name is the component's own: `this.save()`.
                let rest = expr[i..].trim_start_matches(['?', '!']);
                if let Some(after) = rest.strip_prefix('.') {
                    let from = i + expr[i..].len() - after.len();
                    let end = from
                        + after
                            .bytes()
                            .take_while(|c| {
                                c.is_ascii_alphanumeric() || matches!(c, b'_' | b'$')
                            })
                            .count();
                    head = expr[from..end].to_string();
                    i = end;
                    if !head.is_empty() && !out.contains(&head) {
                        out.push(head.clone());
                    }
                }
                continue;
            }
            let path = match depth {
                0 => {
                    head = name.to_string();
                    head.clone()
                }
                1 => format!("{head}.{name}"),
                _ => continue,
            };
            if head.starts_with('$') {
                continue;
            }
            if !out.contains(&path) {
                out.push(path);
            }
            continue;
        }
        if !c.is_ascii_whitespace() {
            after_pipe = false;
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str, m: &[&str]) -> Vec<(String, String)> {
        let members = Members {
            own: m.iter().map(|s| s.to_string()).collect(),
            typed: vec![("store".into(), "Store".into())],
        };
        let mut out = Vec::new();
        read_template(text, 1, &members, &mut out);
        out.into_iter().map(|b| (b.event, b.handler)).collect()
    }

    #[test]
    fn event_bindings_name_the_members_called_bare() {
        let got = read(
            r#"<form (ngSubmit)="form.valid && onSubmit()" (keyup.enter)="dialogRef.close(); reset()">"#,
            &["onSubmit", "reset", "close"],
        );
        assert_eq!(
            got,
            vec![
                ("(ngSubmit)".to_string(), "onSubmit".to_string()),
                ("(keyup.enter)".to_string(), "reset".to_string()),
            ]
        );
    }

    #[test]
    fn render_expressions_name_calls_and_getters() {
        let got = read(
            "<p [disabled]=\"isBusy()\" title=\"{{ label() }}\">{{ total | number }}</p>\n@if (canEdit()) { <b *ngFor=\"let x of xs(); trackBy: byId\"></b> }\n<i [(ngModel)]=\"value\" [displayWith]=\"displayFn\"></i>",
            &[
                "isBusy",
                "label",
                "total",
                "canEdit",
                "xs",
                "byId",
                "value",
                "number",
                "displayFn",
            ],
        );
        assert_eq!(
            got,
            vec![
                ("render".to_string(), "isBusy".to_string()),
                ("render".to_string(), "label".to_string()),
                ("render".to_string(), "total".to_string()),
                ("render".to_string(), "canEdit".to_string()),
                ("render".to_string(), "xs".to_string()),
                ("render".to_string(), "byId".to_string()),
                ("render".to_string(), "displayFn".to_string()),
            ]
        );
    }

    #[test]
    fn a_typed_fields_member_is_read_through_it() {
        let got = read(
            "<b (click)=\"store.save($event.target.value); this.own()\" [x]=\"store?.total | number\">{{ a.store.no() }} {{ store.deep.no() }} {{ f().save() }} {{ x | pipe: store.arg() }}</b>",
            &["own", "f"],
        );
        let names: Vec<&str> = got.iter().map(|(_, h)| h.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "Store.save",
                "own",
                "Store.total",
                "Store.deep",
                "f",
                "Store.arg"
            ]
        );
        // A template's own variable hides the field.
        assert!(
            read("<i *ngFor=\"let store of xs\">{{ store.save() }}</i>", &[]).is_empty()
        );
        assert!(
            read(
                "@for (store of xs; track store) { {{ store.save() }} }",
                &[]
            )
            .is_empty()
        );
    }

    #[test]
    fn decorator_names_drop_the_namespace_and_arguments() {
        assert_eq!(decorator_name("@Component({ selector: 'x' })"), "Component");
        assert_eq!(decorator_name("@core.Injectable()"), "Injectable");
    }
}
