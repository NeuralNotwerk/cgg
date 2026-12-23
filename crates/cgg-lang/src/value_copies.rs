//! Locals that copy another variable: `var x = this.d;`, `val d = d ?:
//! return`, `if let d = self.d`, `$x = $this->d;`. Such a local has the
//! type the copied variable is declared with, which the resolver reads
//! (`cgg_resolve::type_hints`); this walk records what is copied.
//!
//! Only a value taken as it is counts: a member of the calling object or a
//! bare name, through what keeps its type (parentheses, Kotlin `!!` and `?:
//! return`, Swift `!`, C# and TypeScript `!`, a Rust `&` or `.clone()`, a
//! Go `&` or `*`). In Go the member may be any variable's (`x := s.db`). A
//! local with a written type is that type's and is not recorded.

use cgg_core::{LocalBinding, ValueCopy};
use tree_sitter::{Node, Tree};

/// How each language writes a member of the calling object, and the nodes
/// that declare locals.
struct Lang {
    decls: &'static [&'static str],
    /// The receiver prefix the resolver types members by.
    this: &'static str,
}

fn lang_of(lang: &str) -> Option<Lang> {
    let (decls, this): (&'static [&'static str], &'static str) = match lang {
        "java" => (&["variable_declarator"], "this."),
        "groovy" => (&["variable_declarator"], "this."),
        "kotlin" => (&["property_declaration"], "this."),
        "csharp" => (&["variable_declarator"], "this."),
        "javascript" | "typescript" => (&["variable_declarator"], "this."),
        "swift" => (
            &["property_declaration", "guard_statement", "if_statement"],
            "self.",
        ),
        "python" => (&["assignment"], "self."),
        "rust" => (&["let_declaration"], "self."),
        "go" => (&["short_var_declaration", "var_spec"], ""),
        "php" => (&["assignment_expression"], "$this->"),
        "scala" => (
            &["val_definition", "var_definition", "case_clause"],
            "this.",
        ),
        "dart" => (&["initialized_variable_definition"], "this."),
        "cpp" => (
            &[
                "declaration",
                "condition_declaration",
                "lambda_capture_initializer",
            ],
            "this->",
        ),
        _ => return None,
    };
    Some(Lang { decls, this })
}

/// The copies a file of `lang` declares, given its local bindings.
pub fn collect(
    lang: &str,
    tree: &Tree,
    src: &[u8],
    locals: &[LocalBinding],
) -> Vec<ValueCopy> {
    let mut out = Vec::new();
    let Some(l) = lang_of(lang) else {
        return out;
    };
    if lang != "php" && locals.is_empty() {
        return out;
    }
    let grammar = tree.language();
    let wanted: Vec<bool> = (0..grammar.node_kind_count())
        .map(|id| {
            l.decls
                .contains(&grammar.node_kind_for_id(id as u16).unwrap_or(""))
        })
        .collect();
    let mut by_name: std::collections::HashMap<&str, Vec<&LocalBinding>> =
        std::collections::HashMap::new();
    for b in locals.iter().filter(|b| !b.param) {
        by_name.entry(b.name.as_str()).or_default().push(b);
    }
    let text = |n: Node| n.utf8_text(src).unwrap_or("").trim();
    // TypeScript: where a name is assigned. A `let` that is given another
    // value (`let e = this.e; e = new B()`) is no copy, as a constructed
    // `let` that is assigned again has no type.
    let mut assigned: Vec<(&str, u32)> = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let n = cursor.node();
        if lang == "typescript"
            && n.kind() == "assignment_expression"
            && let Some(left) = n.child_by_field_name("left")
            && left.kind() == "identifier"
        {
            assigned.push((text(left), n.start_byte() as u32));
        }
        if wanted.get(n.kind_id() as usize).copied().unwrap_or(false) {
            let mut pairs = Vec::new();
            declared(lang, n, src, &mut pairs);
            for (name_node, value) in pairs {
                let name = text(name_node);
                let Some(source) = (match value {
                    Value::Expr(v) => source_of(lang, l.this, v, src),
                    Value::Member(m) => Some(format!("{}{}", l.this, text(m))),
                }) else {
                    continue;
                };
                let value_byte = match value {
                    Value::Expr(v) | Value::Member(v) => v.start_byte() as u32,
                };
                let span = if lang == "php" {
                    php_only_write(n, name, src)
                } else if n.kind() == "lambda_capture_initializer" {
                    // Bound over the lambda, as `locals` has it.
                    n.parent().and_then(|p| p.parent()).map(|l| {
                        let (start, end) = (l.start_byte() as u32, l.end_byte() as u32);
                        (start, start, end)
                    })
                } else {
                    // The binding this declaration made.
                    by_name.get(name).and_then(|bs| {
                        bs.iter()
                            .filter(|b| {
                                b.decl_byte <= name_node.start_byte() as u32
                                    && b.decl_byte
                                        >= n.start_byte()
                                            .min(n.parent().map_or(0, |p| p.start_byte()))
                                            as u32
                                    && b.start_byte > value_byte
                            })
                            .max_by_key(|b| b.decl_byte)
                            .map(|b| (b.decl_byte, b.start_byte, b.end_byte))
                    })
                };
                if let Some((decl_byte, start_byte, end_byte)) = span {
                    out.push(ValueCopy {
                        name: name.to_string(),
                        source,
                        value_byte,
                        decl_byte,
                        start_byte,
                        end_byte,
                    });
                }
            }
        }
        if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                out.retain(|c| {
                    !assigned.iter().any(|(name, at)| {
                        *name == c.name && c.start_byte <= *at && *at < c.end_byte
                    })
                });
                return out;
            }
        }
    }
}

/// What a declared name is given: an expression, or (`const { d } = this`)
/// the named member of the calling object.
#[derive(Clone, Copy)]
enum Value<'t> {
    Expr(Node<'t>),
    Member(Node<'t>),
}

/// The names `n` declares without a type, each with its value.
fn declared<'t>(
    lang: &str,
    n: Node<'t>,
    src: &[u8],
    out: &mut Vec<(Node<'t>, Value<'t>)>,
) {
    let field = |f: &str| n.child_by_field_name(f);
    let mut c = n.walk();
    match lang {
        "java" | "groovy" => {
            let typed = n.parent().is_none_or(|p| {
                p.kind() != "local_variable_declaration"
                    || p.child_by_field_name("type")
                        .is_some_and(|t| t.utf8_text(src) != Ok("var"))
            });
            if !typed && let (Some(name), Some(value)) = (field("name"), field("value")) {
                out.push((name, Value::Expr(value)));
            }
        }
        "csharp" => {
            let implicit = n
                .parent()
                .and_then(|p| p.child_by_field_name("type"))
                .is_some_and(|t| t.kind() == "implicit_type");
            let name = field("name");
            if implicit
                && let Some(name) = name
                && n.named_child_count() == 2
                && let Some(value) = n.named_child(1)
            {
                out.push((name, Value::Expr(value)));
            }
        }
        "kotlin" => {
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            let Some(at) = kids.iter().position(|k| k.kind() == "variable_declaration")
            else {
                return;
            };
            // No annotation, and an initializer (not `by lazy { … }`).
            if kids[at].named_child_count() == 1
                && let (Some(name), Some(value)) =
                    (kids[at].named_child(0), kids.get(at + 1))
                && value.kind() != "property_delegate"
            {
                out.push((name, Value::Expr(*value)));
            }
        }
        "javascript" | "typescript" => {
            // A JavaScript `let` may be given any other value later.
            let constant = n
                .parent()
                .and_then(|p| p.child(0))
                .is_some_and(|k| k.kind() == "const");
            if (lang == "javascript" && !constant) || field("type").is_some() {
                return;
            }
            let (Some(name), Some(value)) = (field("name"), field("value")) else {
                return;
            };
            match name.kind() {
                "identifier" => out.push((name, Value::Expr(value))),
                "object_pattern" if value.kind() == "this" => {
                    for p in name.named_children(&mut c) {
                        match p.kind() {
                            "shorthand_property_identifier_pattern" => {
                                out.push((p, Value::Member(p)));
                            }
                            "pair_pattern" => {
                                if let (Some(k), Some(v)) = (
                                    p.child_by_field_name("key"),
                                    p.child_by_field_name("value"),
                                ) && k.kind() == "property_identifier"
                                    && v.kind() == "identifier"
                                {
                                    out.push((v, Value::Member(k)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        "swift" if n.kind() == "property_declaration" => {
            let typed = n
                .named_children(&mut c)
                .any(|k| k.kind() == "type_annotation");
            if !typed
                && let Some(value) = field("value")
                && let Some(name) =
                    field("name").and_then(|p| p.child_by_field_name("bound_identifier"))
            {
                out.push((name, Value::Expr(value)));
            }
        }
        // `if let x = self.d, let d { … }`: each bound name is followed by
        // its value, or by nothing when it is the shorthand for its own.
        "swift" => {
            for (name, value) in optional_bindings(n) {
                out.push((name, Value::Expr(value.unwrap_or(name))));
            }
        }
        "python" => {
            if field("type").is_none()
                && let (Some(name), Some(value)) = (field("left"), field("right"))
                && name.kind() == "identifier"
            {
                out.push((name, Value::Expr(value)));
            }
        }
        "rust" => {
            if field("type").is_none()
                && let (Some(name), Some(value)) = (field("pattern"), field("value"))
                && name.kind() == "identifier"
            {
                out.push((name, Value::Expr(value)));
            }
        }
        "go" => {
            if field("type").is_some() {
                return;
            }
            let names: Vec<Node> = match field("left") {
                Some(l) => l.named_children(&mut c).collect(),
                None => n.children_by_field_name("name", &mut c).collect(),
            };
            let Some(values) = field("right").or_else(|| field("value")) else {
                return;
            };
            if names.len() == values.named_child_count() {
                let mut vc = values.walk();
                for (name, v) in names.into_iter().zip(values.named_children(&mut vc)) {
                    out.push((name, Value::Expr(v)));
                }
            }
        }
        // `plan match { case p => … }`: a pattern that is only a name is the
        // value matched.
        "scala" if n.kind() == "case_clause" => {
            if let Some(name) = field("pattern").filter(|p| p.kind() == "identifier")
                && let Some(m) = n.parent().and_then(|b| b.parent())
                && m.kind() == "match_expression"
                && let Some(value) = m.child_by_field_name("value")
            {
                out.push((name, Value::Expr(value)));
            }
        }
        "scala" | "dart" => {
            let typed = field("type").is_some()
                || n.named_children(&mut c).any(|k| k.kind() == "type");
            if !typed
                && let (Some(name), Some(value)) =
                    (field("pattern").or_else(|| field("name")), field("value"))
                && name.kind() == "identifier"
            {
                out.push((name, Value::Expr(value)));
            }
        }
        "cpp" if n.kind() == "lambda_capture_initializer" => {
            if let (Some(name), Some(value)) = (field("left"), field("right"))
                && name.kind() == "identifier"
            {
                out.push((name, Value::Expr(value)));
            }
        }
        // `auto x = d;`, `const auto& x = d;`, `auto* x = d;`.
        "cpp" => {
            if field("type").is_none_or(|t| t.utf8_text(src) != Ok("auto")) {
                return;
            }
            for i in 0..n.child_count() as u32 {
                if n.field_name_for_child(i) != Some("declarator") {
                    continue;
                }
                let Some(d) = n.child(i) else { continue };
                let (var, value) = match d.kind() {
                    "init_declarator" => (
                        d.child_by_field_name("declarator"),
                        d.child_by_field_name("value"),
                    ),
                    _ => (Some(d), field("value")),
                };
                let mut var = var;
                while let Some(v) = var.filter(|v| {
                    matches!(v.kind(), "pointer_declarator" | "reference_declarator")
                }) {
                    var = v.named_child(v.named_child_count().saturating_sub(1) as u32);
                }
                if let (Some(name), Some(value)) = (var, value)
                    && name.kind() == "identifier"
                {
                    out.push((name, Value::Expr(value)));
                }
            }
        }
        "php" => {
            if let (Some(name), Some(value)) = (field("left"), field("right"))
                && name.kind() == "variable_name"
            {
                out.push((name, Value::Expr(value)));
            }
        }
        _ => {}
    }
}

/// The names a Swift `if let x = v, let y {` or `guard let x = v else`
/// binds, each with its value, `None` for the shorthand (`let y`).
pub(crate) fn optional_bindings<'t>(n: Node<'t>) -> Vec<(Node<'t>, Option<Node<'t>>)> {
    let kids: Vec<(Option<&str>, Node)> = (0..n.child_count() as u32)
        .filter_map(|i| Some((n.field_name_for_child(i), n.child(i)?)))
        .collect();
    let mut out = Vec::new();
    for (i, (f, name)) in kids.iter().enumerate() {
        if *f != Some("bound_identifier") {
            continue;
        }
        match kids.get(i + 1).map(|(_, k)| k.kind()) {
            // The value runs to the next condition.
            Some("=") => {
                if let Some((_, v)) = kids.get(i + 2)
                    && kids
                        .get(i + 3)
                        .is_none_or(|(_, k)| matches!(k.kind(), "," | "{" | "else"))
                {
                    out.push((*name, Some(*v)));
                }
            }
            Some("," | "{" | "else") => out.push((*name, None)),
            _ => {}
        }
    }
    out
}

/// The variable `value` reads, as a receiver is written: a member of the
/// calling object with the prefix `this`, or a bare name.
fn source_of(lang: &str, this: &str, value: Node, src: &[u8]) -> Option<String> {
    let text = |n: Node| n.utf8_text(src).unwrap_or("").trim();
    let last_token = |n: Node| {
        n.child((n.child_count() as u32).saturating_sub(1))
            .map_or("", |k| k.kind())
    };
    let mut v = value;
    // Bounded: each step goes one node down.
    for _ in 0..8 {
        let member = |base: Option<Node>, name: Option<Node>| {
            let (base, name) = (base?, name?);
            (text(base) == this.trim_end_matches(['.', '-', '>']))
                .then(|| format!("{this}{}", text(name)))
        };
        v = match (lang, v.kind()) {
            // A bare name; Kotlin's and Swift's are `simple_identifier`s.
            (_, "identifier" | "simple_identifier" | "variable_name") => {
                let t = text(v);
                return (!matches!(t, "this" | "self" | "$this" | "_"))
                    .then(|| t.to_string());
            }
            (_, "parenthesized_expression") => v.named_child(0)?,
            // `this->d`, `p->d.e`; `std::move(d)` is `d`.
            ("cpp", "field_expression") => return cpp_field_path(v, src),
            ("cpp", "call_expression") => {
                let f = v.child_by_field_name("function")?;
                let args = v.child_by_field_name("arguments")?;
                if text(f) != "std::move" || args.named_child_count() != 1 {
                    return None;
                }
                args.named_child(0)?
            }
            ("java" | "groovy", "field_access") => {
                return member(
                    v.child_by_field_name("object"),
                    v.child_by_field_name("field"),
                );
            }
            ("csharp", "member_access_expression") => {
                return member(v.child(0), v.child_by_field_name("name"));
            }
            ("csharp", "postfix_unary_expression") if last_token(v) == "!" => {
                v.named_child(0)?
            }
            ("scala", "field_expression") => {
                return member(
                    v.child_by_field_name("value"),
                    v.child_by_field_name("field"),
                );
            }
            ("dart", "null_assertion_expression") => v.child_by_field_name("value")?,
            ("javascript" | "typescript" | "dart", "member_expression") => {
                return member(
                    v.child_by_field_name("object"),
                    v.child_by_field_name("property"),
                );
            }
            ("typescript", "non_null_expression") => v.named_child(0)?,
            ("kotlin", "navigation_expression") => {
                let suffix = v.named_child(1)?;
                // `this.d` and `this?.d`, not `this::d`.
                if text(suffix).starts_with("::") || in_receiver_lambda(v, src) {
                    return None;
                }
                return member(v.named_child(0), suffix.named_child(0));
            }
            ("kotlin", "postfix_expression") if last_token(v) == "!!" => {
                v.named_child(0)?
            }
            // `d ?: return` is `d` where the code goes on.
            ("kotlin", "elvis_expression")
                if v.named_child(1)
                    .is_some_and(|r| r.kind() == "jump_expression") =>
            {
                v.named_child(0)?
            }
            ("swift", "navigation_expression") => {
                return member(
                    v.child_by_field_name("target"),
                    v.child_by_field_name("suffix")
                        .and_then(|s| s.child_by_field_name("suffix")),
                );
            }
            ("swift", "postfix_expression")
                if v.child_by_field_name("operation")
                    .is_some_and(|o| o.kind() == "bang") =>
            {
                v.child_by_field_name("target")?
            }
            ("python", "attribute") => {
                return member(
                    v.child_by_field_name("object"),
                    v.child_by_field_name("attribute"),
                );
            }
            // `x := s.db`, `x := s.store.db`, `x := &s.db`, `x := *p`: a
            // Go value may be read through any variable's fields.
            ("go", "unary_expression")
                if matches!(v.child(0).map(|o| o.kind()), Some("&" | "*")) =>
            {
                v.child_by_field_name("operand")?
            }
            ("go", "selector_expression") => return go_field_path(v, src),
            ("rust", "reference_expression") => v.child_by_field_name("value")?,
            ("rust", "field_expression") => {
                return member(
                    v.child_by_field_name("value"),
                    v.child_by_field_name("field"),
                );
            }
            // `self.d.clone()` is another `D`.
            ("rust", "call_expression") => {
                let f = v.child_by_field_name("function")?;
                let clone = f.kind() == "field_expression"
                    && f.child_by_field_name("field")
                        .is_some_and(|n| text(n) == "clone");
                if !clone {
                    return None;
                }
                f.child_by_field_name("value")?
            }
            ("php", "member_access_expression") => {
                return member(
                    v.child_by_field_name("object"),
                    v.child_by_field_name("name").filter(|n| n.kind() == "name"),
                );
            }
            _ => return None,
        };
    }
    None
}

/// `this->store.db`, when every segment is a plain name.
fn cpp_field_path(v: Node, src: &[u8]) -> Option<String> {
    let mut at = v;
    while at.kind() == "field_expression" {
        let field = at.child_by_field_name("field")?;
        if field.kind() != "field_identifier" {
            return None;
        }
        at = at.child_by_field_name("argument")?;
    }
    matches!(at.kind(), "identifier" | "this").then(|| {
        v.utf8_text(src)
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    })
}

/// `s.store.db`, when every segment is a plain name.
fn go_field_path(v: Node, src: &[u8]) -> Option<String> {
    let mut at = v;
    while at.kind() == "selector_expression" {
        at = at.child_by_field_name("operand")?;
    }
    (at.kind() == "identifier").then(|| {
        v.utf8_text(src)
            .unwrap_or("")
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    })
}

/// Kotlin: `n` is inside the lambda of a scope function that gives it
/// another `this` (`x.apply { … }`), or in an object expression's member.
fn in_receiver_lambda(n: Node, src: &[u8]) -> bool {
    let mut at = n.parent();
    while let Some(p) = at {
        match p.kind() {
            "class_declaration" | "object_declaration" => return false,
            "object_literal" => return true,
            "call_expression" => {
                let callee = p.child(0).and_then(|c| c.utf8_text(src).ok()).unwrap_or("");
                let name = callee.rsplit(['.', '?']).next().unwrap_or("").trim();
                if cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_EXTENSIONS.contains(&name)
                    || cgg_core::stdlib::KOTLIN_RECEIVER_SCOPE_FUNCTIONS.contains(&name)
                {
                    return true;
                }
            }
            _ => {}
        }
        at = p.parent();
    }
    false
}

/// PHP has no declarations and cgg no scope table for it: the span after
/// the assignment `n`, to its function's end, when nothing else in the
/// function writes `name`.
fn php_only_write(n: Node, name: &str, src: &[u8]) -> Option<(u32, u32, u32)> {
    let mut f = n.parent()?;
    while !matches!(
        f.kind(),
        "function_definition"
            | "method_declaration"
            | "anonymous_function"
            | "arrow_function"
    ) {
        f = f.parent()?;
    }
    let mut writes = 0usize;
    let mut stack = vec![f];
    while let Some(x) = stack.pop() {
        if x.kind() == "variable_name" {
            if x.utf8_text(src) != Ok(name) {
                continue;
            }
            let Some(p) = x.parent() else { continue };
            let left = p.child_by_field_name("left").map(|l| l.id()) == Some(x.id());
            let read = match p.kind() {
                "assignment_expression" | "augmented_assignment_expression" => !left,
                "member_call_expression"
                | "nullsafe_member_call_expression"
                | "member_access_expression"
                | "nullsafe_member_access_expression"
                | "return_statement"
                | "binary_expression"
                | "unary_op_expression"
                | "parenthesized_expression"
                | "conditional_expression"
                | "echo_statement"
                | "expression_statement"
                | "array_element_initializer"
                | "argument" => true,
                _ => false,
            };
            if !read {
                writes += 1;
            }
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    (writes == 1).then_some((
        n.start_byte() as u32,
        n.end_byte() as u32,
        f.end_byte() as u32,
    ))
}
