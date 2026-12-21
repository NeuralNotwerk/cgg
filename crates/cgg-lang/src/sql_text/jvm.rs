//! The JVM languages' shapes for [`super`]: Java, Kotlin, Scala and Groovy
//! string literals, templates and concatenation, their method calls and
//! assignments, Scala string interpolators (`sql"…"`) and the annotation
//! reader (`@Query("…")`, `@Select("…")`, `@SqlQuery("…")`).

use cgg_core::stdlib::{SqlCall, SqlShape, SqlText, SqlTextApi};
use tree_sitter::Node;

use super::{
    Built, Cx, HOLE, Reading, Site, read_call, starts_with_statement, strip_quotes, text,
};
use crate::queues::{annotation_name, args_of, is_annotation, split_keyed, unwrap};

/// The languages every row of `cgg_core::stdlib::sql_text::jvm` covers.
pub(super) const JVM: &[&str] = &["java", "kotlin", "scala", "groovy"];

/// Children of a string literal that are run-time holes: Kotlin `$x` and
/// `${x}`, Groovy GString `${x}`/`$x`, Scala `$x`/`${x}`.
const HOLE_KINDS: &[&str] = &[
    "interpolated_identifier",
    "interpolated_expression",
    "gstring_brace_interpolation",
    "gstring_interpolation",
    "gstring_dollar_interpolation",
    "interpolation",
];

/// Delimiters of a Kotlin template hole, written around the hole itself.
const HOLE_DELIMITERS: &[&str] = &[
    "interpolation_identifier_start",
    "interpolation_expression_start",
    "interpolation_expression_end",
];

/// String-formatting calls whose receiver (or, through `String`, first
/// argument) is the text, made dynamic by the rest.
const FORMAT_METHODS: &[&str] = &["format", "formatted", "replace", "concat"];

/// Calls that return their receiver's text unchanged, as far as SQL goes.
const SAME_TEXT_METHODS: &[&str] = &[
    "trim",
    "strip",
    "stripIndent",
    "stripMargin",
    "trimIndent",
    "trimMargin",
    "intern",
    "toString",
];

/// Calls that build text at run time out of their arguments.
const BUILD_METHODS: &[&str] = &["join", "valueOf", "joinToString", "mkString"];

/// A Java/Kotlin/Groovy string literal or text block, holes read as `?`.
fn string_literal(cx: &Cx, n: Node, site: usize) -> Built {
    let mut out = String::new();
    let mut holes = false;
    let mut param = false;
    let mut at = n.start_byte();
    let mut c = n.walk();
    for ch in n.named_children(&mut c) {
        let k = ch.kind();
        if HOLE_KINDS.contains(&k) {
            out.push_str(&String::from_utf8_lossy(&cx.src[at..ch.start_byte()]));
            out.push(HOLE);
            holes = true;
            param |= cx.names_param(ch, site);
            at = ch.end_byte();
        } else if HOLE_DELIMITERS.contains(&k) {
            out.push_str(&String::from_utf8_lossy(&cx.src[at..ch.start_byte()]));
            at = ch.end_byte();
        }
    }
    out.push_str(&String::from_utf8_lossy(&cx.src[at..n.end_byte()]));
    Built {
        text: strip_quotes(&out),
        holes,
        param,
        call_result: false,
    }
}

/// Whether a written member name reads as a constant (`Q.FIND_ALL`).
fn constant_name(name: &str) -> bool {
    name.chars().any(|c| c.is_ascii_uppercase())
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A constant's text, unknown but fixed: neither literal nor dynamic.
fn constant() -> Built {
    Built {
        text: HOLE.to_string(),
        holes: false,
        param: false,
        call_result: false,
    }
}

/// The member a member access names: `a.B` → `B`.
fn member_of<'s>(n: Node, src: &'s [u8]) -> &'s str {
    let t = text(n, src).trim();
    t.rsplit('.').next().unwrap_or(t).trim()
}

/// `(receiver, method, arguments)` of a JVM method call.
fn method_call(n: Node) -> Option<(Option<Node>, Node, Option<Node>)> {
    let args = crate::plugins::registrar::arguments_of(n);
    match n.kind() {
        // Groovy: `function` is the member access; Java: `object`/`name`.
        "method_invocation" => {
            if let Some(f) = n.child_by_field_name("function") {
                return match f.kind() {
                    "field_access" => Some((
                        f.child_by_field_name("object"),
                        f.child_by_field_name("field")?,
                        args,
                    )),
                    _ => Some((None, f, args)),
                };
            }
            Some((
                n.child_by_field_name("object"),
                n.child_by_field_name("name")?,
                args,
            ))
        }
        "call_expression" => {
            let f = n
                .child_by_field_name("function")
                .or_else(|| n.named_child(0))?;
            match f.kind() {
                // Scala.
                "field_expression" => Some((
                    f.child_by_field_name("value"),
                    f.child_by_field_name("field")?,
                    args,
                )),
                // Kotlin.
                "navigation_expression" => {
                    let suffix = last_named(f)?;
                    let name = last_named(suffix)?;
                    Some((f.named_child(0), name, args))
                }
                _ => Some((None, f, args)),
            }
        }
        _ => None,
    }
}

/// The last named child.
fn last_named(n: Node) -> Option<Node> {
    n.named_child((n.named_child_count() as u32).checked_sub(1)?)
}

/// The first argument of an argument list.
fn first_arg(args: Option<Node>) -> Option<Node> {
    let a = args?;
    let mut c = a.walk();
    let first = a
        .named_children(&mut c)
        .find(|x| !x.kind().contains("comment"));
    first.map(unwrap)
}

/// What a JVM node evaluates to, when [`Cx::eval`] does not know its kind.
pub(super) fn eval(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    match n.kind() {
        "string_literal" | "text_block" | "multiline_string_literal" => {
            Some(string_literal(cx, n, site))
        }
        // Scala `s"…"`, `f"…"`, `raw"…"`: holes are text. A SQL
        // interpolator (`sql"…"`) is a query, not text.
        "interpolated_string_expression" => {
            let interp = n.child_by_field_name("interpolator")?;
            if !matches!(text(interp, cx.src), "s" | "f" | "raw") {
                return None;
            }
            let s = template_of(n)?;
            Some(cx.string_node(s, site))
        }
        // Kotlin `a + b`, Scala `a + b`, Groovy `a + b` (no operator field).
        "additive_expression" | "infix_expression" | "binary_expression" => {
            let left = n.child_by_field_name("left").or_else(|| n.named_child(0))?;
            let right = n.child_by_field_name("right").or_else(|| last_named(n))?;
            if left.id() == right.id() {
                return None;
            }
            let op = n
                .child_by_field_name("operator")
                .map(|o| text(o, cx.src))
                .or_else(|| {
                    let mut c = n.walk();
                    n.children(&mut c)
                        .find(|ch| !ch.is_named())
                        .map(|o| text(o, cx.src))
                })
                .unwrap_or("");
            if op.trim() != "+" {
                return None;
            }
            let l = cx.eval(left, site, depth);
            let r = cx.eval(right, site, depth);
            if l.is_none() && r.is_none() {
                return None;
            }
            let hole = |x: Node| Built::hole(cx.names_param(x, site));
            Some(
                l.unwrap_or_else(|| hole(left))
                    .join(r.unwrap_or_else(|| hole(right))),
            )
        }
        // A member read: a constant (`Sql.FIND`) is fixed text, anything
        // else run-time text. Scala `"…".stripMargin`.
        "field_access" | "navigation_expression" | "field_expression" => {
            let member = member_of(n, cx.src);
            if member == "stripMargin" || member == "trimIndent" {
                let inner = n
                    .child_by_field_name("value")
                    .or_else(|| n.named_child(0))?;
                return cx.eval(inner, site, depth);
            }
            if constant_name(member) {
                return Some(constant());
            }
            Some(Built::hole(false))
        }
        // MyBatis `@Select({"SELECT …", "FROM …"})`, Kotlin `["…", "…"]`.
        "element_value_array_initializer"
        | "collection_literal"
        | "array_initializer" => {
            let mut c = n.walk();
            let mut out: Option<Built> = None;
            for e in n.named_children(&mut c) {
                let b = cx.eval(e, site, depth)?;
                out = Some(match out {
                    None => b,
                    Some(o) => o
                        .join(Built {
                            text: "\n".into(),
                            ..Default::default()
                        })
                        .join(b),
                });
            }
            out
        }
        "method_invocation" => eval_call(cx, n, site, depth),
        _ => None,
    }
}

/// A JVM method call that builds text: `String.format("…", x)`,
/// `"…".formatted(x)`, `"""…""".trimIndent()`, `sb.toString()`.
pub(super) fn eval_call(cx: &Cx, n: Node, site: usize, depth: u8) -> Option<Built> {
    let (object, member, args) = method_call(n)?;
    let name = text(member, cx.src).trim();
    let args_param = args.is_some_and(|a| cx.names_param(a, site));
    if FORMAT_METHODS.contains(&name) {
        let target = match object {
            Some(o) if text(o, cx.src).trim() == "String" => first_arg(args)?,
            Some(o) => o,
            None => return None,
        };
        let mut b = cx.eval(target, site, depth)?;
        b.holes = true;
        b.param |= args_param;
        return Some(b);
    }
    if SAME_TEXT_METHODS.contains(&name) {
        let o = object?;
        return match cx.eval(o, site, depth) {
            Some(b) => Some(b),
            // `sb.toString()`: text built elsewhere.
            None if name == "toString" => Some(Built::hole(cx.names_param(o, site))),
            None => None,
        };
    }
    if BUILD_METHODS.contains(&name) {
        return Some(Built::hole(args_param));
    }
    None
}

/// An assignment of one of the JVM kinds: `(name node, value, is +=)`.
pub(super) fn assignment<'t>(
    x: Node<'t>,
    src: &[u8],
) -> Option<(Node<'t>, Node<'t>, bool)> {
    match x.kind() {
        // Kotlin `val q = …`.
        "property_declaration" => {
            let mut c = x.walk();
            let kids: Vec<Node> = x.named_children(&mut c).collect();
            let decl = kids.iter().find(|k| k.kind() == "variable_declaration")?;
            let name = decl.named_child(0)?;
            let value = *kids.last()?;
            if value.id() == decl.id() || value.kind() == "property_delegate" {
                return None;
            }
            Some((name, value, false))
        }
        // Kotlin `q = …`, `q += …`.
        "assignment" => {
            let target = x.named_child(0)?;
            let target = if target.kind() == "directly_assignable_expression" {
                target.named_child(0)?
            } else {
                target
            };
            let value = last_named(x)?;
            Some((target, value, operator(x, src) == "+="))
        }
        // Scala `val q = …`.
        "val_definition" | "var_definition" => Some((
            x.child_by_field_name("pattern")?,
            x.child_by_field_name("value")?,
            false,
        )),
        // Java/Groovy `q = …`, `q += …`.
        "assignment_expression" => Some((
            x.child_by_field_name("left")?,
            x.child_by_field_name("right")?,
            operator(x, src) == "+=",
        )),
        _ => None,
    }
}

/// The operator token of an assignment.
fn operator<'s>(x: Node, src: &'s [u8]) -> &'s str {
    if let Some(o) = x.child_by_field_name("operator") {
        return text(o, src).trim();
    }
    let mut c = x.walk();
    x.children(&mut c)
        .find(|ch| !ch.is_named())
        .map_or("", |o| text(o, src).trim())
}

/// A JVM call written without parentheses: Groovy's command expression
/// (`sql.execute "…"`, a `command_chain` whose `receiver` is the callee
/// and whose `argument`s are the arguments) and Scala's alphanumeric
/// infix call (`st execute "…"`, an `infix_expression` whose operator is
/// a name). Kotlin calls a function infix only when it is declared
/// `infix`, which no JVM SQL API is; Java has no such form.
pub(super) fn is_command(lang: &str, node: Node) -> bool {
    match (lang, node.kind()) {
        ("groovy", "command_chain") => node.child_by_field_name("receiver").is_some(),
        ("scala", "infix_expression") => scala_infix_name(node).is_some(),
        _ => false,
    }
}

/// The name operator of a Scala infix call (`st execute "…"`: `execute`);
/// `None` for a symbolic operator (`a + b`).
fn scala_infix_name(node: Node) -> Option<Node> {
    if node.kind() != "infix_expression" {
        return None;
    }
    node.child_by_field_name("operator")
        .filter(|o| o.kind() == "identifier")
        .filter(|_| node.child_by_field_name("left").is_some())
}

/// The arguments of a paren-less call ([`is_command`]): a Groovy command's
/// `argument`s, or a Scala infix call's right operand (a tuple's
/// elements, `st m (a, b)`).
pub(super) fn command_args<'t>(
    lang: &str,
    node: Node<'t>,
    src: &[u8],
) -> Option<Vec<(Option<String>, Node<'t>)>> {
    if !is_command(lang, node) {
        return None;
    }
    let mut c = node.walk();
    let args: Vec<Node> = if node.kind() == "command_chain" {
        node.children_by_field_name("argument", &mut c).collect()
    } else {
        let right = node.child_by_field_name("right")?;
        if right.kind() == "tuple_expression" {
            right.named_children(&mut c).collect()
        } else {
            vec![right]
        }
    };
    Some(
        args.into_iter()
            .filter(|a| !a.kind().contains("comment"))
            .map(|a| split_keyed(a, src))
            .collect(),
    )
}

/// The arguments of a JVM call, written with parentheses or not.
pub(super) fn call_args<'t>(
    lang: &str,
    node: Node<'t>,
    src: &[u8],
) -> Vec<(Option<String>, Node<'t>)> {
    command_args(lang, node, src).unwrap_or_else(|| args_of(node, src))
}

/// Where Groovy records a member call: its method's name (`sql.execute`,
/// `execute`), the `site_byte` of the plugin's reference
/// (`plugins::groovy`'s `push_call`), so the `--externals` pass finds the
/// labelled call at the bucket site it reads. A call through no member
/// access is recorded where it starts.
pub(super) fn groovy_site<'t>(lang: &str, node: Node<'t>) -> Option<Node<'t>> {
    if lang != "groovy" {
        return None;
    }
    let callee = match node.kind() {
        "command_chain" => node.child_by_field_name("receiver")?,
        "method_invocation" => node.child_by_field_name("function")?,
        _ => return None,
    };
    if !matches!(
        callee.kind(),
        "field_access"
            | "safe_navigation_expression"
            | "safe_chain_dot_expression"
            | "spread_dot_expression"
    ) {
        return None;
    }
    callee
        .child_by_field_name("field")
        .or_else(|| callee.child_by_field_name("property"))
}

/// Java's `x.m(…)`: the grammar's callee field is the bare name, so the
/// receiver is read from `object`. A Scala infix call (`st execute "…"`)
/// is `execute` through `st`.
pub(super) fn callee_parts<'s>(node: Node, src: &'s [u8]) -> Option<(&'s str, &'s str)> {
    if let Some(op) = scala_infix_name(node) {
        let left = node.child_by_field_name("left")?;
        return Some((text(op, src).trim(), text(left, src).trim()));
    }
    if node.kind() != "method_invocation"
        || node.child_by_field_name("function").is_some()
    {
        return None;
    }
    let name = text(node.child_by_field_name("name")?, src).trim();
    let recv = node
        .child_by_field_name("object")
        .map_or("", |o| text(o, src).trim());
    Some((name, recv))
}

/// A Scala interpolator call (`sql"…"`): its name.
pub(super) fn interpolator<'s>(node: Node, src: &'s [u8]) -> Option<&'s str> {
    if node.kind() != "interpolated_string_expression" {
        return None;
    }
    Some(text(node.child_by_field_name("interpolator")?, src).trim())
}

/// The template of a Scala interpolator call.
pub(super) fn template_of(node: Node) -> Option<Node> {
    if node.kind() != "interpolated_string_expression" {
        return None;
    }
    let mut c = node.walk();
    node.named_children(&mut c)
        .find(|k| k.kind() == "interpolated_string")
}

/// Slick's `#$x` splices a value into the text instead of binding it.
pub(super) fn spliced(template: Node, src: &[u8]) -> bool {
    if template.kind() != "interpolated_string" {
        return false;
    }
    let mut c = template.walk();
    template.named_children(&mut c).any(|h| {
        h.kind() == "interpolation"
            && h.start_byte() > 0
            && src[h.start_byte() - 1] == b'#'
    })
}

/// `groovy.sql.Sql` turns a GString's holes into bound parameters: a call
/// handed a GString literal is not dynamic.
/// A JVM member row called through a class name (`Book.executeQuery(…)`,
/// a GORM or Hibernate static taking HQL) is not the library's instance
/// method: every JVM row's member calls go through an object.
pub(super) fn static_receiver(api: &SqlTextApi, call: &SqlCall, receiver: &str) -> bool {
    let mut cs = receiver.chars();
    call.shape == SqlShape::Member
        && api.languages.iter().all(|l| JVM.contains(l))
        && cs.next().is_some_and(|c| c.is_ascii_uppercase())
        && receiver
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && receiver.chars().any(|c| c.is_ascii_lowercase())
}

pub(super) fn gstring_binds(
    api: &SqlTextApi,
    lang: &str,
    node: Node,
    src: &[u8],
) -> bool {
    if api.library != "groovy.sql" {
        return false;
    }
    call_args(lang, node, src)
        .first()
        .is_some_and(|(k, v)| k.is_none() && unwrap(*v).kind() == "string_literal")
}

/// The label an annotation on a declaration carries, if a row names it.
pub(super) fn annotation_site(
    cx: &Cx,
    node: Node,
    apis: &[&'static SqlTextApi],
) -> Option<Site> {
    if !is_annotation(node) {
        return None;
    }
    let name = annotation_name(node, cx.src)?;
    for api in apis {
        for call in api
            .calls
            .iter()
            .filter(|c| c.shape == SqlShape::Annotation && c.callee == name)
        {
            if let Some(mut r) = read_annotation(cx, node, api.library, call) {
                r.dynamic = false;
                r.param = false;
                return Some(Site::new(
                    node,
                    api.library,
                    call.callee.to_string(),
                    r,
                    call.group,
                ));
            }
        }
    }
    None
}

fn read_annotation(
    cx: &Cx,
    node: Node,
    library: &str,
    call: &cgg_core::stdlib::SqlCall,
) -> Option<Reading> {
    match call.text {
        SqlText::Arg {
            keywords,
            fields: require,
            ..
        } => {
            let args = args_of(node, cx.src);
            for flag in require {
                let on = args.iter().any(|(k, v)| {
                    k.as_deref() == Some(*flag)
                        && text(unwrap(*v), cx.src).trim() == "true"
                });
                if !on {
                    return None;
                }
            }
            let v = args
                .iter()
                .find(|(k, _)| k.as_deref().is_some_and(|k| keywords.contains(&k)))
                .or_else(|| args.iter().find(|(k, _)| k.is_none()))
                .map(|(_, v)| *v)?;
            let b = cx.eval(v, node.start_byte(), 0)?;
            if b.literal_head() {
                let sql = b.sql();
                if !starts_with_statement(&sql) {
                    return None;
                }
                let r = crate::plugins::sql::read_text(&sql);
                Some(Reading::text(r, false, false))
            } else if !b.holes && !b.text.is_empty() {
                // A constant named, not written (`@Select(Sql.FIND)`).
                Some(Reading::statement(vec![], vec![], false, false))
            } else {
                None
            }
        }
        SqlText::Procedure { .. } => {
            read_call(cx, node, library, call, false, None).map(|mut r| {
                r.dynamic = false;
                r.param = false;
                r
            })
        }
        _ => None,
    }
}

/// Whether `name` is a parameter of a Java method, constructor or lambda
/// holding byte `site` (Java has no locals table; Java forbids a local
/// shadowing a parameter).
pub(super) fn declared_param(root: Node, name: &str, site: usize, src: &[u8]) -> bool {
    let Some(mut n) = root.descendant_for_byte_range(site, site) else {
        return false;
    };
    loop {
        if matches!(
            n.kind(),
            "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "lambda_expression"
        ) && let Some(ps) = n.child_by_field_name("parameters")
        {
            if ps.kind() == "identifier" {
                if text(ps, src) == name {
                    return true;
                }
            } else {
                let mut c = ps.walk();
                for p in ps.named_children(&mut c) {
                    let id = match p.kind() {
                        "identifier" => Some(p),
                        "formal_parameter" | "spread_parameter" => {
                            p.child_by_field_name("name").or_else(|| last_named(p))
                        }
                        _ => None,
                    };
                    if id.is_some_and(|i| {
                        text(i, src).trim_start_matches("...").trim() == name
                    }) {
                        return true;
                    }
                }
            }
        }
        match n.parent() {
            Some(p) => n = p,
            None => return false,
        }
    }
}

/// Declared types whose values can be SQL text (or say nothing).
const TEXT_TYPES: &[&str] = &[
    "String",
    "CharSequence",
    "StringBuilder",
    "StringBuffer",
    "GString",
    "Object",
    "Any",
    "var",
    "def",
    "val",
];

/// Declaration nodes [`decl_type`] reads, in every JVM grammar.
const DECL_KINDS: &[&str] = &[
    "formal_parameter",
    "spread_parameter",
    "local_variable_declaration",
    "field_declaration",
    "parameter",
    "class_parameter",
    "variable_declaration",
    "val_definition",
    "var_definition",
];

/// The type written on `d` when it declares `name` (`PreparedStatement
/// ps`, `psc: PreparedStatementCreator`).
fn decl_type<'s>(d: Node, name: &str, src: &'s [u8]) -> Option<&'s str> {
    let ty = d.child_by_field_name("type").or_else(|| {
        let mut c = d.walk();
        d.named_children(&mut c).find(|x| {
            matches!(
                x.kind(),
                "user_type" | "nullable_type" | "type_identifier" | "generic_type"
            )
        })
    })?;
    let named = |n: Node| text(n, src).trim() == name;
    let declares = match d
        .child_by_field_name("name")
        .or_else(|| d.child_by_field_name("pattern"))
    {
        Some(n) => named(n),
        None => {
            let mut c = d.walk();
            d.named_children(&mut c).any(|x| match x.kind() {
                "simple_identifier" | "identifier" => named(x),
                "variable_declarator" => x.child_by_field_name("name").is_some_and(named),
                _ => false,
            })
        }
    };
    declares.then(|| text(ty, src))
}

/// Whether `name` at `site` is declared with a type that holds no SQL
/// text: a `PreparedStatementCreator psc` handed to `jdbcTemplate.query`
/// is a callback, not computed SQL.
pub(super) fn typed_not_text(root: Node, name: &str, site: usize, src: &[u8]) -> bool {
    let Some(mut n) = root.descendant_for_byte_range(site, site) else {
        return false;
    };
    // The outermost function holding the site, then its class body.
    let mut func = None;
    let mut body = None;
    loop {
        match n.kind() {
            "method_declaration"
            | "constructor_declaration"
            | "function_declaration"
            | "function_definition"
            | "secondary_constructor" => func = Some(n),
            "class_body" | "template_body" | "enum_body" if body.is_none() => {
                body = Some(n)
            }
            _ => {}
        }
        if body.is_some() {
            break;
        }
        match n.parent() {
            Some(p) => n = p,
            None => break,
        }
    }
    let mut found: Option<(usize, &str)> = None;
    if let Some(f) = func {
        let mut stack = vec![f];
        let mut seen = 0;
        while let Some(x) = stack.pop() {
            seen += 1;
            if seen > 20_000 || x.start_byte() >= site {
                continue;
            }
            if DECL_KINDS.contains(&x.kind())
                && let Some(t) = decl_type(x, name, src)
                && found.is_none_or(|(s, _)| s < x.start_byte())
            {
                found = Some((x.start_byte(), t));
            }
            let mut c = x.walk();
            stack.extend(x.named_children(&mut c));
        }
    }
    if found.is_none()
        && let Some(b) = body
    {
        let mut c = b.walk();
        for m in b.named_children(&mut c) {
            let d = if m.kind() == "property_declaration" {
                let mut cc = m.walk();
                m.named_children(&mut cc)
                    .find(|x| x.kind() == "variable_declaration")
            } else {
                Some(m)
            };
            if let Some(d) = d.filter(|d| DECL_KINDS.contains(&d.kind()))
                && let Some(t) = decl_type(d, name, src)
            {
                found = Some((d.start_byte(), t));
            }
        }
    }
    let Some((_, ty)) = found else {
        return false;
    };
    let ty = ty.split(['<', '[']).next().unwrap_or(ty);
    let ty = ty.trim().trim_end_matches(['?', '!']);
    let ty = ty.rsplit('.').next().unwrap_or(ty);
    !TEXT_TYPES.contains(&ty)
}
