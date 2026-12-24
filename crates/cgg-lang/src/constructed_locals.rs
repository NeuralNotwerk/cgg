//! PHP and Ruby locals whose class the code around them settles.
//!
//! Neither language declares a local's type, so `$m = new Mid(); $m->run()`
//! and `m = Mid.new; m.run` left the receiver untyped. A local whose value
//! is certainly the constructed object is recorded as a scoped type
//! ([`cgg_core::FileFacts::scoped_types`]) over the code where that holds:
//!
//! * every binding of the name in its function constructs one class: from
//!   the end of the first binding to the end of the function;
//! * otherwise, each construction written as a statement of its own: to
//!   the end of its block, or to the statement of that block in which the
//!   name is bound again (the whole statement: it may be a loop).
//!
//! A PHP closure's typed parameter (`function (Blueprint $t)`) and a
//! `catch (E $e)` variable have the class written there, read the same way.
//!
//! Anything else that binds the name (another parameter, a loop or `rescue`
//! variable, a destructuring, a reference) is a binding of unknown value.
//! A closure shares its function's names here, so a rebinding on either
//! side counts for both; a nested function, class or method is a scope of
//! its own, which an enclosing local's type never covers.

use std::collections::BTreeMap;

use cgg_core::{FileFacts, ScopedType};
use tree_sitter::Node;

use crate::plugins::ruby::facts::{chain as ruby_chain, mark_local};

struct Binding<'t> {
    /// The class of the value, when it is a construction or written.
    ty: Option<String>,
    start: u32,
    end: u32,
    /// The assignment or `catch` clause, for the block it binds in: read
    /// only when the name has other bindings ([`block_after`]).
    at: Option<Node<'t>>,
}

struct Frame<'t> {
    /// A closure: its bindings are its enclosing function's too.
    closure: bool,
    end: u32,
    bindings: BTreeMap<String, Vec<Binding<'t>>>,
    /// Nested functions and classes, whose names are their own.
    holes: Vec<(u32, u32)>,
    /// The function binds names cgg cannot see (`extract()`, `$$x`).
    opaque: bool,
}

/// Record the constructed locals of a parsed PHP or Ruby file.
pub fn record(lang: &str, root: Node, src: &[u8], facts: &mut FileFacts) {
    let _s = cgg_core::profile::span("extract::constructed-locals");
    // Nothing in the file gives a local a class.
    let text = std::str::from_utf8(src).unwrap_or("");
    let typed = ["new ", "catch", "fn", "function"];
    if lang == "php" && !typed.iter().any(|t| text.contains(t)) {
        return;
    }
    let mut out = Vec::new();
    let mut frames: Vec<(usize, Frame)> = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        // A token or a bare name: most of the tree, and none of it binds.
        if node.child_count() == 0 && !frames.is_empty() {
            if cursor.goto_next_sibling() {
                continue;
            }
        } else {
            if let Some(closure) = frame_kind(lang, node.kind()) {
                if !closure {
                    let hole = (node.start_byte() as u32, node.end_byte() as u32);
                    for (_, f) in &mut frames {
                        f.holes.push(hole);
                    }
                }
                frames.push((
                    node.id(),
                    Frame {
                        closure,
                        end: node.end_byte() as u32,
                        bindings: BTreeMap::new(),
                        holes: Vec::new(),
                        opaque: false,
                    },
                ));
            }
            visit(lang, node, src, &mut frames);
            if let Some(built) = built_field(lang, node, src) {
                facts.php_built_fields.push(built);
            }
            if cursor.goto_first_child() {
                continue;
            }
        }
        loop {
            if frames
                .last()
                .is_some_and(|(id, _)| *id == cursor.node().id())
                && let Some((_, f)) = frames.pop()
            {
                settle(f, &mut out);
            }
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.sort_by(|a: &ScopedType, b| {
                    (a.start_byte, a.end_byte, &a.name).cmp(&(
                        b.start_byte,
                        b.end_byte,
                        &b.name,
                    ))
                });
                // A Ruby local that holds what a chain of names yields.
                let (chains, mut built): (Vec<_>, Vec<_>) =
                    out.into_iter().partition(|t| t.type_name.starts_with('='));
                facts.scoped_types.append(&mut built);
                if let Some(ruby) = &mut facts.ruby {
                    ruby.locals = chains
                        .into_iter()
                        .map(|mut t| {
                            t.type_name.remove(0);
                            t
                        })
                        .collect();
                }
                return;
            }
        }
    }
}

/// PHP: `$this->own = new Tmpl()`, as the property and the class written.
fn built_field(lang: &str, node: Node, src: &[u8]) -> Option<(String, String)> {
    if lang != "php" || node.kind() != "assignment_expression" {
        return None;
    }
    let left = node.child_by_field_name("left")?;
    if left.kind() != "member_access_expression"
        || text(left.child_by_field_name("object")?, src) != "$this"
    {
        return None;
    }
    let class = constructed_class(lang, node.child_by_field_name("right")?, src)?;
    let name = text(left.child_by_field_name("name")?, src);
    Some((format!("$this->{name}"), class))
}

/// Whether a node opens a scope of local names: `Some(true)` for a closure,
/// which shares its enclosing function's.
fn frame_kind(lang: &str, kind: &str) -> Option<bool> {
    match (lang, kind) {
        ("php", "anonymous_function" | "arrow_function") => Some(true),
        ("php", "program" | "function_definition" | "method_declaration")
        | (
            "ruby",
            "program" | "method" | "singleton_method" | "class" | "module"
            | "singleton_class",
        ) => Some(false),
        _ => None,
    }
}

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    n.utf8_text(src).unwrap_or("")
}

fn visit<'t>(lang: &str, node: Node<'t>, src: &[u8], frames: &mut [(usize, Frame<'t>)]) {
    let kind = node.kind();
    let innermost_is_closure = frames.last().is_some_and(|(_, f)| f.closure);
    // A binding of the innermost scope and, from a closure, of the
    // functions around it.
    let mut bind = |name: Node, b: &dyn Fn() -> Binding<'t>| {
        let name = text(name, src);
        for (_, f) in frames.iter_mut().rev() {
            f.bindings.entry(name.to_string()).or_default().push(b());
            if !f.closure {
                break;
            }
        }
    };
    let unknown = |at: Node| Binding {
        ty: None,
        start: at.start_byte() as u32,
        end: at.end_byte() as u32,
        at: None,
    };
    match (lang, kind) {
        ("php", "assignment_expression" | "augmented_assignment_expression")
        | ("ruby", "assignment" | "operator_assignment") => {
            let (Some(left), Some(right)) = (
                node.child_by_field_name("left"),
                node.child_by_field_name("right"),
            ) else {
                return;
            };
            if !matches!(left.kind(), "variable_name" | "identifier") {
                each_target(left, &mut |n| bind(n, &|| unknown(node)));
                return;
            }
            // `??=` and `||=` keep the value or construct it; any other
            // operator computes one.
            let plain = matches!(kind, "assignment_expression" | "assignment");
            let memoizes = node
                .child_by_field_name("operator")
                .is_some_and(|o| matches!(text(o, src), "??=" | "||="));
            let ty = (plain || memoizes)
                .then(|| {
                    constructed_class(lang, right, src).or_else(|| {
                        (lang == "ruby")
                            .then(|| ruby_chain(right, src, &|_| false))
                            .flatten()
                            .map(|c| format!("={c}"))
                    })
                })
                .flatten();
            bind(left, &|| Binding {
                ty: ty.clone(),
                start: node.start_byte() as u32,
                end: node.end_byte() as u32,
                at: plain.then_some(node),
            });
        }
        // `$a = &$b`: each may change through the other from here on.
        ("php", "reference_assignment_expression")
        | (
            "php",
            "global_declaration"
            | "static_variable_declaration"
            | "unset_statement"
            | "update_expression"
            | "by_ref",
        ) => {
            let mut c = node.walk();
            for n in node
                .named_children(&mut c)
                .filter(|n| n.kind() == "variable_name")
            {
                bind(n, &|| unknown(node));
            }
        }
        // The iterated value, the loop variables, the body.
        ("php", "foreach_statement") => {
            let body = node.child_by_field_name("body");
            let mut c = node.walk();
            for n in node
                .named_children(&mut c)
                .skip(1)
                .filter(|n| Some(*n) != body)
            {
                each_target(n, &mut |t| bind(t, &|| unknown(node)));
            }
        }
        ("php", "variadic_parameter" | "property_promotion_parameter") => {
            if let Some(n) = node.child_by_field_name("name") {
                bind(n, &|| unknown(node));
            }
        }
        // A function's own typed parameter is read from its signature; a
        // closure is no callable, so its parameter is typed here. To the
        // function around it the name is another variable.
        ("php", "simple_parameter") => {
            let Some(n) = node.child_by_field_name("name") else {
                return;
            };
            let ty = php_written_type(node, src);
            if ty.is_none() || !innermost_is_closure {
                bind(n, &|| unknown(node));
                return;
            }
            for (i, (_, f)) in frames.iter_mut().rev().enumerate() {
                let mut b = unknown(node);
                if i == 0 {
                    b.ty.clone_from(&ty);
                }
                f.bindings
                    .entry(text(n, src).to_string())
                    .or_default()
                    .push(b);
                if !f.closure {
                    break;
                }
            }
        }
        // The caught object, for the handler's block.
        ("php", "catch_clause") => {
            let Some(n) = node.child_by_field_name("name") else {
                return;
            };
            let ty = php_written_type(node, src);
            bind(n, &|| Binding {
                ty: ty.clone(),
                start: n.start_byte() as u32,
                end: n.end_byte() as u32,
                at: Some(node),
            });
        }
        // `use ($m)`: the closure's own copy.
        ("php", "anonymous_function_use_clause") => {
            if let Some((_, f)) = frames.last_mut() {
                let mut c = node.walk();
                for n in node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "variable_name")
                {
                    f.bindings
                        .entry(text(n, src).to_string())
                        .or_default()
                        .push(unknown(node));
                }
            }
        }
        ("php", "dynamic_variable_name") => mark_opaque(frames),
        ("php", "function_call_expression") => {
            if node
                .child_by_field_name("function")
                .is_some_and(|f| text(f, src).eq_ignore_ascii_case("extract"))
            {
                mark_opaque(frames);
            }
        }
        (
            "ruby",
            "method_parameters"
            | "block_parameters"
            | "lambda_parameters"
            | "destructured_parameter"
            | "splat_parameter"
            | "hash_splat_parameter"
            | "block_parameter"
            | "optional_parameter"
            | "keyword_parameter"
            | "exception_variable",
        ) => {
            // A default value is an expression, not a name bound.
            if let Some(n) = node.child_by_field_name("name") {
                bind(n, &|| unknown(node));
                return;
            }
            let mut c = node.walk();
            for n in node
                .named_children(&mut c)
                .filter(|n| n.kind() == "identifier")
            {
                bind(n, &|| unknown(node));
            }
        }
        ("ruby", "for") => {
            if let Some(p) = node.child_by_field_name("pattern") {
                each_target(p, &mut |t| bind(t, &|| unknown(node)));
            }
        }
        // `case v in {name: String => n}`, `v => {name:}`.
        ("ruby", "in_clause" | "match_pattern" | "test_pattern") => {
            if let Some(p) = node.child_by_field_name("pattern") {
                each_target(p, &mut |t| bind(t, &|| unknown(node)));
            }
        }
        _ => {}
    }
}

/// The one class a PHP parameter or `catch` declares for its variable.
fn php_written_type(node: Node, src: &[u8]) -> Option<String> {
    let t = node.child_by_field_name("type")?;
    crate::plugins::field_type("php", text(t, src), &[])
}

fn mark_opaque(frames: &mut [(usize, Frame)]) {
    for (_, f) in frames.iter_mut().rev() {
        f.opaque = true;
        if !f.closure {
            break;
        }
    }
}

/// Every variable named in an assignment target or a pattern. An attribute
/// or element target (`$o->p`, `a[i]`) binds no variable.
fn each_target<'t>(n: Node<'t>, f: &mut dyn FnMut(Node<'t>)) {
    match n.kind() {
        "variable_name" | "identifier" | "hash_key_symbol" => f(n),
        "member_access_expression"
        | "scoped_property_access_expression"
        | "subscript_expression"
        | "element_reference"
        | "call"
        | "scope_resolution" => {}
        _ => {
            let mut c = n.walk();
            for k in n.named_children(&mut c) {
                each_target(k, f);
            }
        }
    }
}

/// The class a value expression constructs: `new Mid(…)`, `Mid.new(…)`.
/// None for a class held in a variable, an anonymous class, or Ruby's own
/// factories of classes (`Class.new`).
fn constructed_class(lang: &str, value: Node, src: &[u8]) -> Option<String> {
    let mut v = value;
    while matches!(
        v.kind(),
        "parenthesized_expression" | "parenthesized_statements"
    ) && v.named_child_count() == 1
    {
        v = v.named_child(0)?;
    }
    match (lang, v.kind()) {
        ("php", "object_creation_expression") => {
            let mut c = v.walk();
            v.named_children(&mut c)
                .find(|n| n.kind() != "comment")
                .filter(|n| {
                    matches!(n.kind(), "name" | "qualified_name" | "relative_scope")
                })
                .map(|n| text(n, src).trim().to_string())
        }
        ("ruby", "call") => {
            if v.child_by_field_name("method")
                .is_none_or(|m| text(m, src) != "new")
            {
                return None;
            }
            v.child_by_field_name("receiver")
                .filter(|r| matches!(r.kind(), "constant" | "scope_resolution"))
                .map(|r| text(r, src).trim().to_string())
                .filter(|t| !matches!(t.as_str(), "Class" | "Module" | "Struct" | "Data"))
        }
        _ => None,
    }
    .filter(|t| !t.is_empty() && !t.contains(char::is_whitespace))
}

/// For an assignment that is a statement of its own in a block, or a
/// `catch` clause: the end of the block and the starts of the statements
/// there, after the assignment.
fn block_after(assign: Node) -> Option<(u32, Vec<u32>)> {
    let list = |block: Node, from: usize| {
        let mut c = block.walk();
        let starts = block
            .named_children(&mut c)
            .map(|s| s.start_byte())
            .filter(|&s| s >= from)
            .map(|s| s as u32)
            .collect();
        (block.end_byte() as u32, starts)
    };
    if assign.kind() == "catch_clause" {
        return assign.child_by_field_name("body").map(|b| list(b, 0));
    }
    let mut stmt = assign;
    let mut parent = stmt.parent()?;
    if parent.kind() == "expression_statement" {
        stmt = parent;
        parent = stmt.parent()?;
    }
    if !matches!(
        parent.kind(),
        "compound_statement"
            | "program"
            | "colon_block"
            | "case_statement"
            | "default_statement"
            | "body_statement"
            | "block_body"
            | "then"
            | "else"
            | "do"
            | "begin"
            | "ensure"
    ) {
        return None;
    }
    Some(list(parent, stmt.end_byte()))
}

fn settle(f: Frame, out: &mut Vec<ScopedType>) {
    if f.opaque {
        return;
    }
    let bindings = &f.bindings;
    for (name, bs) in bindings {
        let mut emit = |ty: &str, from: u32, to: u32| {
            // Only now are the names known that a chain may start at.
            let ty = &match ty.strip_prefix('=') {
                Some(c) => format!("={}", mark_local(c, &|n| bindings.contains_key(n))),
                None => ty.to_string(),
            };
            let mut at = from;
            for &(s, e) in f.holes.iter().filter(|(s, _)| from <= *s && *s < to) {
                if s < at {
                    continue;
                }
                push(out, name, ty, at, s);
                at = e;
            }
            push(out, name, ty, at, to);
        };
        let Some(first) = bs.first() else { continue };
        if let Some(ty) = &first.ty
            && bs.iter().all(|b| b.ty.as_ref() == Some(ty))
        {
            let from = bs.iter().map(|b| b.end).min().unwrap_or(first.end);
            emit(ty, from, f.end);
            continue;
        }
        for b in bs {
            let Some(ty) = &b.ty else { continue };
            let Some((block_end, rest)) = b.at.and_then(block_after) else {
                continue;
            };
            // The next binding in the block, and the statement of the
            // block holding it.
            let to = bs
                .iter()
                .map(|n| n.start)
                .filter(|&s| b.end <= s && s < block_end)
                .min()
                .map_or(block_end, |next| {
                    let stmt = rest.iter().copied().rfind(|&s| s <= next);
                    stmt.unwrap_or(next)
                });
            emit(ty, b.end, to);
        }
    }
}

fn push(out: &mut Vec<ScopedType>, name: &str, ty: &str, from: u32, to: u32) {
    if from < to {
        out.push(ScopedType {
            name: name.to_string(),
            type_name: ty.to_string(),
            start_byte: from,
            end_byte: to,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `name:type` at each `HERE` marker comment of `src`, or `-`.
    fn typed_at(lang: &str, src: &str, name: &str) -> Vec<String> {
        let l: tree_sitter::Language = match lang {
            "php" => tree_sitter_php::LANGUAGE_PHP.into(),
            _ => tree_sitter_ruby::LANGUAGE.into(),
        };
        let mut p = tree_sitter::Parser::new();
        p.set_language(&l).unwrap();
        let t = p.parse(src, None).unwrap();
        let mut facts = FileFacts::new(
            cgg_core::ids::FileId::new(0),
            std::path::PathBuf::from("a"),
            lang,
        );
        record(lang, t.root_node(), src.as_bytes(), &mut facts);
        src.match_indices("HERE")
            .map(|(i, _)| {
                facts
                    .scoped_types
                    .iter()
                    .filter(|s| {
                        s.name == name
                            && s.start_byte <= i as u32
                            && (i as u32) < s.end_byte
                    })
                    .min_by_key(|s| s.end_byte - s.start_byte)
                    .map_or("-".to_string(), |s| s.type_name.clone())
            })
            .collect()
    }

    #[test]
    fn php_locals_have_the_class_they_were_built_with() {
        for (body, want) in [
            ("/*HERE*/ $m = new Mid(); /*HERE*/", vec!["-", "Mid"]),
            (r"$m = new \A\B; /*HERE*/", vec![r"\A\B"]),
            ("$m = new self(); /*HERE*/", vec!["self"]),
            // One class on every path.
            ("if ($x) { $m = new A; } /*HERE*/", vec!["A"]),
            ("$m = new A; $m = new A; /*HERE*/", vec!["A"]),
            // Rebound: each construction to the next binding.
            ("$m = new A; /*HERE*/ $m = new B; /*HERE*/", vec!["A", "B"]),
            (
                "$m = new A; /*HERE*/ while ($x) { /*HERE*/ $m = f(); } /*HERE*/",
                vec!["A", "-", "-"],
            ),
            (
                "if ($x) { $m = new A; /*HERE*/ } else { $m = new B; } /*HERE*/",
                vec!["A", "-"],
            ),
            // Not known to hold the object.
            ("$m = new $c; /*HERE*/", vec!["-"]),
            ("$m = new class { function f() {} }; /*HERE*/", vec!["-"]),
            ("$m = make(); /*HERE*/", vec!["-"]),
            ("$m = new A; extract($o); /*HERE*/", vec!["-"]),
            (
                "$m = new A; foreach ($xs as $k => $m) {} /*HERE*/",
                vec!["-"],
            ),
            ("$m = new A; $r = &$m; /*HERE*/", vec!["-"]),
            ("$m = new A; [$m] = f(); /*HERE*/", vec!["-"]),
            // A closure's parameter of the name.
            ("$m = new A; $f = function ($m) { /*HERE*/ };", vec!["-"]),
            ("$m = new A; $f = fn() => $m->g(/*HERE*/);", vec!["A"]),
            // A typed closure parameter, the closure's alone.
            (
                "$f = function (?T $m) { /*HERE*/ }; $f = fn(T $m) => g(/*HERE*/); /*HERE*/",
                vec!["T", "T", "-"],
            ),
            ("$f = function (T|U $m) { /*HERE*/ };", vec!["-"]),
            (
                "try {} catch (E $m) { /*HERE*/ } catch (F|G $m) { /*HERE*/ } /*HERE*/",
                vec!["E", "-", "-"],
            ),
            // A nested function's names are its own.
            (
                "$m = new A; function g() { /*HERE*/ } /*HERE*/",
                vec!["-", "A"],
            ),
        ] {
            let src = format!("<?php\nfunction f($p) {{ {body} }}\n");
            assert_eq!(typed_at("php", &src, "$m"), want, "{body}");
        }
        let src = "<?php\nfunction f($m) { if (!$m) { $m = new A; /*HERE*/ } /*HERE*/ }";
        assert_eq!(typed_at("php", src, "$m"), ["A", "-"]);
    }

    #[test]
    fn ruby_locals_have_the_class_they_were_built_with() {
        for (body, want) in [
            ("m = Mid.new # HERE", vec!["Mid"]),
            ("m = A::B.new(1)\n# HERE", vec!["A::B"]),
            ("m ||= A.new\n# HERE", vec!["A"]),
            ("m = A.new\nm.x # HERE\nm = B.new\n# HERE", vec!["A", "B"]),
            ("m = A.new\nxs.each { |m| m # HERE\n }", vec!["-"]),
            ("m = A.new\nxs.each { |y| y # HERE\n }", vec!["A"]),
            ("m = Class.new(A)\n# HERE", vec!["-"]),
            ("m = A.new.tap { }\n# HERE", vec!["-"]),
            ("m = A.new\nm, y = f\n# HERE", vec!["-"]),
            ("m = A.new\nbegin; rescue E => m; end\n# HERE", vec!["-"]),
        ] {
            let src = format!("def f(p)\n{body}\n:x\nend\n");
            assert_eq!(typed_at("ruby", &src, "m"), want, "{body}");
        }
    }
}
