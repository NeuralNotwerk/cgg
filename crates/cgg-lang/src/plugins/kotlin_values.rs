//! Kotlin values and expressions, for `cgg_resolve::kotlin_types`
//! ([`cgg_core::kotlin`]).

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use cgg_core::kotlin::{KtArg, KtCall, KtExpr, KtLambda, KtValue, KtValueKind};
use tree_sitter::Node;

/// How deep an expression is read: a chain of calls nests one level a call,
/// an argument's own chain is cut much shorter.
const DEPTH: u32 = 40;
const ARG_DEPTH: u32 = 4;

fn text<'s>(n: Node, src: &'s [u8]) -> &'s str {
    n.utf8_text(src).unwrap_or("")
}

fn child_of_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    n.children(&mut n.walk()).find(|c| c.kind() == kind)
}

/// Reads the expressions of one file, each link of a chain once: the calls
/// of `a.b().c().d()` hold parts of one expression.
pub(super) struct Reader<'s> {
    src: &'s [u8],
    /// Calls and member reads already read in full, by node.
    links: RefCell<HashMap<usize, KtExpr>>,
}

impl<'s> Reader<'s> {
    pub(super) fn new(src: &'s [u8]) -> Self {
        Reader {
            src,
            links: RefCell::default(),
        }
    }
}

/// `n` as an expression.
pub(super) fn expr(n: Node, r: &Reader) -> KtExpr {
    read(n, r, DEPTH)
}

fn read(n: Node, r: &Reader, depth: u32) -> KtExpr {
    if depth <= ARG_DEPTH
        || !matches!(n.kind(), "call_expression" | "navigation_expression")
    {
        return read_node(n, r, depth);
    }
    if let Some(e) = r.links.borrow().get(&n.id()) {
        return e.clone();
    }
    let e = read_node(n, r, depth);
    r.links.borrow_mut().insert(n.id(), e.clone());
    e
}

fn read_node(n: Node, r: &Reader, depth: u32) -> KtExpr {
    let Some(depth) = depth.checked_sub(1) else {
        return KtExpr::Unknown;
    };
    let first = || n.named_child(0);
    let sub = |c: Option<Node>| c.map_or(KtExpr::Unknown, |c| read(c, r, depth));
    match n.kind() {
        "simple_identifier" => KtExpr::Name(text(n, r.src).to_string()),
        "parenthesized_expression" => sub(first()),
        "this_expression" => KtExpr::This(
            child_of_kind(n, "type_identifier")
                .map(|l| text(l, r.src).to_string())
                .unwrap_or_default(),
        ),
        "as_expression" => first()
            .and_then(|v| v.next_named_sibling())
            .map_or(KtExpr::Unknown, |t| KtExpr::Typed(one_line(text(t, r.src)))),
        "string_literal" | "line_string_literal" | "multi_line_string_literal" => {
            KtExpr::Typed("String".into())
        }
        "real_literal" => {
            let float = text(n, r.src).ends_with(['f', 'F']);
            KtExpr::Typed(if float { "Float" } else { "Double" }.into())
        }
        "equality_expression"
        | "comparison_expression"
        | "conjunction_expression"
        | "disjunction_expression"
        | "check_expression" => KtExpr::Typed("Boolean".into()),
        "lambda_literal" | "annotated_lambda" | "anonymous_function" => KtExpr::Lambda,
        // `Foo::class` is no function.
        "callable_reference" => match child_of_kind(n, "class") {
            Some(_) => KtExpr::Unknown,
            None => KtExpr::Lambda,
        },
        "navigation_expression" => {
            let (Some(base), Some(suffix)) =
                (first(), child_of_kind(n, "navigation_suffix"))
            else {
                return KtExpr::Unknown;
            };
            if child_of_kind(suffix, "::").is_some() {
                return match child_of_kind(suffix, "class") {
                    Some(_) => KtExpr::Unknown,
                    None => KtExpr::Lambda,
                };
            }
            match child_of_kind(suffix, "simple_identifier") {
                Some(name) => KtExpr::Member(
                    Arc::new(read(base, r, depth)),
                    text(name, r.src).to_string(),
                ),
                None => KtExpr::Unknown,
            }
        }
        "call_expression" => match call(n, r, depth) {
            Some(c) => KtExpr::Call(Arc::new(c)),
            None => KtExpr::Unknown,
        },
        "postfix_expression" | "prefix_expression" => {
            // `f!!`, `label@ { … }`, `-x`, `x++`.
            if child_of_kind(n, "label").is_some() {
                return sub(n.named_child(1));
            }
            let Some(op) = n.children(&mut n.walk()).find(|c| !c.is_named()) else {
                return KtExpr::Unknown;
            };
            let name = match text(op, r.src) {
                "!!" => return sub(first()),
                "!" => "not",
                "-" => "unaryMinus",
                "+" => "unaryPlus",
                "++" | "--" => return sub(first()),
                _ => return KtExpr::Unknown,
            };
            operator(name, first(), &[], r, depth)
        }
        "additive_expression" | "multiplicative_expression" | "range_expression" => {
            let Some(op) = n.children(&mut n.walk()).find(|c| !c.is_named()) else {
                return KtExpr::Unknown;
            };
            let name = match text(op, r.src) {
                "+" => "plus",
                "-" => "minus",
                "*" => "times",
                "/" => "div",
                "%" => "rem",
                ".." => "rangeTo",
                "..<" => "rangeUntil",
                _ => return KtExpr::Unknown,
            };
            operator(
                name,
                first(),
                &op.next_named_sibling().into_iter().collect::<Vec<_>>(),
                r,
                depth,
            )
        }
        "infix_expression" => {
            let (Some(f), Some(rhs)) = (n.named_child(1), n.named_child(2)) else {
                return KtExpr::Unknown;
            };
            if f.kind() != "simple_identifier" {
                return KtExpr::Unknown;
            }
            operator(text(f, r.src), first(), &[rhs], r, depth)
        }
        "indexing_expression" => {
            let Some(suffix) = child_of_kind(n, "indexing_suffix") else {
                return KtExpr::Unknown;
            };
            let args: Vec<Node> = suffix.named_children(&mut suffix.walk()).collect();
            operator("get", first(), &args, r, depth)
        }
        "elvis_expression" => KtExpr::OneOf(
            [first(), n.named_child(1)]
                .into_iter()
                .flatten()
                // `x ?: return` is `x`.
                .filter(|c| c.kind() != "jump_expression")
                .map(|c| read(c, r, depth))
                .collect(),
        ),
        "if_expression" if child_of_kind(n, "else").is_some() => KtExpr::OneOf(
            n.children(&mut n.walk())
                .filter(|c| c.kind() == "control_structure_body")
                .filter_map(last_expression)
                .filter(|c| c.kind() != "jump_expression")
                .map(|c| read(c, r, depth))
                .collect(),
        ),
        _ => match super::kotlin::literal_type(n, r.src) {
            Some(t) => KtExpr::Typed(t.to_string()),
            None => KtExpr::Unknown,
        },
    }
}

/// The value of a block or a body: its last expression.
fn last_expression(body: Node<'_>) -> Option<Node<'_>> {
    let mut cur = body;
    while matches!(
        cur.kind(),
        "control_structure_body" | "statements" | "lambda_literal" | "annotated_lambda"
    ) {
        let mut c = cur.walk();
        let last = cur
            .named_children(&mut c)
            .filter(|c| !c.kind().ends_with("comment"))
            .last()?;
        cur = last;
    }
    Some(cur)
}

fn operator(
    name: &str,
    recv: Option<Node>,
    args: &[Node],
    r: &Reader,
    depth: u32,
) -> KtExpr {
    let Some(recv) = recv else {
        return KtExpr::Unknown;
    };
    KtExpr::Call(Arc::new(KtCall {
        callee: KtExpr::Member(Arc::new(read(recv, r, depth)), name.to_string()),
        args: args
            .iter()
            .map(|a| KtArg {
                label: String::new(),
                value: read(*a, r, depth.min(ARG_DEPTH)),
            })
            .collect(),
        open: false,
    }))
}

fn call(n: Node, r: &Reader, depth: u32) -> Option<KtCall> {
    let callee = n.child(0)?;
    if !matches!(callee.kind(), "simple_identifier" | "navigation_expression") {
        return None;
    }
    let (args, open) = arguments(n, r, depth.min(ARG_DEPTH));
    Some(KtCall {
        callee: read(callee, r, depth),
        args,
        open,
    })
}

/// A call's arguments, and whether it writes type arguments or a spread.
fn arguments(call: Node, r: &Reader, depth: u32) -> (Vec<KtArg>, bool) {
    let mut out = Vec::new();
    let mut open = false;
    for_each_argument(call, &mut |a| match a.kind() {
        "type_arguments" => open = true,
        "annotated_lambda" => out.push(KtArg {
            label: String::new(),
            value: KtExpr::Lambda,
        }),
        _ => {
            let (label, value) = labelled(a, r.src);
            open |= value.is_some_and(|v| v.kind() == "spread_expression");
            out.push(KtArg {
                label,
                value: value.map_or(KtExpr::Unknown, |v| read(v, r, depth)),
            });
        }
    });
    (out, open)
}

/// The value arguments, trailing lambdas and type arguments of `call`.
fn for_each_argument<'t>(call: Node<'t>, f: &mut dyn FnMut(Node<'t>)) {
    let mut c = call.walk();
    for suffix in call
        .named_children(&mut c)
        .filter(|s| s.kind() == "call_suffix")
    {
        let mut c = suffix.walk();
        for part in suffix.named_children(&mut c) {
            match part.kind() {
                "value_arguments" => {
                    let mut c = part.walk();
                    part.named_children(&mut c)
                        .filter(|a| a.kind() == "value_argument")
                        .for_each(&mut *f);
                }
                "annotated_lambda" | "type_arguments" => f(part),
                _ => {}
            }
        }
    }
}

/// The parameter an argument names, and its value.
fn labelled<'t>(arg: Node<'t>, src: &[u8]) -> (String, Option<Node<'t>>) {
    match child_of_kind(arg, "=") {
        Some(_) => (
            arg.named_child(0)
                .map(|n| text(n, src).to_string())
                .unwrap_or_default(),
            arg.named_child(1),
        ),
        None => (String::new(), arg.named_child(0)),
    }
}

/// The value the check or cast `node` narrows.
pub(super) fn narrowed(node: Node, r: &Reader) -> Option<KtExpr> {
    let on = match node.kind() {
        "check_expression" | "as_expression" => node.named_child(0)?,
        "type_test" => {
            let when = std::iter::successors(node.parent(), |n| n.parent())
                .take(4)
                .find(|n| n.kind() == "when_expression")?;
            let subject = child_of_kind(when, "when_subject")?;
            match child_of_kind(subject, "variable_declaration") {
                Some(v) => child_of_kind(v, "simple_identifier")?,
                None => subject.named_child(0)?,
            }
        }
        _ => return None,
    };
    let e = expr(on, r);
    matches!(e, KtExpr::Name(_) | KtExpr::Member(..) | KtExpr::This(_)).then_some(e)
}

/// The site data of a call: its receiver and arguments.
pub(super) fn site(call: Node, r: &Reader) -> Option<Box<cgg_core::kotlin::KtSite>> {
    let (receiver, args) = match expr(call, r) {
        KtExpr::Call(c) => {
            let receiver = match &c.callee {
                KtExpr::Member(base, _) => KtExpr::clone(base),
                _ => KtExpr::Unknown,
            };
            (receiver, c.args.clone())
        }
        _ => (KtExpr::Unknown, arguments(call, r, ARG_DEPTH).0),
    };
    if receiver == KtExpr::Unknown && args.is_empty() {
        return None;
    }
    Some(Box::new(cgg_core::kotlin::KtSite {
        receiver,
        args,
        ..Default::default()
    }))
}

/// The lambdas `node`, a call, passes.
pub(super) fn lambdas(node: Node, r: &Reader, out: &mut Vec<KtLambda>) {
    let KtExpr::Call(call) = expr(node, r) else {
        return;
    };
    if call.args.iter().all(|a| a.value != KtExpr::Lambda) {
        return;
    }
    let mut found: Vec<(Node, u32, bool)> = Vec::new();
    let mut slot = 0;
    for_each_argument(node, &mut |a| {
        let (value, trailing) = match a.kind() {
            "type_arguments" => return,
            "annotated_lambda" => (child_of_kind(a, "lambda_literal"), true),
            _ => {
                let value = labelled(a, r.src).1.map(|v| match v.kind() {
                    "prefix_expression" => v.named_child(1).unwrap_or(v),
                    "annotated_lambda" => child_of_kind(v, "lambda_literal").unwrap_or(v),
                    _ => v,
                });
                (value.filter(|v| v.kind() == "lambda_literal"), false)
            }
        };
        if let Some(l) = value {
            found.push((l, slot, trailing));
        }
        slot += 1;
    });
    for (l, slot, trailing) in found {
        out.push(KtLambda {
            start: l.start_byte() as u32,
            end: l.end_byte() as u32,
            call: call.clone(),
            slot,
            trailing,
        });
    }
}

/// A type as written on one line; empty for none.
fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The type written after the `:` of a declaration.
fn written_type(decl: Node, src: &[u8]) -> String {
    let mut c = decl.walk();
    decl.children(&mut c)
        .skip_while(|c| c.kind() != ":")
        .skip(1)
        .find(|c| {
            matches!(
                c.kind(),
                "user_type"
                    | "nullable_type"
                    | "function_type"
                    | "parenthesized_type"
                    | "not_nullable_type"
            )
        })
        .map(|t| one_line(text(t, src)))
        .unwrap_or_default()
}

/// The values `node` declares; `owner` is the path of the scope it is in.
pub(super) fn values(node: Node, r: &Reader, owner: &str, out: &mut Vec<KtValue>) {
    let (start, end) = (node.start_byte() as u32, node.end_byte() as u32);
    let name_of = |n: Node| {
        child_of_kind(n, "simple_identifier")
            .map(|n| text(n, r.src).to_string())
            .filter(|n| !n.is_empty())
    };
    let value = |name: String, kind, ty: String| KtValue {
        name,
        kind,
        start,
        end,
        ty,
        ..Default::default()
    };
    let private = |n: Node| super::kotlin::kotlin_vis(n, r.src) == cgg_core::Vis::Private;
    match node.kind() {
        "parameter" | "when_subject" => {
            let decl = child_of_kind(node, "variable_declaration").unwrap_or(node);
            let Some(name) = name_of(decl) else { return };
            // `when (x)` binds nothing.
            if node.kind() == "when_subject" && decl == node {
                return;
            }
            let init = child_of_kind(node, "=")
                .filter(|_| node.kind() == "when_subject")
                .and_then(|e| e.next_named_sibling());
            out.push(KtValue {
                init: init.map_or(KtExpr::Unknown, |i| expr(i, r)),
                ..value(name, KtValueKind::Local, written_type(decl, r.src))
            });
        }
        "variable_declaration"
            if node.parent().is_some_and(|p| {
                matches!(p.kind(), "lambda_parameters" | "for_statement")
            }) =>
        {
            if let Some(name) = name_of(node) {
                out.push(value(name, KtValueKind::Local, written_type(node, r.src)));
            }
        }
        "catch_block" => {
            if let Some(name) = name_of(node) {
                out.push(value(name, KtValueKind::Catch, written_type(node, r.src)));
            }
        }
        "class_parameter" => {
            let Some(name) = name_of(node) else { return };
            let kind = match child_of_kind(node, "binding_pattern_kind") {
                Some(_) => KtValueKind::Property,
                None => KtValueKind::CtorParam,
            };
            out.push(KtValue {
                owner: owner.to_string(),
                private: private(node),
                ..value(name, kind, written_type(node, r.src))
            });
        }
        "enum_entry" => {
            if let Some(name) = name_of(node) {
                out.push(KtValue {
                    owner: owner.to_string(),
                    ..value(
                        name,
                        KtValueKind::Property,
                        owner.rsplit('.').next().unwrap_or(owner).to_string(),
                    )
                });
            }
        }
        "property_declaration" => {
            let Some(decl) = child_of_kind(node, "variable_declaration") else {
                return;
            };
            let Some(name) = name_of(decl) else { return };
            let kind = match node.parent().map(|p| p.kind()) {
                _ if child_of_kind(node, "receiver_type").is_some() => {
                    KtValueKind::Extension
                }
                Some("source_file") => KtValueKind::TopLevel,
                Some("class_body" | "enum_class_body") => KtValueKind::Property,
                _ => KtValueKind::Local,
            };
            let ty = written_type(decl, r.src);
            let init = if ty.is_empty() {
                initializer(node, r)
            } else {
                KtExpr::Unknown
            };
            out.push(KtValue {
                owner: owner.to_string(),
                private: private(node),
                init,
                ..value(name, kind, ty)
            });
        }
        _ => {}
    }
}

/// What a property is: its initializer, its getter's expression, or the
/// value of `by lazy { … }`.
fn initializer(node: Node, r: &Reader) -> KtExpr {
    if let Some(eq) = child_of_kind(node, "=") {
        return eq
            .next_named_sibling()
            .map_or(KtExpr::Unknown, |v| expr(v, r));
    }
    if let Some(call) = child_of_kind(node, "property_delegate")
        .and_then(|d| child_of_kind(d, "call_expression"))
    {
        let lazy = call.child(0).is_some_and(|c| text(c, r.src) == "lazy");
        let mut value = KtExpr::Unknown;
        if lazy {
            for_each_argument(call, &mut |a| {
                if a.kind() == "annotated_lambda"
                    && let Some(v) = last_expression(a)
                {
                    value = expr(v, r);
                }
            });
        }
        return value;
    }
    child_of_kind(node, "getter")
        .and_then(|g| child_of_kind(g, "function_body"))
        .map_or(KtExpr::Unknown, |b| body(b, r))
}

/// The expression a function body is, when it is one (`= e`).
pub(super) fn body(body: Node, r: &Reader) -> KtExpr {
    match body.child(0).filter(|c| c.kind() == "=") {
        Some(eq) => eq
            .next_named_sibling()
            .map_or(KtExpr::Unknown, |v| expr(v, r)),
        None => KtExpr::Unknown,
    }
}
