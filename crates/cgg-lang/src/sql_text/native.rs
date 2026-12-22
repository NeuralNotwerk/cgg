//! The node shapes of Ruby, Rust, C, C++, Objective-C, Swift and Dart
//! (`cgg_core::stdlib::sql_text::native` rows): call sites the generic
//! walk does not see as calls (a Rust macro, an Objective-C message, a
//! C++ declaration that constructs, SOCI's `<<`, Ruby's `DB["…"]`), their
//! callees and arguments, string literals with their holes, and the
//! assignments a local is read through.
//!
//! Every function answers `None` (or the neutral value) for any other
//! language, so the generic reading stands.

use tree_sitter::Node;

use super::{Built, Cx, HOLE, MAX_DEPTH, MAX_TEXT, is_identifier, text};
use crate::queues::split_keyed;

fn native(lang: &str) -> bool {
    matches!(
        lang,
        "ruby" | "rust" | "c" | "cpp" | "objc" | "swift" | "dart"
    )
}

fn c_family(lang: &str) -> bool {
    matches!(lang, "c" | "cpp" | "objc")
}

/// `(construct, call)` for a node of one of these languages: every
/// construction here is a call (`QSqlQuery q("…")`, `new QSqlQuery(…)`,
/// `SQLRequest<Row>(sql:)`), matched by the type's name.
pub(super) fn site(lang: &str, node: Node) -> Option<(bool, bool)> {
    if !native(lang) {
        return None;
    }
    let call = match (lang, node.kind()) {
        ("ruby", "element_reference") => true,
        ("rust", "macro_invocation") => true,
        ("objc", "message_expression") => true,
        (_, "new_expression") => true,
        ("cpp", "init_declarator") => node
            .child_by_field_name("value")
            .is_some_and(|v| v.kind() == "argument_list"),
        ("cpp", "binary_expression") => node
            .child_by_field_name("operator")
            .is_some_and(|o| o.kind() == "<<"),
        ("swift", "constructor_expression") => true,
        (_, k) => crate::channels::is_call_kind(k),
    };
    Some((false, call))
}

fn slice(src: &[u8], from: usize, to: usize) -> &str {
    std::str::from_utf8(&src[from..to]).unwrap_or("")
}

/// The callee of a call: `(last segment, receiver as written or "")`.
pub(super) fn callee_parts<'s>(
    lang: &str,
    node: Node,
    src: &'s [u8],
) -> Option<Option<(&'s str, &'s str)>> {
    if !native(lang) {
        return None;
    }
    Some(match (lang, node.kind()) {
        ("ruby", "call") => {
            let m = node.child_by_field_name("method");
            let r = node.child_by_field_name("receiver");
            m.map(|m| (text(m, src), r.map_or("", |r| text(r, src))))
        }
        ("ruby", "element_reference") => node
            .child_by_field_name("object")
            .map(|o| ("[]", text(o, src))),
        ("rust", "macro_invocation") => {
            let m = node.child_by_field_name("macro")?;
            let (name, path) = path_parts(m, src);
            // `query!`: the name and the bang after it, as written.
            let end = name.end_byte();
            if src.get(end) == Some(&b'!') {
                Some((slice(src, name.start_byte(), end + 1), path))
            } else {
                None
            }
        }
        ("rust", "call_expression") => {
            let f = node.child_by_field_name("function")?;
            rust_callee(f, src)
        }
        ("objc", "message_expression") => {
            let m = node.child_by_field_name("method")?;
            let r = node.child_by_field_name("receiver");
            Some((text(m, src), r.map_or("", |r| text(r, src))))
        }
        (_, "new_expression") => {
            let t = node.child_by_field_name("type")?;
            Some(type_parts(t, src))
        }
        ("cpp", "init_declarator") => {
            let decl = node.parent()?;
            let t = decl.child_by_field_name("type")?;
            Some(type_parts(t, src))
        }
        ("cpp", "binary_expression") => {
            let o = node.child_by_field_name("operator")?;
            let l = node.child_by_field_name("left")?;
            Some((text(o, src), text(l, src)))
        }
        (l, "call_expression") if c_family(l) => {
            let f = node.child_by_field_name("function")?;
            c_callee(f, src)
        }
        ("swift", "constructor_expression") => {
            let t = node.child_by_field_name("constructed_type")?;
            let t = first_named(t)
                .filter(|t| t.kind() == "type_identifier")
                .unwrap_or(t);
            Some((text(t, src), ""))
        }
        _ => return None,
    })
}

fn first_named(n: Node) -> Option<Node> {
    n.named_child(0)
}

/// `a::b::c` as `(c node, "a::b")`; a plain identifier as itself.
fn path_parts<'t, 's>(n: Node<'t>, src: &'s [u8]) -> (Node<'t>, &'s str) {
    match n.kind() {
        "scoped_identifier" | "qualified_identifier" => {
            let name = n.child_by_field_name("name").unwrap_or(n);
            let path = n
                .child_by_field_name("path")
                .or_else(|| n.child_by_field_name("scope"))
                .map_or("", |p| text(p, src));
            (name, path)
        }
        _ => (n, ""),
    }
}

fn rust_callee<'s>(f: Node, src: &'s [u8]) -> Option<(&'s str, &'s str)> {
    match f.kind() {
        "field_expression" => {
            let name = f.child_by_field_name("field")?;
            let v = f.child_by_field_name("value")?;
            Some((text(name, src), text(v, src)))
        }
        "scoped_identifier" => {
            let (name, path) = path_parts(f, src);
            Some((text(name, src), path))
        }
        "generic_function" => rust_callee(f.child_by_field_name("function")?, src),
        "identifier" => Some((text(f, src), "")),
        _ => None,
    }
}

fn c_callee<'s>(f: Node, src: &'s [u8]) -> Option<(&'s str, &'s str)> {
    match f.kind() {
        "field_expression" => {
            let name = f.child_by_field_name("field")?;
            let v = f.child_by_field_name("argument")?;
            Some((text(name, src), text(v, src)))
        }
        "qualified_identifier" => {
            let (name, path) = path_parts(f, src);
            match name.kind() {
                "qualified_identifier" | "template_function" => {
                    let (n, _) = c_callee(name, src)?;
                    Some((n, path))
                }
                _ => Some((text(name, src), path)),
            }
        }
        "template_function" => c_callee(f.child_by_field_name("name")?, src),
        "identifier" => Some((text(f, src), "")),
        _ => None,
    }
}

/// A constructed type: `SQLite::Statement` as `("Statement", "SQLite")`.
fn type_parts<'s>(t: Node, src: &'s [u8]) -> (&'s str, &'s str) {
    match t.kind() {
        "qualified_identifier" => {
            let (name, path) = path_parts(t, src);
            let name = match name.kind() {
                "template_type" => name.child_by_field_name("name").unwrap_or(name),
                _ => name,
            };
            (text(name, src), path)
        }
        "template_type" => (text(t.child_by_field_name("name").unwrap_or(t), src), ""),
        _ => (text(t, src), ""),
    }
}

/// The arguments of a site the generic reader does not know.
pub(super) fn args<'t>(
    lang: &str,
    node: Node<'t>,
    src: &[u8],
) -> Option<Vec<(Option<String>, Node<'t>)>> {
    if !native(lang) {
        return None;
    }
    let unfielded = |skip: &[&str]| {
        let mut out = Vec::new();
        let mut c = node.walk();
        for (i, ch) in node.children(&mut c).enumerate() {
            let field = node.field_name_for_child(i as u32);
            if !ch.is_named()
                || ch.kind().contains("comment")
                || field.is_some_and(|f| skip.contains(&f))
            {
                continue;
            }
            out.push((None, ch));
        }
        out
    };
    match (lang, node.kind()) {
        ("ruby", "element_reference") => Some(unfielded(&["object"])),
        ("objc", "message_expression") => Some(unfielded(&["receiver", "method"])),
        ("rust", "macro_invocation") => {
            // The token tree's first string literal.
            let mut c = node.walk();
            let tt = node
                .named_children(&mut c)
                .find(|n| n.kind() == "token_tree")?;
            let mut c = tt.walk();
            let s = tt
                .named_children(&mut c)
                .find(|n| matches!(n.kind(), "string_literal" | "raw_string_literal"));
            Some(s.map(|s| vec![(None, s)]).unwrap_or_default())
        }
        ("cpp", "init_declarator") => {
            let v = node.child_by_field_name("value")?;
            let mut c = v.walk();
            Some(
                v.named_children(&mut c)
                    .filter(|a| !a.kind().contains("comment"))
                    .map(|a| (None, a))
                    .collect(),
            )
        }
        ("cpp", "binary_expression") => {
            Some(vec![(None, node.child_by_field_name("right")?)])
        }
        ("swift", "constructor_expression") => {
            let mut c = node.walk();
            let suffix = node
                .named_children(&mut c)
                .find(|n| n.kind() == "constructor_suffix")?;
            let mut c = suffix.walk();
            let list = suffix
                .named_children(&mut c)
                .find(|n| n.kind() == "value_arguments")?;
            let mut c = list.walk();
            Some(
                list.named_children(&mut c)
                    .map(|a| split_keyed(a, src))
                    .collect(),
            )
        }
        _ => None,
    }
}

/// Node kinds whose text is a hole in a literal.
const HOLE_KINDS: &[&str] = &[
    "interpolation",
    "interpolated_expression",
    "template_substitution",
];

/// Delimiters inside a literal node.
const DELIMITER_KINDS: &[&str] = &[
    "heredoc_end",
    "heredoc_start",
    "raw_string_delimiter",
    "comment",
];

const STRING_KINDS: &[&str] = &[
    // Ruby
    "string",
    "chained_string",
    "heredoc_body",
    // Rust, C family (`@"…"` too), Dart
    "string_literal",
    "raw_string_literal",
    // Swift
    "line_string_literal",
    "multi_line_string_literal",
];

impl Cx<'_> {
    /// A literal of these languages, read from its content nodes: holes
    /// (`#{…}`, `\(…)`, `${…}`) as [`HOLE`], escapes decoded.
    fn literal(&self, n: Node, site: usize) -> Built {
        let mut out = Built::default();
        self.literal_into(n, site, &mut out, 0);
        out
    }

    fn literal_into(&self, n: Node, site: usize, out: &mut Built, depth: u8) {
        if depth > 6 {
            return;
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            if out.text.len() >= MAX_TEXT {
                return;
            }
            let k = ch.kind();
            if HOLE_KINDS.contains(&k) {
                out.text.push(HOLE);
                out.holes = true;
                out.param |= self.names_param(ch, site);
            } else if DELIMITER_KINDS.contains(&k) {
            } else if ch.named_child_count() == 0 {
                let t = text(ch, self.src);
                if k.contains("escape") {
                    out.text.push_str(&decode_escape(t));
                } else {
                    out.text.push_str(t);
                }
            } else {
                self.literal_into(ch, site, out, depth + 1);
            }
        }
    }
}

fn decode_escape(t: &str) -> String {
    match t {
        "\\n" => "\n".into(),
        "\\t" => "\t".into(),
        "\\r" => String::new(),
        "\\0" => String::new(),
        _ => match t.strip_prefix('\\') {
            Some(r) if r.starts_with(['\n', '\r']) => String::new(),
            Some(r) => r.to_string(),
            None => t.to_string(),
        },
    }
}

/// Method names that hand back the text they are called on.
const PASS_THROUGH: &[&str] = &[
    // Ruby
    "freeze",
    "strip",
    "squish",
    "to_s",
    "dup",
    "chomp",
    "lstrip",
    "rstrip",
    "strip_heredoc",
    // Rust
    "to_string",
    "to_owned",
    "into",
    "as_str",
    "as_ref",
    "clone",
    "trim",
    // C++ / Qt
    "c_str",
    "data",
    "toUtf8",
    "toStdString",
    "toLatin1",
    "toLocal8Bit",
    "constData",
    "simplified",
    "trimmed",
    // Swift, Dart
    "trimmingCharacters",
];

/// Calls that format their receiver or first argument (holes).
const FORMATTING: &[&str] = &[
    // Ruby
    "format",
    "sprintf",
    "gsub",
    "sub",
    // C++/Qt
    "arg",
    // Objective-C
    "stringWithFormat",
    "initWithFormat",
    "stringByAppendingFormat",
    "stringByReplacingOccurrencesOfString",
    // C
    "snprintf",
    "swprintf",
    "sqlite3_mprintf",
    "sqlite3_snprintf",
    "g_strdup_printf",
];

/// Constructors and wrappers whose first argument is the text.
const TEXT_WRAPPERS: &[&str] = &[
    // Rust
    "from",
    "String",
    // Qt, C++
    "QString",
    "QStringLiteral",
    "QLatin1String",
    "QLatin1StringView",
    "string",
    "u8",
    // Dart postgres `Sql.named("…")`, `Sql("…")`
    "named",
    "Sql",
    // Objective-C
    "stringWithString",
    "stringWithUTF8String",
];

/// What a node of one of these languages evaluates to: `Some(answer)`
/// when the language reads it, `None` for the generic reading.
pub(super) fn eval(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Option<Built>> {
    let lang = cx.lang;
    if !native(lang) {
        return None;
    }
    let k = n.kind();
    if STRING_KINDS.contains(&k) {
        // Dart and C++ write adjacent literals as one node's children.
        return Some(Some(cx.literal(n, site)));
    }
    match (lang, k) {
        ("ruby", "heredoc_beginning") => Some(Some(
            heredoc_body(n)
                .map(|b| cx.literal(b, site))
                .unwrap_or_else(|| Built::hole(false)),
        )),
        ("ruby", "constant") | ("swift", "simple_identifier") => {
            Some(Some(cx.ident(n, site, depth)))
        }
        (l, "identifier") if c_family(l) => {
            let b = cx.ident(n, site, depth);
            if b.holes
                && !b.param
                && b.text == HOLE.to_string()
                && depth < MAX_DEPTH
                && let Some(d) = define(cx, text(n, cx.src), site, depth)
            {
                return Some(Some(d));
            }
            Some(Some(b))
        }
        (l, "cast_expression") if c_family(l) => Some(
            n.child_by_field_name("value")
                .and_then(|v| cx.eval(v, site, depth)),
        ),
        ("ruby", "array") => {
            // `find_by_sql(["… ?", x])`: the statement and its binds.
            Some(n.named_child(0).and_then(|e| cx.eval(e, site, depth)))
        }
        ("ruby", "binary")
        | ("swift", "additive_expression")
        | ("dart", "additive_expression") => {
            let (l, r, op) = binary_parts(n, cx.src)?;
            Some(match op {
                "+" | "<<" => {
                    let lb = cx.eval(l, site, depth);
                    let rb = cx.eval(r, site, depth);
                    if lb.is_none() && rb.is_none() {
                        None
                    } else {
                        let hole = |x: Node| Built::hole(cx.names_param(x, site));
                        Some(
                            lb.unwrap_or_else(|| hole(l))
                                .join(rb.unwrap_or_else(|| hole(r))),
                        )
                    }
                }
                "%" => cx.eval(l, site, depth).map(|mut b| {
                    b.holes = true;
                    b.param |= cx.names_param(r, site);
                    b
                }),
                _ => None,
            })
        }
        ("rust", "macro_invocation") => Some(rust_macro(cx, n, site)),
        _ => {
            if crate::channels::is_call_kind(k) || k == "message_expression" {
                Some(call_text(cx, n, site, depth))
            } else {
                None
            }
        }
    }
}

/// `(left, right, operator)` of a binary node.
fn binary_parts<'t, 's>(
    n: Node<'t>,
    src: &'s [u8],
) -> Option<(Node<'t>, Node<'t>, &'s str)> {
    if let (Some(l), Some(r)) = (
        n.child_by_field_name("left")
            .or_else(|| n.child_by_field_name("lhs")),
        n.child_by_field_name("right")
            .or_else(|| n.child_by_field_name("rhs")),
    ) {
        let op = n
            .child_by_field_name("operator")
            .or_else(|| n.child_by_field_name("op"))
            .map_or_else(|| between(l, r, src), |o| text(o, src).trim());
        return Some((l, r, op));
    }
    // Dart: `a + b` with no fields.
    let mut c = n.walk();
    let named: Vec<Node> = n.named_children(&mut c).collect();
    if named.len() >= 2 {
        let (l, r) = (named[0], named[named.len() - 1]);
        let op = between(l, r, src);
        let op = if named.len() == 3 {
            text(named[1], src).trim()
        } else {
            op
        };
        return Some((l, r, op));
    }
    None
}

fn between<'s>(l: Node, r: Node, src: &'s [u8]) -> &'s str {
    slice(src, l.end_byte(), r.start_byte().max(l.end_byte())).trim()
}

/// The body of a Ruby heredoc, among the children of the statement holding
/// it or an ancestor of it. The bodies follow the line their heredocs open
/// on, in the order they open (`execute(<<~A, <<~B)`), so it is the one
/// after those of the heredocs opened before it on its line.
fn heredoc_body(beginning: Node) -> Option<Node> {
    let mut a = beginning.parent();
    for _ in 0..8 {
        let n = a?;
        let mut c = n.walk();
        let bodies: Vec<Node> = n
            .named_children(&mut c)
            .filter(|ch| {
                ch.kind() == "heredoc_body" && ch.start_byte() >= beginning.end_byte()
            })
            .collect();
        if let Some(first) = bodies.first() {
            let before = heredocs_opened_before(n, beginning, first.start_byte());
            return bodies.get(before).copied();
        }
        a = n.parent();
    }
    None
}

/// How many heredocs under `n` open before `beginning` on its line. Only
/// what starts before `until`, the first body, is walked.
fn heredocs_opened_before(n: Node, beginning: Node, until: usize) -> usize {
    let row = beginning.start_position().row;
    let mut count = 0;
    let mut stack = vec![n];
    while let Some(x) = stack.pop() {
        if x.start_byte() >= until.min(beginning.start_byte())
            || x.end_position().row < row
        {
            continue;
        }
        if x.kind() == "heredoc_beginning" {
            count += 1;
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    count
}

/// A C-family `#define NAME "…"` of the file (the last before `site`).
fn define(cx: &Cx, name: &str, site: usize, depth: u8) -> Option<Built> {
    // `#define A B` / `#define B A` chains stop here.
    if depth > 4 {
        return None;
    }
    let mut found: Option<Node> = None;
    let mut stack = vec![cx.root];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 || x.start_byte() >= site {
            continue;
        }
        if x.kind() == "preproc_def" {
            if x.child_by_field_name("name")
                .is_some_and(|n| text(n, cx.src) == name)
                && found.is_none_or(|f| f.start_byte() < x.start_byte())
            {
                found = Some(x);
            }
            continue;
        }
        if matches!(
            x.kind(),
            "function_definition" | "compound_statement" | "class_specifier"
        ) {
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    let v = found?.child_by_field_name("value")?;
    // The value is unparsed text: read its literals (`"a" "b"`), or a
    // name defined in turn.
    let raw = text(v, cx.src).trim();
    if raw.starts_with('"') {
        Some(Built {
            text: c_literals(raw),
            holes: false,
            param: false,
            call_result: false,
        })
    } else if !raw.is_empty()
        && raw.chars().all(|c| c.is_alphanumeric() || c == '_')
        && raw != name
    {
        define(cx, raw, site, depth + 1)
    } else {
        None
    }
}

/// Adjacent C literals in unparsed text, escapes decoded.
fn c_literals(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = raw.chars().peekable();
    let mut inside = false;
    while let Some(c) = chars.next() {
        if !inside {
            if c == '"' {
                inside = true;
            }
            continue;
        }
        match c {
            '"' => inside = false,
            '\\' => {
                if let Some(e) = chars.next() {
                    out.push_str(&decode_escape(&format!("\\{e}")));
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// `format!("… {}", x)`, `concat!(…)`, `indoc!(…)`: the format string,
/// each placeholder a hole.
fn rust_macro(cx: &Cx, n: Node, site: usize) -> Option<Built> {
    let m = n.child_by_field_name("macro")?;
    let (name, _) = path_parts(m, cx.src);
    let name = text(name, cx.src);
    let mut c = n.walk();
    let tt = n
        .named_children(&mut c)
        .find(|x| x.kind() == "token_tree")?;
    let mut c = tt.walk();
    let parts: Vec<Node> = tt.named_children(&mut c).collect();
    match name {
        "format" | "formatdoc" | "indoc" | "concatdoc" => {
            let lit = parts
                .iter()
                .find(|p| matches!(p.kind(), "string_literal" | "raw_string_literal"))?;
            let base = cx.literal(*lit, site);
            let mut out = Built::default();
            let mut chars = base.text.chars().peekable();
            while let Some(ch) = chars.next() {
                match ch {
                    '{' if chars.peek() == Some(&'{') => {
                        chars.next();
                        out.text.push('{');
                    }
                    '}' if chars.peek() == Some(&'}') => {
                        chars.next();
                        out.text.push('}');
                    }
                    '{' => {
                        let mut inner = String::new();
                        for x in chars.by_ref() {
                            if x == '}' {
                                break;
                            }
                            inner.push(x);
                        }
                        let named = inner.split(':').next().unwrap_or("").trim();
                        out.text.push(HOLE);
                        out.holes = true;
                        out.param |= !named.is_empty() && cx.is_param(named, site);
                    }
                    _ => out.text.push(ch),
                }
            }
            let after = parts.iter().skip_while(|p| p.id() != lit.id()).skip(1);
            for p in after {
                out.param |= cx.names_param(*p, site);
            }
            Some(out)
        }
        "concat" => {
            let mut out = Built::default();
            for p in &parts {
                let b = cx.eval(*p, site, 0).unwrap_or_else(|| Built::hole(false));
                out = out.join(b);
            }
            Some(out)
        }
        _ => None,
    }
}

/// What a call hands back when it is string building: `None` otherwise.
fn call_text(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let (last, _) = callee_parts(cx.lang, n, cx.src)
        .flatten()
        .or_else(|| super::callee_parts(n, cx.src))?;
    let receiver = call_receiver(cx.lang, n);
    let args =
        args(cx.lang, n, cx.src).unwrap_or_else(|| crate::queues::args_of(n, cx.src));
    let first = args.iter().find(|(k, _)| k.is_none()).map(|(_, v)| *v);
    let args_param = args.iter().any(|(_, v)| cx.names_param(*v, site));
    if PASS_THROUGH.contains(&last) {
        return receiver.and_then(|r| cx.eval(r, site, depth));
    }
    if FORMATTING.contains(&last) {
        // On a receiver (`"…%1".arg(x)`, `s.gsub(…)`) or the first
        // argument (`format("…", x)`, `[NSString stringWithFormat:@"…"]`).
        let base = match receiver {
            Some(r) if !matches!(last, "stringWithFormat" | "initWithFormat") => {
                cx.eval(r, site, depth)
            }
            _ => first.and_then(|f| cx.eval(f, site, depth)),
        };
        // C `sprintf(buf, fmt, …)` / `snprintf(buf, n, fmt, …)`: the
        // format, with holes only when arguments follow it.
        if c_family(cx.lang) && matches!(last, "sprintf" | "snprintf" | "swprintf") {
            let at = if last == "sprintf" { 1 } else { 2 };
            let b = args.get(at).and_then(|(_, v)| cx.eval(*v, site, depth))?;
            let rest = &args[at + 1..];
            return Some(Built {
                holes: b.holes || !rest.is_empty(),
                param: b.param || rest.iter().any(|(_, v)| cx.names_param(*v, site)),
                text: b.text,
                call_result: false,
            });
        }
        // `sqlite3_snprintf(n, buf, fmt, …)` writes its format third.
        let base = if last == "sqlite3_snprintf" {
            args.get(2).and_then(|(_, v)| cx.eval(*v, site, depth))
        } else {
            base
        };
        return base.map(|mut b| {
            b.holes = true;
            b.param |= args_param;
            b
        });
    }
    if TEXT_WRAPPERS.contains(&last) {
        return first.and_then(|f| cx.eval(f, site, depth));
    }
    if matches!(last, "stringByAppendingString" | "append" | "push_str") {
        let r = receiver.and_then(|r| cx.eval(r, site, depth))?;
        let a = first
            .and_then(|f| cx.eval(f, site, depth))
            .unwrap_or_else(|| Built::hole(args_param));
        return Some(r.join(a));
    }
    None
}

/// The receiver node of a call, where the grammar has one.
fn call_receiver<'t>(lang: &str, n: Node<'t>) -> Option<Node<'t>> {
    match (lang, n.kind()) {
        ("ruby", "call") | ("objc", "message_expression") => {
            n.child_by_field_name("receiver")
        }
        ("rust", "call_expression") => {
            let f = n.child_by_field_name("function")?;
            (f.kind() == "field_expression")
                .then(|| f.child_by_field_name("value"))
                .flatten()
        }
        (l, "call_expression") if c_family(l) => {
            let f = n.child_by_field_name("function")?;
            (f.kind() == "field_expression")
                .then(|| f.child_by_field_name("argument"))
                .flatten()
        }
        ("swift", "call_expression") => {
            let f = n.named_child(0)?;
            (f.kind() == "navigation_expression")
                .then(|| f.child_by_field_name("target"))
                .flatten()
        }
        ("dart", _) => {
            let f = n.child_by_field_name("function")?;
            (f.kind() == "member_expression")
                .then(|| f.child_by_field_name("object"))
                .flatten()
        }
        _ => None,
    }
}

/// An assignment of these languages: `(name, value, appends)`.
pub(super) fn assignment<'t>(
    lang: &str,
    x: Node<'t>,
    src: &[u8],
) -> Option<(Node<'t>, Node<'t>, bool)> {
    if !native(lang) {
        return None;
    }
    match (lang, x.kind()) {
        ("ruby", "operator_assignment") => {
            let l = x.child_by_field_name("left")?;
            let r = x.child_by_field_name("right")?;
            Some((l, r, true))
        }
        ("ruby", "binary") => {
            // `sql << "…"` as a statement appends.
            let (l, r, op) = binary_parts(x, src)?;
            (op == "<<" && x.parent().is_some_and(|p| p.kind() != "binary"))
                .then_some((l, r, true))
        }
        ("rust", "let_declaration") => Some((
            x.child_by_field_name("pattern")?,
            x.child_by_field_name("value")?,
            false,
        )),
        ("rust", "const_item") | ("rust", "static_item") => Some((
            x.child_by_field_name("name")?,
            x.child_by_field_name("value")?,
            false,
        )),
        ("rust", "compound_assignment_expr") => Some((
            x.child_by_field_name("left")?,
            x.child_by_field_name("right")?,
            true,
        )),
        ("rust", "call_expression") => {
            // `sql.push_str("…")` appends.
            let f = x.child_by_field_name("function")?;
            if f.kind() != "field_expression"
                || f.child_by_field_name("field")
                    .is_none_or(|m| text(m, src) != "push_str")
            {
                return None;
            }
            let v = f.child_by_field_name("value")?;
            let a = crate::queues::args_of(x, src).into_iter().next()?.1;
            Some((v, a, true))
        }
        (l, "init_declarator") if c_family(l) => {
            let mut d = x.child_by_field_name("declarator")?;
            for _ in 0..4 {
                if d.kind() == "identifier" {
                    break;
                }
                d = d.child_by_field_name("declarator")?;
            }
            Some((d, x.child_by_field_name("value")?, false))
        }
        // `strcpy(buf, "…")` sets a buffer, `strcat` appends to it, and
        // `sprintf(buf, "…", …)` sets it to the formatted text.
        (l, "call_expression") if c_family(l) => {
            let f = x.child_by_field_name("function")?;
            let name = text(f, src);
            let args = crate::queues::args_of(x, src);
            let dest = c_buffer(args.first()?.1);
            match name {
                "strcpy" | "strncpy" | "strcpy_s" | "lstrcpy" | "wcscpy" => Some((
                    dest,
                    args.get(if name == "strcpy_s" { 2 } else { 1 })?.1,
                    false,
                )),
                "strcat" | "strncat" | "strcat_s" | "lstrcat" | "wcscat" => Some((
                    dest,
                    args.get(if name == "strcat_s" { 2 } else { 1 })?.1,
                    true,
                )),
                "sprintf" | "snprintf" | "swprintf" => Some((dest, x, false)),
                _ => None,
            }
        }
        (l, "assignment_expression") if c_family(l) => {
            let op = x.child_by_field_name("operator").map(|o| text(o, src));
            Some((
                x.child_by_field_name("left")?,
                x.child_by_field_name("right")?,
                op == Some("+="),
            ))
        }
        ("swift", "property_declaration") => {
            let p = x.child_by_field_name("name")?;
            let name = p.child_by_field_name("bound_identifier").unwrap_or(p);
            Some((name, x.child_by_field_name("value")?, false))
        }
        ("swift", "assignment") => {
            let op = x.child_by_field_name("operator").map(|o| text(o, src));
            Some((
                x.child_by_field_name("target")?,
                x.child_by_field_name("result")?,
                op == Some("+="),
            ))
        }
        ("dart", "initialized_variable_definition")
        | ("dart", "static_final_declaration")
        | ("dart", "initialized_identifier") => Some((
            x.child_by_field_name("name")?,
            x.child_by_field_name("value")?,
            false,
        )),
        _ => None,
    }
}

/// A name an assignment binds, beyond the generic identifier kinds.
pub(super) fn is_name(lang: &str, n: Node) -> bool {
    match lang {
        "ruby" => n.kind() == "constant",
        "swift" => matches!(n.kind(), "simple_identifier" | "pattern"),
        _ => false,
    }
}

/// Ruby has no locals table: a parameter is read off the enclosing
/// method's and blocks' parameter lists.
pub(super) fn is_param(cx: &Cx, name: &str, site: usize) -> bool {
    if cx.lang != "ruby" {
        return false;
    }
    let Some(mut n) = cx.root.descendant_for_byte_range(site, site) else {
        return false;
    };
    for _ in 0..64 {
        if matches!(
            n.kind(),
            "method" | "singleton_method" | "block" | "do_block" | "lambda"
        ) {
            let params = n.child_by_field_name("parameters").or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c).find(|p| {
                    matches!(p.kind(), "block_parameters" | "lambda_parameters")
                })
            });
            if let Some(p) = params {
                let mut c = p.walk();
                for x in p.named_children(&mut c) {
                    let id = if is_identifier(x) {
                        Some(x)
                    } else {
                        x.child_by_field_name("name")
                    };
                    if id.is_some_and(|i| text(i, cx.src) == name) {
                        return true;
                    }
                }
            }
            if matches!(n.kind(), "method" | "singleton_method") {
                return false;
            }
        }
        match n.parent() {
            Some(p) => n = p,
            None => return false,
        }
    }
    false
}

/// Whether a call's argument count fits the row: a rusqlite/duckdb
/// `Connection::execute(sql, params)` takes two, a `Statement`'s
/// `execute(params)` one.
pub(super) fn admits(
    lang: &str,
    library: &str,
    callee: &str,
    node: Node,
    src: &[u8],
) -> bool {
    if lang != "rust" {
        return true;
    }
    let n = || crate::queues::args_of(node, src).len();
    match (library, callee) {
        // A one-argument `execute`/`query` is diesel's or sqlx's
        // `RunQueryDsl` handed a connection, not SQL text.
        ("rusqlite" | "duckdb", "execute") => n() >= 2,
        ("rusqlite" | "duckdb", "query_row" | "query_row_and_then") => n() >= 3,
        (
            "tokio-postgres",
            "query" | "query_one" | "query_opt" | "query_raw" | "query_typed" | "execute"
            | "execute_raw",
        ) => n() >= 2,
        _ => true,
    }
}

/// SQL operator words a Ruby `where("…")` fragment holds.
const FRAGMENT_WORDS: &[&str] = &[
    "LIKE", "ILIKE", "IN", "IS", "NOT", "NULL", "AND", "OR", "BETWEEN", "EXISTS", "ANY",
    "ALL",
];

/// A text check beyond the statement keyword, per callee.
pub(super) fn text_ok(lang: &str, callee: &str, sql: &str, fragment: bool) -> bool {
    match (lang, callee) {
        // A hash read takes a string too: more than one word.
        ("ruby", "[]" | "fetch") => sql.trim().contains(char::is_whitespace),
        ("ruby", "where") if fragment => {
            sql.contains(['=', '<', '>', '?', '('])
                || sql.contains(':')
                || sql
                    .split(|c: char| !c.is_ascii_alphabetic())
                    .any(|w| FRAGMENT_WORDS.contains(&w.to_ascii_uppercase().as_str()))
        }
        _ => true,
    }
}

/// PostgresNIO's `query("…")`, SQLKit's `raw("…")` and GRDB's
/// `literal:` bind every interpolation as a parameter, unless it is
/// written `\(unsafeRaw: …)`/`\(raw: …)`/`\(sql: …)`.
pub(super) fn adjust(
    cx: &Cx,
    library: &str,
    callee: &str,
    arg: Node,
    mut b: Built,
) -> Built {
    if cx.lang != "swift" || !b.holes {
        return b;
    }
    let literal_label = arg
        .parent()
        .and_then(|p| p.child_by_field_name("name"))
        .is_some_and(|l| text(l, cx.src) == "literal");
    let binds = literal_label
        || (library == "PostgresNIO" && callee == "query")
        || (library == "SQLKit" && callee == "raw");
    if !binds || !STRING_KINDS.contains(&arg.kind()) {
        return b;
    }
    let mut raw = false;
    let mut stack = vec![arg];
    while let Some(x) = stack.pop() {
        if x.kind() == "interpolated_expression" {
            let t = text(x, cx.src).trim_start();
            raw |= ["unsafeRaw:", "raw:", "sql:"]
                .iter()
                .any(|p| t.starts_with(p));
            continue;
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    if !raw {
        b.holes = false;
        b.param = false;
    }
    b
}

/// Whether the text argument `v` of a `library` call is a variable bound
/// to that library's own statement call (`let stmt =
/// client.prepare("…").await?; client.query(&stmt, &[])`, `stmt =
/// conn.prep("…")`). The statement call is the SQL site and carries the
/// text; the call running it is no site of its own (reading it would make
/// its function `dynamic-sql` for a literal).
pub(super) fn prepared(cx: &Cx, library: &str, v: Node, site: usize) -> bool {
    if !native(cx.lang) {
        return false;
    }
    let v = peel(v);
    if !(is_identifier(v) || is_name(cx.lang, v)) {
        return false;
    }
    let name = text(v, cx.src);
    if cx.is_param(name, site) {
        return false;
    }
    let Some(value) = bound_value(cx, name, v.start_byte()) else {
        return false;
    };
    let value = peel_result(cx, value);
    let is_call = self::site(cx.lang, value).map_or_else(
        || value.kind() == "new_expression" || crate::channels::is_call(value),
        |(_, call)| call,
    );
    if !is_call {
        return false;
    }
    let Some((callee, _)) = callee_parts(cx.lang, value, cx.src)
        .unwrap_or_else(|| super::callee_parts(value, cx.src))
    else {
        return false;
    };
    cgg_core::stdlib::sql_text_apis(cx.lang)
        .filter(|a| a.library == library)
        .flat_map(|a| a.calls.iter())
        .any(|c| c.callee == callee)
}

/// `&x`, `*x`, `(x)`, `x.as_str()`-free: the node a reference names.
fn peel(mut n: Node) -> Node {
    loop {
        match n.kind() {
            "reference_expression"
            | "unary_expression"
            | "parenthesized_expression"
            | "pointer_expression" => {
                match n.named_child((n.named_child_count().saturating_sub(1)) as u32) {
                    Some(c) => n = c,
                    None => return n,
                }
            }
            _ => return n,
        }
    }
}

/// A call's value through `.await`, `?`, `try`, `.unwrap()`/`.expect(…)`.
fn peel_result<'t>(cx: &Cx, mut n: Node<'t>) -> Node<'t> {
    for _ in 0..8 {
        match n.kind() {
            "await_expression" | "try_expression" | "parenthesized_expression" => {
                match n.named_child(0) {
                    Some(c) if c.kind() != "await" && c.kind() != "try" => n = c,
                    _ => match n
                        .named_child((n.named_child_count().saturating_sub(1)) as u32)
                    {
                        Some(c) => n = c,
                        None => return n,
                    },
                }
            }
            "call_expression" if cx.lang == "rust" => {
                let Some(f) = n.child_by_field_name("function") else {
                    return n;
                };
                if f.kind() == "field_expression"
                    && f.child_by_field_name("field").is_some_and(|x| {
                        matches!(
                            text(x, cx.src),
                            "unwrap" | "expect" | "unwrap_or_default"
                        )
                    })
                    && let Some(r) = f.child_by_field_name("value")
                {
                    n = r;
                } else {
                    return n;
                }
            }
            _ => return n,
        }
    }
    n
}

/// The value of the last binding of `name` before `before` in the
/// function holding it (else at the top level).
fn bound_value<'t>(cx: &Cx<'t>, name: &str, before: usize) -> Option<Node<'t>> {
    let scope = super::enclosing_function(cx.root, before).unwrap_or(cx.root);
    let mut best: Option<(usize, Node)> = None;
    let mut stack = vec![scope];
    let mut seen = 0usize;
    while let Some(x) = stack.pop() {
        seen += 1;
        if seen > 20_000 || x.start_byte() >= before {
            continue;
        }
        if x.id() != scope.id() && super::FUNCTION_KINDS.contains(&x.kind()) {
            continue;
        }
        let pair = assignment(cx.lang, x, cx.src).or_else(|| match x.kind() {
            "assignment" | "assignment_expression" => Some((
                x.child_by_field_name("left")?,
                x.child_by_field_name("right")?,
                false,
            )),
            _ => None,
        });
        if let Some((l, r, append)) = pair
            && !append
            && text(l, cx.src) == name
            && r.end_byte() <= before
            && best.is_none_or(|(b, _)| b < x.start_byte())
        {
            best = Some((x.start_byte(), r));
        }
        let mut c = x.walk();
        stack.extend(x.named_children(&mut c));
    }
    best.map(|(_, r)| r)
}

/// The buffer a C string call writes: `buf`, `(char *)buf`, `&buf[0]`.
fn c_buffer(mut n: Node) -> Node {
    for _ in 0..4 {
        n = match n.kind() {
            "cast_expression" => match n.child_by_field_name("value") {
                Some(v) => v,
                None => return n,
            },
            "parenthesized_expression" => match n.named_child(0) {
                Some(v) => v,
                None => return n,
            },
            _ => return n,
        };
    }
    n
}
