//! The C#, F#, Go and PHP readings of `cgg_lang::sql_text`: their string,
//! interpolation, concatenation and format forms, the bindings a name is
//! followed through, PHP's `->`/`::` calls, F# applications and type
//! provider arguments, and the ADO.NET command shapes (`Construct`,
//! `Property` + `Assigned`) and stored-procedure form
//! (`cgg_core::stdlib::sql_text::dotnet_go_php`).
//!
//! Every hook answers `None` for a file of another language, so the
//! generic reading stands there.

use std::borrow::Cow;

use cgg_core::stdlib::{STORED_PROCEDURE_MARKER, SqlCall, SqlShape, SqlText, SqlTextApi};
use tree_sitter::Node;

use super::{Built, Cx, HOLE, MAX_DEPTH, Reading, Site, starts_with_statement, text};
use crate::queues::{args_of, unwrap};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    CSharp,
    FSharp,
    Go,
    Php,
}

fn lang(cx: &Cx) -> Option<Lang> {
    match cx.lang {
        "csharp" => Some(Lang::CSharp),
        "fsharp" => Some(Lang::FSharp),
        "go" => Some(Lang::Go),
        "php" => Some(Lang::Php),
        _ => None,
    }
}

/// Function-like node kinds: a binding is looked up in each one holding
/// the site, innermost first, then at the top level.
fn is_function(l: Lang, kind: &str) -> bool {
    match l {
        Lang::CSharp => matches!(
            kind,
            "method_declaration"
                | "constructor_declaration"
                | "destructor_declaration"
                | "operator_declaration"
                | "conversion_operator_declaration"
                | "local_function_statement"
                | "lambda_expression"
                | "anonymous_method_expression"
                | "accessor_declaration"
        ),
        Lang::FSharp => matches!(
            kind,
            "function_or_value_defn"
                | "fun_expression"
                | "method_member_defn"
                | "member_defn"
        ),
        Lang::Go => matches!(
            kind,
            "function_declaration" | "method_declaration" | "func_literal"
        ),
        Lang::Php => matches!(
            kind,
            "function_definition"
                | "method_declaration"
                | "anonymous_function"
                | "anonymous_function_creation_expression"
                | "arrow_function"
        ),
    }
}

/// The function-like nodes holding byte `at`, innermost first.
fn enclosing_functions<'t>(l: Lang, root: Node<'t>, at: usize) -> Vec<Node<'t>> {
    let mut out = Vec::new();
    let Some(mut n) = root.descendant_for_byte_range(at, at) else {
        return out;
    };
    loop {
        if is_function(l, n.kind()) {
            out.push(n);
        }
        match n.parent() {
            Some(p) => n = p,
            None => return out,
        }
    }
}

/// A literal's escapes read as the characters they stand for, enough for
/// the SQL reader (line breaks and tabs as white space).
fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut it = raw.chars();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n' | 'r' | 't') => out.push(' '),
            Some(o) => out.push(o),
            None => out.push('\\'),
        }
    }
    out
}

/// Content of a literal node from its content and escape children; any
/// other named child is a hole.
fn literal_parts(cx: &Cx, n: Node, site: usize) -> Built {
    let mut b = Built::default();
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        match ch.kind() {
            "string_literal_content"
            | "raw_string_content"
            | "string_content"
            | "interpreted_string_literal_content"
            | "raw_string_literal_content"
            | "nowdoc_string" => b.text.push_str(text(ch, cx.src)),
            "escape_sequence" => b.text.push_str(&unescape(text(ch, cx.src))),
            // Delimiters and the encoding suffix.
            "interpolation_start"
            | "interpolation_quote"
            | "raw_string_start"
            | "raw_string_end"
            | "string_literal_encoding"
            | "heredoc_start"
            | "heredoc_end" => {}
            "heredoc_body" | "nowdoc_body" => b = b.join(literal_parts(cx, ch, site)),
            _ => b = b.join(Built::hole(names_param(cx, ch, site))),
        }
    }
    b
}

/// Whether some name inside `n` is a parameter of the function holding
/// `site`.
fn names_param(cx: &Cx, n: Node, site: usize) -> bool {
    if lang(cx) == Some(Lang::Php) {
        let mut stack = vec![n];
        let mut seen = 0;
        while let Some(x) = stack.pop() {
            seen += 1;
            if seen > 256 {
                break;
            }
            if x.kind() == "variable_name" && php_param(cx, text(x, cx.src), site) {
                return true;
            }
            let mut c = x.walk();
            stack.extend(x.named_children(&mut c));
        }
        return false;
    }
    cx.names_param(n, site)
}

/// A PHP `$name` that is a parameter of a function holding `site`.
fn php_param(cx: &Cx, name: &str, site: usize) -> bool {
    enclosing_functions(Lang::Php, cx.root, site)
        .into_iter()
        .take(1)
        .any(|f| {
            let Some(ps) = f.child_by_field_name("parameters") else {
                return false;
            };
            let mut c = ps.walk();
            ps.named_children(&mut c).any(|p| {
                p.child_by_field_name("name")
                    .is_some_and(|v| text(v, cx.src) == name)
            })
        })
}

fn is_param(cx: &Cx, l: Lang, name: &str, site: usize) -> bool {
    match l {
        Lang::Php => php_param(cx, name, site),
        _ => cx.is_param(name, site),
    }
}

/// `eval` for these languages: `Some(reading)` for a node kind read here,
/// `None` to leave it to the generic reading.
pub(super) fn eval(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Option<Built>> {
    let l = lang(cx)?;
    let k = n.kind();
    Some(match (l, k) {
        (
            Lang::CSharp,
            "string_literal" | "raw_string_literal" | "interpolated_string_expression",
        )
        | (Lang::Go, "interpreted_string_literal" | "raw_string_literal")
        | (Lang::Php, "string" | "encapsed_string" | "heredoc" | "nowdoc") => {
            Some(literal_parts(cx, n, site))
        }
        (Lang::CSharp, "verbatim_string_literal") => {
            let t = text(n, cx.src);
            let t = t.strip_prefix('@').unwrap_or(t);
            let t = t.strip_prefix('"').unwrap_or(t);
            let t = t.strip_suffix('"').unwrap_or(t);
            Some(Built {
                text: t.replace("\"\"", "\""),
                ..Default::default()
            })
        }
        (Lang::FSharp, "string" | "triple_quoted_string" | "verbatim_string") => {
            Some(fsharp_string(cx, n, site))
        }
        (
            Lang::FSharp,
            "const" | "type_attribute" | "static_parameter_value" | "paren_expression",
        ) => match n.named_child(0) {
            Some(c) if n.named_child_count() == 1 => cx.eval(c, site, depth),
            _ => None,
        },
        (Lang::CSharp, "identifier")
        | (Lang::Go, "identifier")
        | (Lang::Php, "variable_name") => Some(identifier(cx, l, n, site, depth)),
        (Lang::FSharp, "long_identifier_or_op" | "long_identifier" | "identifier") => {
            let name = text(n, cx.src);
            if name.contains('.') {
                Some(Built::hole(false))
            } else {
                Some(identifier(cx, l, n, site, depth))
            }
        }
        // `self::SQL`, `Queries::GET`: the class constant the file declares.
        (Lang::Php, "class_constant_access_expression") => {
            let t = text(n, cx.src);
            let name = t.rsplit("::").next().unwrap_or("").trim();
            Some(
                php_constant(cx, name, site, depth).unwrap_or_else(|| Built::hole(false)),
            )
        }
        (Lang::Php, "binary_expression") => {
            let op = n
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .unwrap_or("");
            if op != "." {
                return None;
            }
            concat(
                cx,
                n.child_by_field_name("left")?,
                n.child_by_field_name("right")?,
                site,
                depth,
            )
        }
        (Lang::FSharp, "infix_expression") => {
            let mut c = n.walk();
            let parts: Vec<Node> = n.named_children(&mut c).collect();
            match parts.as_slice() {
                [a, op, b] if op.kind() == "infix_op" && text(*op, cx.src) == "+" => {
                    concat(cx, *a, *b, site, depth)
                }
                _ => None,
            }
        }
        (Lang::CSharp, "member_access_expression")
        | (Lang::Go, "selector_expression")
        | (
            Lang::Php,
            "member_access_expression"
            | "subscript_expression"
            | "scoped_property_access_expression",
        )
        | (Lang::CSharp, "element_access_expression")
        | (Lang::Go, "index_expression") => {
            // A constant written through its type or package
            // (`Queries.Get`): read when the file declares it.
            if matches!(k, "member_access_expression" | "selector_expression")
                && l != Lang::Php
            {
                let last = n
                    .child_by_field_name("name")
                    .or_else(|| n.child_by_field_name("field"))
                    .map(|x| text(x, cx.src))
                    .unwrap_or("");
                if depth < MAX_DEPTH
                    && last.starts_with(|c: char| c.is_ascii_uppercase())
                    && let Some(b) = assigned(cx, l, last, usize::MAX, site, depth, true)
                {
                    return Some(Some(b));
                }
            }
            Some(Built::hole(names_param(cx, n, site)))
        }
        (Lang::CSharp, "invocation_expression")
        | (Lang::Go, "call_expression")
        | (
            Lang::Php,
            "function_call_expression"
            | "scoped_call_expression"
            | "member_call_expression",
        )
        | (Lang::FSharp, "application_expression") => format_call(cx, l, n, site, depth),
        _ => return None,
    })
}

/// `a + b` / `a . b`.
fn concat(cx: &Cx, left: Node, right: Node, site: usize, depth: u8) -> Option<Built> {
    let l = cx.eval(left, site, depth);
    let r = cx.eval(right, site, depth);
    if l.is_none() && r.is_none() {
        return None;
    }
    let hole = |x: Node| Built::hole(names_param(cx, x, site));
    Some(
        l.unwrap_or_else(|| hole(left))
            .join(r.unwrap_or_else(|| hole(right))),
    )
}

/// F# `"…"`, `$"…{x}…"`, `"""…"""`, `@"…"`.
fn fsharp_string(cx: &Cx, n: Node, site: usize) -> Built {
    let raw = text(n, cx.src);
    let interpolated = raw.starts_with('$');
    let s = raw.trim_start_matches(['$', '@']);
    let s = s
        .strip_prefix("\"\"\"")
        .and_then(|r| r.strip_suffix("\"\"\""))
        .or_else(|| s.strip_prefix('"').and_then(|r| r.strip_suffix('"')))
        .unwrap_or(s);
    if !interpolated {
        return Built {
            text: unescape(s),
            ..Default::default()
        };
    }
    let mut b = Built::default();
    let mut depth = 0usize;
    for c in s.chars() {
        match c {
            '{' => {
                if depth == 0 {
                    b.text.push(HOLE);
                    b.holes = true;
                }
                depth += 1;
            }
            '}' if depth > 0 => depth -= 1,
            _ if depth == 0 => b.text.push(c),
            _ => {}
        }
    }
    b.param = names_param(cx, n, site);
    b
}

/// `String.Format("…", x)`, `fmt.Sprintf("…", x)`, `sprintf("…", $x)`,
/// F# `sprintf "…" x`: the format string with holes; any other call is no
/// text.
fn format_call(cx: &Cx, l: Lang, n: Node, site: usize, depth: u8) -> Option<Built> {
    // F# `sprintf "…" x` is `(sprintf "…") x`: read from the innermost.
    let mut n = n;
    while l == Lang::FSharp
        && let Some(h) = n.named_child(0)
        && h.kind() == "application_expression"
    {
        n = h;
    }
    let (last, recv) = callee_parts(cx, n)
        .map(|(a, b)| (a.to_string(), b.into_owned()))
        .or_else(|| {
            super::callee_parts(n, cx.src).map(|(a, b)| (a.to_string(), b.to_string()))
        })?;
    let format = match l {
        Lang::CSharp => matches!(last.as_str(), "Format" | "Concat"),
        Lang::Go => matches!(last.as_str(), "Sprintf" | "Sprint" | "Sprintln"),
        Lang::Php => matches!(last.as_str(), "sprintf" | "vsprintf"),
        Lang::FSharp => matches!(last.as_str(), "sprintf" | "Format" | "Concat"),
    };
    let join = match l {
        Lang::CSharp => last == "Join",
        Lang::Go => last == "Join",
        Lang::Php => matches!(last.as_str(), "implode" | "join"),
        Lang::FSharp => last == "concat" || last == "Join",
    };
    let args: Vec<Node> = positional(cx, n);
    // `$wpdb->prepare("… %d …", $x)`: the statement, its placeholders
    // bound by the library.
    if l == Lang::Php && last == "prepare" && matches!(recv.as_str(), "$wpdb" | "wpdb") {
        return cx.eval(*args.first()?, site, depth);
    }
    // `sb.ToString()`, `b.String()`: a builder's text, built at run time.
    if args.is_empty()
        && matches!(
            (l, last.as_str()),
            (Lang::CSharp, "ToString") | (Lang::Go, "String")
        )
    {
        return Some(Built::hole(names_param(cx, n, site)));
    }
    let param = args.iter().any(|a| names_param(cx, *a, site));
    if format {
        let first = *args.first()?;
        let mut b = cx.eval(first, site, depth)?;
        if args.len() > 1 || l == Lang::FSharp {
            b.holes = true;
            b.param |= param;
        }
        return Some(b);
    }
    if join {
        return Some(Built::hole(param));
    }
    None
}

/// The positional arguments of a call node.
fn positional<'t>(cx: &Cx, n: Node<'t>) -> Vec<Node<'t>> {
    if lang(cx) == Some(Lang::FSharp) {
        return fsharp_args(n);
    }
    args_of(n, cx.src)
        .into_iter()
        .filter(|(k, _)| k.is_none())
        .map(|(_, v)| v)
        .collect()
}

/// An F# application's arguments: a tuple `f(a, b)`, or the curried
/// `f a b` read up through the enclosing applications.
fn fsharp_args(n: Node) -> Vec<Node> {
    if let Some(arg) = fsharp_generic_misparse(n) {
        return vec![arg];
    }
    if n.kind() == "generic_type" {
        let mut out = Vec::new();
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            if ch.kind() == "type_attributes" {
                let mut c2 = ch.walk();
                out.extend(ch.named_children(&mut c2));
            }
        }
        return out;
    }
    if n.kind() != "application_expression" {
        return Vec::new();
    }
    let Some(first) = n.named_child(1) else {
        return Vec::new();
    };
    let mut first = first;
    if first.kind() == "paren_expression"
        && let Some(t) = first.named_child(0)
        && t.kind() == "tuple_expression"
    {
        first = t;
    }
    if first.kind() == "tuple_expression" {
        let mut c = first.walk();
        return first.named_children(&mut c).collect();
    }
    if first.kind() == "unit" {
        return Vec::new();
    }
    let mut out = vec![first];
    let mut at = n;
    while let Some(p) = at.parent() {
        if p.kind() != "application_expression"
            || p.named_child(0).map(|c| c.id()) != Some(at.id())
        {
            break;
        }
        if let Some(a) = p.named_child(1) {
            out.push(a);
        }
        at = p;
    }
    out
}

/// A name: a parameter is a hole; otherwise the value of its last binding
/// before the site, in the functions holding it, then at the top level.
fn identifier(cx: &Cx, l: Lang, n: Node, site: usize, depth: u8) -> Built {
    let name = text(n, cx.src);
    if is_param(cx, l, name, site) {
        return Built::hole(true);
    }
    if depth < MAX_DEPTH
        && let Some(b) = assigned(cx, l, name, n.start_byte(), site, depth, false)
    {
        return b;
    }
    Built::hole(false)
}

/// A class constant of the file: `const SQL = '…';`.
fn php_constant(cx: &Cx, name: &str, site: usize, depth: u8) -> Option<Built> {
    if depth >= MAX_DEPTH || name.is_empty() {
        return None;
    }
    let mut stack = vec![cx.root];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 {
            break;
        }
        if x.kind() == "const_element" {
            let mut c = x.walk();
            let parts: Vec<Node> = x.named_children(&mut c).collect();
            if let [n, v, ..] = parts.as_slice()
                && text(*n, cx.src) == name
            {
                return cx.eval(*v, site, depth + 1);
            }
            continue;
        }
        if is_function(Lang::Php, x.kind()) {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    None
}

/// `new P<"…", …>(x)`, which the grammar reads as the comparison
/// `P < "…"`: the provider's first static argument.
fn fsharp_generic_misparse(n: Node) -> Option<Node> {
    if n.kind() != "infix_expression" || n.named_child_count() != 3 {
        return None;
    }
    let (head, op, arg) = (n.named_child(0)?, n.named_child(1)?, n.named_child(2)?);
    (head.kind() == "long_identifier_or_op"
        && op.kind() == "infix_op"
        && arg.kind() == "const")
        .then_some(arg)
}

/// The bindings a node makes: `(name node, value node, appends)`.
fn bindings<'t>(cx: &Cx, l: Lang, x: Node<'t>) -> Vec<(Node<'t>, Node<'t>, bool)> {
    let mut out = Vec::new();
    match (l, x.kind()) {
        (Lang::CSharp, "variable_declarator") => {
            if let Some(name) = x.child_by_field_name("name") {
                let mut c = x.walk();
                let value = x
                    .named_children(&mut c)
                    .filter(|v| v.id() != name.id())
                    .find(|v| {
                        !matches!(v.kind(), "bracketed_argument_list" | "tuple_pattern")
                    });
                if let Some(v) = value {
                    let v = if v.kind() == "equals_value_clause" {
                        v.named_child(0).unwrap_or(v)
                    } else {
                        v
                    };
                    out.push((name, v, false));
                }
            }
        }
        (Lang::CSharp, "assignment_expression") => {
            let op = x
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .unwrap_or("=");
            if let (Some(a), Some(b)) = (
                x.child_by_field_name("left"),
                x.child_by_field_name("right"),
            ) && matches!(op, "=" | "+=")
            {
                out.push((a, b, op == "+="));
            }
        }
        (Lang::Go, "short_var_declaration" | "assignment_statement") => {
            let op = x
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .unwrap_or("=");
            if let (Some(a), Some(b)) = (
                x.child_by_field_name("left"),
                x.child_by_field_name("right"),
            ) && matches!(op, "=" | ":=" | "+=")
            {
                let mut c1 = a.walk();
                let mut c2 = b.walk();
                let names: Vec<Node> = a.named_children(&mut c1).collect();
                let values: Vec<Node> = b.named_children(&mut c2).collect();
                if names.len() == values.len() {
                    for (n, v) in names.into_iter().zip(values) {
                        out.push((n, v, op == "+="));
                    }
                } else if let ([first, ..], [v]) = (names.as_slice(), values.as_slice()) {
                    // `stmt, err := db.Prepare(…)`: the call's first result.
                    out.push((*first, *v, false));
                }
            }
        }
        (Lang::Go, "var_spec" | "const_spec") => {
            let mut c = x.walk();
            let names: Vec<Node> = x
                .children_by_field_name("name", &mut c)
                .filter(|n| n.kind() == "identifier")
                .collect();
            if let Some(vals) = x.child_by_field_name("value") {
                let mut c2 = vals.walk();
                let values: Vec<Node> = vals.named_children(&mut c2).collect();
                if names.len() == values.len() {
                    for (n, v) in names.into_iter().zip(values) {
                        out.push((n, v, false));
                    }
                }
            }
        }
        (Lang::Php, "assignment_expression") => {
            if let (Some(a), Some(b)) = (
                x.child_by_field_name("left"),
                x.child_by_field_name("right"),
            ) {
                out.push((a, b, false));
            }
        }
        (Lang::Php, "augmented_assignment_expression") => {
            let op = x
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .unwrap_or("");
            if let (Some(a), Some(b)) = (
                x.child_by_field_name("left"),
                x.child_by_field_name("right"),
            ) && op == ".="
            {
                out.push((a, b, true));
            }
        }
        (Lang::FSharp, "function_or_value_defn") => {
            let mut c = x.walk();
            let left = x
                .named_children(&mut c)
                .find(|n| n.kind() == "value_declaration_left");
            if let (Some(left), Some(body)) = (left, x.child_by_field_name("body")) {
                out.push((left, body, false));
            }
        }
        _ => {}
    }
    out
}

/// The value the last binding of `name` before `before` evaluates to
/// (`+=`/`.=` after it appended), in the functions holding `before`,
/// innermost first, then at the top level (a constant, a field, a
/// package `const`). `top_only` reads the top level alone.
fn assigned(
    cx: &Cx,
    l: Lang,
    name: &str,
    before: usize,
    site: usize,
    depth: u8,
    top_only: bool,
) -> Option<Built> {
    let scopes = if top_only || before == usize::MAX {
        Vec::new()
    } else {
        enclosing_functions(l, cx.root, before)
    };
    for f in scopes {
        if let Some(b) = assigned_in(cx, l, f, name, before, site, depth) {
            return Some(b);
        }
    }
    assigned_in(cx, l, cx.root, name, usize::MAX, site, depth)
}

fn assigned_in(
    cx: &Cx,
    l: Lang,
    scope: Node,
    name: &str,
    before: usize,
    site: usize,
    depth: u8,
) -> Option<Built> {
    let mut found: Vec<(usize, Node, bool)> = Vec::new();
    let mut stack = vec![scope];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 || x.start_byte() >= before {
            continue;
        }
        for (n, v, append) in bindings(cx, l, x) {
            if text(n, cx.src).trim() == name && v.end_byte() <= before {
                found.push((x.start_byte(), v, append));
            }
        }
        if x.id() != scope.id() && is_function(l, x.kind()) {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    found.sort_by_key(|(b, _, _)| *b);
    let at = found.iter().rposition(|(_, _, a)| !a)?;
    let mut b = cx.eval(found[at].1, site, depth + 1)?;
    for (_, r, _) in &found[at + 1..] {
        let part = cx
            .eval(*r, site, depth + 1)
            .unwrap_or_else(|| Built::hole(names_param(cx, *r, site)));
        b = b.join(part);
    }
    Some(b)
}

/// The callee of a PHP, C# construction or F# call: `(last segment,
/// receiver with `->`, `?->`, `::` and `\` read as `.`)`.
pub(super) fn callee_parts<'s>(cx: &Cx<'s>, n: Node) -> Option<(&'s str, Cow<'s, str>)> {
    let l = lang(cx)?;
    let src = cx.src;
    match (l, n.kind()) {
        (
            Lang::Php,
            "member_call_expression"
            | "nullsafe_member_call_expression"
            | "scoped_call_expression",
        ) => {
            let name = text(n.child_by_field_name("name")?, src);
            let recv = n
                .child_by_field_name("object")
                .or_else(|| n.child_by_field_name("scope"))
                .map(|r| text(r, src))
                .unwrap_or("");
            Some((name, php_path(recv)))
        }
        (Lang::Php, "function_call_expression") => {
            let f = text(n.child_by_field_name("function")?, src);
            let f = f.rsplit('\\').next().unwrap_or(f);
            Some((f, Cow::Borrowed("")))
        }
        (Lang::CSharp | Lang::Php, "object_creation_expression") => {
            let t = n.child_by_field_name("type").or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c)
                    .find(|k| matches!(k.kind(), "name" | "qualified_name"))
            })?;
            let t = text(t, src).trim();
            let t = t.split('<').next().unwrap_or(t);
            let t = t.rsplit(['.', '\\']).next().unwrap_or(t);
            Some((t, Cow::Borrowed("")))
        }
        (Lang::FSharp, "application_expression") => {
            let mut head = n.named_child(0)?;
            if head.kind() == "infix_expression" {
                let mut c = head.walk();
                head = head.named_children(&mut c).last()?;
            }
            let t = text(head, src).trim();
            let t = t.split('<').next().unwrap_or(t).trim_end();
            Some(match t.rsplit_once('.') {
                Some((r, last)) => (last, Cow::Borrowed(r)),
                None => (t, Cow::Borrowed("")),
            })
        }
        (Lang::FSharp, "infix_expression") => {
            fsharp_generic_misparse(n)?;
            if text(n.named_child(1)?, src) != "<" {
                return None;
            }
            let t = text(n.named_child(0)?, src);
            Some((t.rsplit('.').next().unwrap_or(t), Cow::Borrowed("")))
        }
        (Lang::FSharp, "generic_type") => {
            let t = text(n.named_child(0)?, src);
            Some((t.rsplit('.').next().unwrap_or(t), Cow::Borrowed("")))
        }
        _ => None,
    }
}

fn php_path(recv: &str) -> Cow<'_, str> {
    if !recv.contains(['-', ':', '\\', '?']) {
        return Cow::Borrowed(recv);
    }
    let r = recv
        .replace("?->", ".")
        .replace("->", ".")
        .replace("::", ".")
        .replace('\\', ".");
    Cow::Owned(r.trim_start_matches('.').to_string())
}

/// Call nodes the generic walk does not take: C# constructions, F#
/// applications (the innermost of a curried chain) and type provider
/// arguments.
pub(super) fn is_call(cx: &Cx, n: Node) -> bool {
    match (lang(cx), n.kind()) {
        (Some(Lang::FSharp), "application_expression") => n
            .named_child(0)
            .is_some_and(|h| h.kind() != "application_expression"),
        (Some(Lang::FSharp), "generic_type") => true,
        (Some(Lang::FSharp), "infix_expression") => {
            fsharp_generic_misparse(n).is_some()
                && n.named_child(1).is_some_and(|o| text(o, cx.src) == "<")
        }
        _ => false,
    }
}

pub(super) fn is_construct(cx: &Cx, n: Node) -> bool {
    match (lang(cx), n.kind()) {
        (Some(Lang::CSharp), "object_creation_expression") => true,
        (Some(Lang::FSharp), "application_expression") => {
            n.parent().is_some_and(|p| {
                p.kind() == "prefixed_expression" && text(p, cx.src).starts_with("new")
            }) || n.named_child(0).is_some_and(|h| {
                let t = text(h, cx.src);
                !t.contains('.') && t.starts_with(|c: char| c.is_ascii_uppercase())
            }) && n.named_child(1).is_some_and(|a| {
                matches!(a.kind(), "paren_expression" | "tuple_expression")
            })
        }
        _ => false,
    }
}

/// Whether an argument names a `context.Context` (`ctx`, `r.Context()`,
/// `context.Background()`).
fn context_like(t: &str) -> bool {
    let t = t.trim();
    let last = t.rsplit('.').next().unwrap_or(t);
    last == "ctx"
        || last.ends_with("Ctx")
        || last.ends_with("ctx")
        || t.ends_with("Context()")
        || t.starts_with("context.")
}

/// The argument a row reads: Go skips a leading context, F# reads its
/// applications and provider arguments, and a C# construction with no
/// text argument reads its initializer's `CommandText`.
pub(super) fn arg_node<'t>(
    cx: &Cx,
    node: Node<'t>,
    index: u8,
    keywords: &[&str],
) -> Option<Option<Node<'t>>> {
    let l = lang(cx)?;
    if matches!(
        node.kind(),
        "call_expression" | "member_call_expression" | "nullsafe_member_call_expression"
    ) && prepared_receiver(cx, l, node)
    {
        return Some(None);
    }
    match (l, node.kind()) {
        (Lang::Go, "call_expression") => {
            let args = positional(cx, node);
            let shift =
                args.first().is_some_and(|a| context_like(text(*a, cx.src))) as usize;
            Some(args.get(index as usize + shift).copied())
        }
        (
            Lang::FSharp,
            "application_expression" | "generic_type" | "infix_expression",
        ) => Some(fsharp_args(node).get(index as usize).copied()),
        (Lang::CSharp, "object_creation_expression") => {
            let args = args_of(node, cx.src);
            let keyed = args.iter().find_map(|(k, v)| {
                k.as_deref()
                    .is_some_and(|k| keywords.contains(&k))
                    .then_some(*v)
            });
            if let Some(v) = keyed.or_else(|| {
                args.iter()
                    .filter(|(k, _)| k.is_none())
                    .map(|(_, v)| *v)
                    .nth(index as usize)
            }) {
                return Some(Some(v));
            }
            Some(initializer_value(cx, node, "CommandText"))
        }
        _ => None,
    }
}

/// A call run through a prepared statement (`stmt.Query(id)`,
/// `$stmt->executeQuery([…])`): its arguments are bind values, its SQL was
/// read where it was prepared, so it is no site. The receiver is a
/// statement when its name says so (`stmt`, `insertStmt`, `$statement`,
/// `tx.Stmt(s)`) or its binding before the call is a `Prepare…` call.
fn prepared_receiver(cx: &Cx, l: Lang, node: Node) -> bool {
    if !matches!(l, Lang::Go | Lang::Php) {
        return false;
    }
    let Some((last, recv)) = callee_parts(cx, node).or_else(|| {
        super::callee_parts(node, cx.src).map(|(a, b)| (a, Cow::Borrowed(b)))
    }) else {
        return false;
    };
    // Only the calls a statement runs (a query builder held in a `stmt`
    // variable keeps its `Where` fragments).
    let runs = match l {
        Lang::Go => ["Query", "QueryRow", "Exec", "Get", "Select"]
            .iter()
            .any(|r| {
                last.strip_prefix(r)
                    .is_some_and(|t| matches!(t, "" | "x" | "Context" | "xContext"))
            }),
        _ => last.starts_with("execute") || last.starts_with("fetch"),
    };
    if !runs || recv.is_empty() {
        return false;
    }
    let tail = recv
        .rsplit('.')
        .next()
        .unwrap_or(&recv)
        .to_ascii_lowercase();
    if tail.contains("stmt") || tail.ends_with("statement") {
        return true;
    }
    if recv.contains(['.', '(']) {
        return false;
    }
    binding_value(cx, l, recv.trim(), node.start_byte()).is_some_and(|v| {
        let v = unwrap(v);
        callee_parts(cx, v)
            .map(|(a, _)| a)
            .or_else(|| super::callee_parts(v, cx.src).map(|(a, _)| a))
            .is_some_and(|c| c.starts_with("Prepare") || c == "prepare")
    })
}

/// The value of the last plain binding of `name` before `before` in the
/// innermost function holding it.
fn binding_value<'t>(
    cx: &Cx<'t>,
    l: Lang,
    name: &str,
    before: usize,
) -> Option<Node<'t>> {
    let f = enclosing_functions(l, cx.root, before).into_iter().next()?;
    let mut best: Option<(usize, Node)> = None;
    let mut stack = vec![f];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 || x.start_byte() >= before {
            continue;
        }
        for (n, v, append) in bindings(cx, l, x) {
            if !append
                && text(n, cx.src).trim() == name
                && best.is_none_or(|(b, _)| x.start_byte() > b)
            {
                best = Some((x.start_byte(), v));
            }
        }
        if x.id() != f.id() && is_function(l, x.kind()) {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    best.map(|(_, v)| v)
}

/// `new X { Member = value }`: the value.
fn initializer_value<'t>(cx: &Cx, node: Node<'t>, member: &str) -> Option<Node<'t>> {
    let init = node.child_by_field_name("initializer")?;
    let mut c = init.walk();
    for a in init.named_children(&mut c) {
        if a.kind() == "assignment_expression"
            && let (Some(l), Some(r)) = (
                a.child_by_field_name("left"),
                a.child_by_field_name("right"),
            )
            && text(l, cx.src).trim() == member
        {
            return Some(r);
        }
    }
    None
}

/// The text a C# call taking a `FormattableString` is handed: an
/// interpolated string's holes are bound parameters; a plain literal is
/// read as written.
pub(super) fn read_formattable(cx: &Cx, node: Node, tagged: bool) -> Option<Reading> {
    if tagged || lang(cx)? != Lang::CSharp {
        return None;
    }
    let v = unwrap(*positional(cx, node).first()?);
    let v = if v.kind() == "argument" {
        unwrap(v.named_child(0)?)
    } else {
        v
    };
    if !matches!(
        v.kind(),
        "interpolated_string_expression"
            | "string_literal"
            | "verbatim_string_literal"
            | "raw_string_literal"
    ) {
        return None;
    }
    let b = cx.eval(v, node.start_byte(), 0)?;
    let sql = b.sql();
    if !b.literal_head() || !starts_with_statement(&sql) {
        return None;
    }
    let r = crate::plugins::sql::read_text(&sql);
    Some(Reading::statement(r.verbs, r.calls, false, false))
}

/// A literal that is no statement but a name, handed to a command or a
/// Dapper call in a function that sets `CommandType.StoredProcedure`: the
/// procedure of that name.
pub(super) fn procedure_form(cx: &Cx, node: Node, b: &Built) -> Option<Reading> {
    if !matches!(lang(cx)?, Lang::CSharp | Lang::FSharp) || b.holes {
        return None;
    }
    let name = b.text.trim().replace(['[', ']', '"'], "");
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '$' | '#' | '@'))
    {
        return None;
    }
    let l = lang(cx)?;
    let marked = text(node, cx.src).contains(STORED_PROCEDURE_MARKER)
        || enclosing_functions(l, cx.root, node.start_byte())
            .last()
            .is_some_and(|f| text(*f, cx.src).contains(STORED_PROCEDURE_MARKER));
    if !marked {
        return None;
    }
    let call = match name.rsplit_once('.') {
        Some((s, p)) => (Some(s.to_string()), p.to_string()),
        None => (None, name),
    };
    Some(Reading::statement(
        vec!["CALL".into()],
        vec![call],
        false,
        false,
    ))
}

/// A fragment of GORM, bun, xorm or squirrel is read only when it is a
/// condition or a join written as SQL (`Where("age > ?", n)`); every other
/// row's fragment is taken as written.
pub(super) fn fragment_admits(cx: &Cx, callee: &str, b: &Built) -> bool {
    let Some(l) = lang(cx) else {
        return true;
    };
    let t = b.text.trim();
    if !fragment_is_sql(t) {
        return false;
    }
    if l != Lang::Go {
        return true;
    }
    match callee {
        "Join" | "Joins" => {
            let up = t.to_ascii_uppercase();
            ["JOIN", "LEFT", "RIGHT", "INNER", "CROSS", "FULL", "OUTER"]
                .iter()
                .any(|k| up.starts_with(k))
        }
        "Where" | "Or" | "Not" | "Having" | "WhereOr" | "And" => {
            if t.contains(['?', '=', '<', '>']) || t.contains(HOLE) {
                return true;
            }
            let up = format!(" {} ", t.to_ascii_uppercase());
            [
                " LIKE ",
                " IN ",
                " IN(",
                " IS ",
                " BETWEEN ",
                " EXISTS",
                " NOT ",
                " AND ",
                " OR ",
            ]
            .iter()
            .any(|k| up.contains(k))
        }
        _ => true,
    }
}

/// A fragment is SQL text only when it holds white space, an operator or
/// parenthesis, or is a lone SQL keyword: a bare name (`id`,
/// `users.name`) is a column, not SQL text.
fn fragment_is_sql(t: &str) -> bool {
    const LONE_KEYWORDS: &[&str] = &[
        "NULL",
        "TRUE",
        "FALSE",
        "DEFAULT",
        "CURRENT_TIMESTAMP",
        "CURRENT_DATE",
        "CURRENT_TIME",
        "LOCALTIMESTAMP",
    ];
    !t.is_empty()
        && (t.contains(char::is_whitespace)
            || t.contains([
                '=', '<', '>', '!', '+', '-', '*', '/', '%', '(', ')', ',', '?', ':',
                '|', '&', '\'', '"', '`', HOLE,
            ])
            || LONE_KEYWORDS.contains(&t.to_ascii_uppercase().as_str()))
}

/// The command a call runs (`cmd.ExecuteReader()`): its text is the last
/// value assigned to `cmd.<Property>` before the call in the functions
/// holding it, `+=` appended.
pub(super) fn read_assigned(cx: &Cx, node: Node, call: &SqlCall) -> Option<Reading> {
    let l = lang(cx)?;
    let (_, recv) = callee_parts(cx, node).or_else(|| {
        super::callee_parts(node, cx.src).map(|(a, b)| (a, Cow::Borrowed(b)))
    })?;
    let recv = recv.trim();
    if recv.is_empty() {
        return None;
    }
    let site = node.start_byte();
    let b = property_text(cx, l, recv, "CommandText", site)?;
    reading(cx, node, &b, call.computed)
}

/// A statement reading of `b`, as an `Arg` row reads it.
fn reading(cx: &Cx, node: Node, b: &Built, computed: bool) -> Option<Reading> {
    if b.literal_head() {
        let sql = b.sql();
        if !starts_with_statement(&sql) {
            return procedure_form(cx, node, b);
        }
        let r = crate::plugins::sql::read_text(&sql);
        Some(Reading::statement(r.verbs, r.calls, b.holes, b.param))
    } else if computed {
        Some(Reading::statement(vec![], vec![], true, b.param))
    } else {
        None
    }
}

/// `(receiver, member, value, appends)` of an assignment to a member.
fn member_assignment<'t>(
    cx: &Cx<'t>,
    l: Lang,
    x: Node<'t>,
) -> Option<(&'t str, &'t str, Node<'t>, bool)> {
    match (l, x.kind()) {
        (Lang::CSharp, "assignment_expression") => {
            let left = x.child_by_field_name("left")?;
            if left.kind() != "member_access_expression" {
                return None;
            }
            let op = x
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .unwrap_or("=");
            if !matches!(op, "=" | "+=") {
                return None;
            }
            let recv = text(left.child_by_field_name("expression")?, cx.src);
            let member = text(left.child_by_field_name("name")?, cx.src);
            Some((recv, member, x.child_by_field_name("right")?, op == "+="))
        }
        (Lang::FSharp, "mutate_expression") => {
            let a = text(x.child_by_field_name("assignee")?, cx.src).trim();
            let (recv, member) = a.rsplit_once('.')?;
            Some((recv, member, x.child_by_field_name("value")?, false))
        }
        _ => None,
    }
}

/// The text last assigned to `recv.member` before `site`.
fn property_text(
    cx: &Cx,
    l: Lang,
    recv: &str,
    member: &str,
    site: usize,
) -> Option<Built> {
    for f in enclosing_functions(l, cx.root, site) {
        let mut found: Vec<(usize, Node, bool)> = Vec::new();
        let mut stack = vec![f];
        let mut seen = 0usize;
        while let Some(x) = stack.pop() {
            seen += 1;
            if seen > 20_000 || x.start_byte() >= site {
                continue;
            }
            if let Some((r, m, v, append)) = member_assignment(cx, l, x)
                && m == member
                && r.trim() == recv
            {
                found.push((x.start_byte(), v, append));
            }
            if x.id() != f.id() && is_function(l, x.kind()) {
                continue;
            }
            let mut c = x.walk();
            stack.extend(x.named_children(&mut c));
        }
        found.sort_by_key(|(b, _, _)| *b);
        let Some(at) = found.iter().rposition(|(_, _, a)| !a) else {
            continue;
        };
        let mut b = cx
            .eval(found[at].1, site, 0)
            .unwrap_or_else(|| Built::hole(names_param(cx, found[at].1, site)));
        for (_, r, _) in &found[at + 1..] {
            let part = cx
                .eval(*r, site, 0)
                .unwrap_or_else(|| Built::hole(names_param(cx, *r, site)));
            b = b.join(part);
        }
        return Some(b);
    }
    None
}

/// An assignment to a command's `CommandText` that no call running the
/// command follows in its function is a site of its own (the command is
/// handed elsewhere, or run by a framework). Answers whether `node` is
/// such an assignment, so the walk goes on to its children only.
pub(super) fn property_site(
    cx: &Cx,
    node: Node,
    apis: &[&'static SqlTextApi],
    sites: &mut Vec<Site>,
) -> bool {
    let Some(l) = lang(cx) else {
        return false;
    };
    if !matches!(node.kind(), "assignment_expression" | "mutate_expression") {
        return false;
    }
    let Some((recv, member, value, append)) = member_assignment(cx, l, node) else {
        return false;
    };
    let Some((api, prop)) = apis.iter().find_map(|a| {
        a.calls
            .iter()
            .find(|c| c.shape == SqlShape::Property && c.callee == member)
            .map(|c| (*a, c))
    }) else {
        return false;
    };
    if append {
        return true;
    }
    let recv = recv.trim();
    // A later call of the same command running it.
    let runs: Vec<&str> = apis
        .iter()
        .flat_map(|a| a.calls.iter())
        .filter(|c| c.text == SqlText::Assigned && c.shape != SqlShape::Property)
        .map(|c| c.callee)
        .collect();
    let scope = enclosing_functions(l, cx.root, node.start_byte())
        .into_iter()
        .last()
        .unwrap_or(cx.root);
    let mut stack = vec![scope];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 {
            break;
        }
        if x.start_byte() > node.end_byte()
            && (super::is_call(x) || is_call(cx, x))
            && let Some((last, r)) = callee_parts(cx, x).or_else(|| {
                super::callee_parts(x, cx.src).map(|(a, b)| (a, Cow::Borrowed(b)))
            })
            && runs.contains(&last)
            && r.trim() == recv
        {
            return true;
        }
        if x.end_byte() <= node.end_byte() && x.id() != scope.id() {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    let site = node.start_byte();
    let b = cx
        .eval(value, site, 0)
        .unwrap_or_else(|| Built::hole(names_param(cx, value, site)));
    if let Some(r) = reading(cx, node, &b, prop.computed) {
        sites.push(Site {
            byte: site,
            line: node.start_position().row as u32 + 1,
            library: api.library,
            callee: prop.callee.to_string(),
            verbs: r.verbs,
            calls: r.calls,
            dynamic: r.dynamic,
            param: r.param,
        });
    }
    true
}
