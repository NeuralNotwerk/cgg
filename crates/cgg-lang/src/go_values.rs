//! Go: the types and values a file writes, in [`GoFacts`].
//!
//! Go is statically typed, and what a local holds is written where it is
//! declared: `x := s.c.Copy()` is what `Copy` returns, `for _, it := range
//! s.items` an element of the field. This walk records each such value as
//! the path it is read by, and the written-out types those paths lead
//! through (results, slices, maps, anonymous structs);
//! `cgg_resolve::go_fields` follows them.

use std::cell::Cell;
use std::collections::HashMap;

use cgg_core::{
    GoExpr, GoFacts, GoGeneric, GoHanded, GoHead, GoReceiver, GoSlot, GoStep, GoType,
    GoValue, LocalBinding, ValueCopy,
};
use tree_sitter::{Node, Tree, TreeCursor};

/// Steps recorded of one value (a long fluent chain).
const MAX_STEPS: usize = 48;
/// Parts of one written-out type.
const MAX_PARTS: usize = 256;
/// Arguments recorded of one call, and calls within them.
const MAX_ARGS: usize = 6;
const ARG_DEPTH: u32 = 2;

/// What the file writes, and the locals that copy a value reached by names
/// alone (`x := s.db`), for `FileFacts::value_copies`. `handed`: also where
/// values go (`GoFacts::handed`).
pub fn collect(
    tree: &Tree,
    src: &[u8],
    locals: &[LocalBinding],
    handed: bool,
) -> (GoFacts, Vec<ValueCopy>) {
    let mut bindings: HashMap<&str, Vec<&LocalBinding>> = HashMap::new();
    for b in locals {
        bindings.entry(b.name.as_str()).or_default().push(b);
    }
    let mut w = Walker {
        src,
        bindings,
        named: Vec::new(),
        out: GoFacts::default(),
        copies: Vec::new(),
        inside: 0,
        outer: 0,
        args: Cell::new(0),
        handed,
        returns: Vec::new(),
    };
    w.walk(&mut tree.walk());
    (w.out, w.copies)
}

struct Walker<'a> {
    src: &'a [u8],
    bindings: HashMap<&'a str, Vec<&'a LocalBinding>>,
    /// The type parameters and the types declared in the functions around
    /// the node being walked, innermost last.
    named: Vec<(String, GoType)>,
    out: GoFacts,
    copies: Vec<ValueCopy>,
    /// How many functions hold the node being walked.
    inside: u32,
    /// Where its parent starts (`Node::parent` descends from the root).
    outer: u32,
    /// How many calls hold, as an argument, the value being read.
    args: Cell<u32>,
    /// Whether to record where values go, and the result types of the
    /// functions around the node being walked.
    handed: bool,
    returns: Vec<Vec<GoType>>,
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("").trim()
    }

    fn walk(&mut self, cursor: &mut TreeCursor) {
        let scope = self.named.len();
        let node = cursor.node();
        match node.kind() {
            "function_declaration" | "method_declaration" | "func_literal" => {
                self.function(node);
                if self.handed {
                    self.returns.push(self.result_types(node));
                }
                self.inside += 1;
                self.children(cursor);
                self.inside -= 1;
                if self.handed {
                    self.returns.pop();
                }
                self.named.truncate(scope);
                return;
            }
            "method_elem" | "method_spec" => self.results(node),
            "type_spec" | "type_alias" => {
                self.type_declaration(node, cursor);
                return;
            }
            "short_var_declaration" | "var_spec" => self.assigned(node),
            "range_clause" => self.range(node),
            "receive_statement" => self.received(node),
            "type_switch_statement" => self.type_switch(node),
            "call_expression" => self.receiver(node),
            _ => {}
        }
        if self.handed {
            self.hand(node);
        }
        self.children(cursor);
    }

    /// Records where the values written in `node` go.
    fn hand(&mut self, node: Node) {
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "call_expression" => {
                let (Some(f), Some(args)) = (field("function"), field("arguments"))
                else {
                    return;
                };
                let Some(f) = self.value(f) else {
                    return;
                };
                for (i, a) in named(args).into_iter().enumerate() {
                    self.give(GoSlot::Arg(f.clone(), i as u32), a);
                }
            }
            "type_conversion_expression" => {
                if let (Some(ty), Some(v)) = (field("type"), field("operand")) {
                    self.give_type(self.type_of(ty), v);
                }
            }
            "composite_literal" => {
                let (Some(ty), Some(body)) = (field("type"), field("body")) else {
                    return;
                };
                let ty = self.type_of(ty);
                if ty == GoType::Unknown {
                    return;
                }
                for e in named(body) {
                    let (key, value) = match e.kind() {
                        "keyed_element" => (e.named_child(0), e.named_child(1)),
                        _ => (None, Some(e)),
                    };
                    let Some(value) = value.and_then(|v| v.named_child(0)) else {
                        continue;
                    };
                    let step = match (&ty, key.and_then(|k| k.named_child(0))) {
                        (GoType::List(_) | GoType::Map(_), _) => GoStep::Index,
                        (_, Some(k)) if k.kind() == "identifier" => {
                            GoStep::Field(self.text(k).to_string())
                        }
                        _ => continue,
                    };
                    let place = GoExpr {
                        head: GoHead::Type(ty.clone()),
                        steps: vec![step],
                    };
                    self.give(GoSlot::Place(place), value);
                }
            }
            "var_spec" => {
                let (Some(ty), Some(values)) = (field("type"), field("value")) else {
                    return;
                };
                let ty = self.type_of(ty);
                for v in named(values) {
                    self.give_type(ty.clone(), v);
                }
            }
            "assignment_statement" => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else {
                    return;
                };
                let (left, right) = (named(left), named(right));
                if left.len() == right.len() {
                    for (l, r) in left.into_iter().zip(right) {
                        if let Some(place) = self.value(l) {
                            self.give(GoSlot::Place(place), r);
                        }
                    }
                }
            }
            "return_statement" => {
                let Some(values) = node.named_child(0) else {
                    return;
                };
                let types = self.returns.last().cloned().unwrap_or_default();
                let values = named(values);
                if types.len() == values.len() {
                    for (ty, v) in types.into_iter().zip(values) {
                        self.give_type(ty, v);
                    }
                }
            }
            _ => {}
        }
    }

    fn give_type(&mut self, ty: GoType, value: Node) {
        if ty != GoType::Unknown {
            let place = GoExpr {
                head: GoHead::Type(ty),
                steps: Vec::new(),
            };
            self.give(GoSlot::Place(place), value);
        }
    }

    fn give(&mut self, to: GoSlot, value: Node) {
        if value.kind() == "func_literal" {
            return;
        }
        if let Some(e) = self.value(value) {
            self.out.handed.push(GoHanded {
                to,
                value: e,
                site_byte: value.start_byte() as u32,
            });
        }
    }

    fn children(&mut self, cursor: &mut TreeCursor) {
        let at = cursor.node().start_byte() as u32;
        if cursor.goto_first_child() {
            loop {
                if cursor.node().is_named() {
                    self.outer = at;
                    self.walk(cursor);
                }
                if !cursor.goto_next_sibling() {
                    break;
                }
            }
            cursor.goto_parent();
        }
    }

    fn function(&mut self, node: Node) {
        let at = self.named.len();
        let receiver = node
            .child_by_field_name("receiver")
            .and_then(|r| r.named_child(0));
        // `func (b *Box[T]) Get() T`: the type, and its names for the
        // parameters.
        let generic = receiver.and_then(|r| {
            let mut t = r.child_by_field_name("type")?;
            while t.kind() != "generic_type" {
                t = t.named_child(0)?;
            }
            let args = t.child_by_field_name("type_arguments")?;
            let mut c = args.walk();
            let names: Vec<&str> =
                args.named_children(&mut c).map(|a| self.text(a)).collect();
            Some((self.text(t.child_by_field_name("type")?), names))
        });
        let count = if let Some((_, names)) = &generic {
            for (i, n) in names.iter().enumerate() {
                self.named.push((n.to_string(), GoType::Param(i as u32)));
            }
            0
        } else {
            self.type_parameters(node, receiver.is_none())
        };
        self.results(node);
        if self.handed && node.kind() != "func_literal" || count > 0 && receiver.is_none()
        {
            self.generic(node, count);
        }
        // In the body a type parameter is what its constraint says.
        if let Some((ty, names)) = &generic {
            self.named.truncate(at);
            for (i, n) in names.iter().enumerate() {
                let own = GoType::Own(ty.to_string(), i as u32);
                self.named.push((n.to_string(), own));
            }
        } else if count > 0 {
            self.named.truncate(at);
            self.constrained(node);
        }
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if let (Some((ty, names)), Some(name)) = (
            &generic,
            receiver.and_then(|r| r.child_by_field_name("name")),
        ) {
            let own = (0..names.len()).map(|i| GoType::Own(ty.to_string(), i as u32));
            self.parameter(name, GoType::Inst(ty.to_string(), own.collect()), body);
        }
        let literal = node.kind() == "func_literal";
        for (list, all) in [
            (node.child_by_field_name("parameters"), literal),
            (node.child_by_field_name("result"), true),
        ] {
            let Some(list) = list.filter(|l| l.kind() == "parameter_list") else {
                continue;
            };
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let Some(ty) = self.parameter_type(p) else {
                    continue;
                };
                // A named function's parameter of a named type is typed
                // by its signature; one of a type parameter is not.
                let written = p.child_by_field_name("type").map_or("", |t| self.text(t));
                let plain = matches!(&ty, GoType::Named(n)
                    if n == written.trim_start_matches(['*', ' ']));
                if ty == GoType::Unknown || plain && !all {
                    continue;
                }
                let mut nc = p.walk();
                let names: Vec<Node> =
                    p.children_by_field_name("name", &mut nc).collect();
                for name in names {
                    self.parameter(name, ty.clone(), body);
                }
            }
        }
    }

    /// A parameter or named result: bound over its whole function.
    fn parameter(&mut self, name: Node, ty: GoType, body: Node) {
        let text = self.text(name);
        let at = name.start_byte() as u32;
        let (start, end) = (body.start_byte() as u32, body.end_byte() as u32);
        let bound = self.bindings.get(text).and_then(|bs| {
            bs.iter()
                .filter(|b| b.param && b.start_byte <= at.max(start) && b.end_byte >= end)
                .max_by_key(|b| b.start_byte)
        });
        if let Some(b) = bound {
            self.out.values.push(GoValue {
                name: text.to_string(),
                source: GoExpr {
                    head: GoHead::Type(ty),
                    steps: Vec::new(),
                },
                value_byte: b.start_byte,
                decl_byte: b.decl_byte,
                start_byte: b.start_byte,
                end_byte: b.end_byte,
            });
        }
    }

    /// Names the type parameters `node` declares, by position when
    /// `known`, and counts them.
    fn type_parameters(&mut self, node: Node, known: bool) -> u32 {
        let Some(tp) = node.child_by_field_name("type_parameters") else {
            return 0;
        };
        let mut count = 0;
        let mut c = tp.walk();
        for d in tp.named_children(&mut c) {
            let mut dc = d.walk();
            for n in d.children_by_field_name("name", &mut dc) {
                let ty = match known {
                    true => GoType::Param(count),
                    false => GoType::Unknown,
                };
                self.named.push((self.text(n).to_string(), ty));
                count += 1;
            }
        }
        count
    }

    /// The constraint of each type parameter `node` declares: a named
    /// interface, or the slice, map or function of `~[]E`.
    fn constraints(&self, node: Node) -> Vec<(String, GoType)> {
        let mut out = Vec::new();
        let Some(tp) = node.child_by_field_name("type_parameters") else {
            return out;
        };
        let mut c = tp.walk();
        for d in tp.named_children(&mut c) {
            let ty = d
                .child_by_field_name("type")
                .filter(|t| t.named_child_count() == 1)
                .and_then(|t| t.named_child(0))
                .map_or(GoType::Unknown, |t| match t.kind() {
                    "negated_type" => t
                        .named_child(0)
                        .map_or(GoType::Unknown, |t| self.type_of(t)),
                    _ => self.type_of(t),
                });
            let mut dc = d.walk();
            for n in d.children_by_field_name("name", &mut dc) {
                out.push((self.text(n).to_string(), ty.clone()));
            }
        }
        out
    }

    /// Names a generic function's type parameters by their constraints,
    /// one of which may name another (`[S ~[]E, E Shape]`).
    fn constrained(&mut self, node: Node) {
        let at = self.named.len();
        self.type_parameters(node, false);
        let first = self.constraints(node);
        self.named.truncate(at);
        self.named.extend(first);
        let second = self.constraints(node);
        self.named.truncate(at);
        self.named.extend(second);
    }

    /// What a call of the generic function `node` tells of its type
    /// parameters.
    fn generic(&mut self, node: Node, count: u32) {
        let mut out = GoGeneric {
            count,
            ..GoGeneric::default()
        };
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let Some(mut ty) = self.parameter_type(p) else {
                    continue;
                };
                if p.kind() == "variadic_parameter_declaration" {
                    out.variadic = true;
                    if let GoType::List(e) = ty {
                        ty = *e;
                    }
                }
                let mut nc = p.walk();
                let names = p.children_by_field_name("name", &mut nc).count();
                out.params.extend(std::iter::repeat_n(ty, names.max(1)));
            }
        }
        self.out.generics.push((node.start_byte() as u32, out));
    }

    /// The types written in `T[X, Y]`.
    fn type_arguments(&self, args: Node) -> Vec<GoType> {
        let mut c = args.walk();
        args.named_children(&mut c)
            .map(|a| match a.kind() {
                "type_elem" if a.named_child_count() == 1 => a
                    .named_child(0)
                    .map_or(GoType::Unknown, |t| self.type_of(t)),
                "type_elem" => GoType::Unknown,
                _ => self.type_of(a),
            })
            .collect()
    }

    /// The arguments of a call, for [`GoStep::Infer`].
    fn arguments(&self, call: Node) -> Option<GoStep> {
        let list = call.child_by_field_name("arguments")?;
        if self.args.get() >= ARG_DEPTH || list.named_child_count() == 0 {
            return None;
        }
        self.args.set(self.args.get() + 1);
        let mut c = list.walk();
        let args: Vec<Option<GoExpr>> = list
            .named_children(&mut c)
            .filter(|a| a.kind() != "comment")
            .take(MAX_ARGS)
            .map(|a| {
                if a.kind() != "variadic_argument" {
                    return self.value(a);
                }
                let mut e = self.value(a.named_child(0)?)?;
                e.steps.push(GoStep::Index);
                Some(e)
            })
            .collect();
        self.args.set(self.args.get() - 1);
        args.iter()
            .any(Option::is_some)
            .then_some(GoStep::Infer(args))
    }

    /// Whether a callee is a function reached by its name alone (`F`,
    /// `pkg.F`), which may be generic.
    fn by_name(&self, f: Node) -> bool {
        let head = match f.kind() {
            "selector_expression" => f.child_by_field_name("operand"),
            _ => Some(f),
        };
        head.is_some_and(|h| {
            h.kind() == "identifier" && !self.bindings.contains_key(self.text(h))
        })
    }

    fn results(&mut self, node: Node) {
        let results = self.result_types(node);
        if results.iter().any(|t| *t != GoType::Unknown) {
            self.out.results.push((node.start_byte() as u32, results));
        }
    }

    /// The result types of a function, function type or method.
    fn result_types(&self, node: Node) -> Vec<GoType> {
        let Some(result) = node.child_by_field_name("result") else {
            return Vec::new();
        };
        if result.kind() != "parameter_list" {
            return vec![self.type_of(result)];
        }
        let mut out = Vec::new();
        let mut c = result.walk();
        for p in result.named_children(&mut c) {
            let Some(ty) = self.parameter_type(p) else {
                continue;
            };
            let mut nc = p.walk();
            let names = p.children_by_field_name("name", &mut nc).count();
            out.extend(std::iter::repeat_n(ty, names.max(1)));
        }
        out
    }

    fn parameter_type(&self, p: Node) -> Option<GoType> {
        let ty = p.child_by_field_name("type")?;
        match p.kind() {
            "parameter_declaration" => Some(self.type_of(ty)),
            "variadic_parameter_declaration" => {
                Some(GoType::List(Box::new(self.type_of(ty))))
            }
            _ => None,
        }
    }

    fn type_declaration(&mut self, spec: Node, cursor: &mut TreeCursor) {
        let (Some(name), Some(ty)) = (
            spec.child_by_field_name("name"),
            spec.child_by_field_name("type"),
        ) else {
            return;
        };
        let name = self.text(name).to_string();
        if self.inside > 0 {
            // One that names itself is not followed.
            self.named.push((name.clone(), GoType::Unknown));
            let at = self.named.len();
            self.type_parameters(spec, false);
            let ty = self.type_of(ty);
            self.named.truncate(at);
            // An interface or a named type is its own.
            if parts(&ty) <= MAX_PARTS
                && !matches!(ty, GoType::Named(_) | GoType::Inst(..) | GoType::Interface)
            {
                self.named.push((name, ty));
            }
            return;
        }
        let at = self.named.len();
        self.constrained(spec);
        let constraints: Vec<GoType> = self.named.drain(at..).map(|(_, ty)| ty).collect();
        if constraints.iter().any(|t| *t != GoType::Unknown) {
            self.out.constraints.push((name.clone(), constraints));
        }
        self.type_parameters(spec, true);
        match self.type_of(ty) {
            GoType::Struct(fields) => {
                for (field, ty) in fields {
                    if !matches!(
                        ty,
                        GoType::Named(_) | GoType::Unknown | GoType::Interface
                    ) {
                        self.out.fields.push((name.clone(), field, ty));
                    }
                }
            }
            GoType::Unknown => {}
            // `type A = pkg.B` is in `FileFacts::type_aliases`.
            GoType::Named(_) if spec.kind() == "type_alias" => {}
            ty => self.out.underlying.push((name, ty)),
        }
        // An interface's methods.
        self.children(cursor);
        self.named.truncate(at);
    }

    fn type_of(&self, t: Node) -> GoType {
        let field = |f: &str| {
            t.child_by_field_name(f)
                .map_or(GoType::Unknown, |n| self.type_of(n))
        };
        match t.kind() {
            "type_identifier" | "identifier" => {
                let name = self.text(t);
                if let Some((_, ty)) = self.named.iter().rev().find(|(n, _)| n == name) {
                    return ty.clone();
                }
                if name.is_empty()
                    || cgg_core::stdlib::GO_PREDECLARED_TYPES.contains(&name)
                {
                    return GoType::Unknown;
                }
                GoType::Named(name.to_string())
            }
            "qualified_type" | "selector_expression" => {
                GoType::Named(self.text(t).to_string())
            }
            "generic_type" => match field("type") {
                GoType::Named(n) => {
                    let args = t.child_by_field_name("type_arguments");
                    GoType::Inst(n, args.map_or(Vec::new(), |a| self.type_arguments(a)))
                }
                _ => GoType::Unknown,
            },
            "pointer_type" | "parenthesized_type" => t
                .named_child(0)
                .map_or(GoType::Unknown, |n| self.type_of(n)),
            "slice_type" | "array_type" | "implicit_length_array_type" => {
                GoType::List(Box::new(field("element")))
            }
            "map_type" => GoType::Map(Box::new((field("key"), field("value")))),
            "channel_type" => GoType::Chan(Box::new(field("value"))),
            "function_type" => GoType::Func(self.result_types(t)),
            "interface_type" => GoType::Interface,
            "struct_type" => {
                let mut fields = Vec::new();
                let Some(list) = t.named_child(0) else {
                    return GoType::Struct(fields);
                };
                let mut c = list.walk();
                for f in list.named_children(&mut c) {
                    let Some(ty) = f.child_by_field_name("type") else {
                        continue;
                    };
                    let ty = self.type_of(ty);
                    let mut nc = f.walk();
                    let names: Vec<&str> = f
                        .children_by_field_name("name", &mut nc)
                        .map(|n| self.text(n))
                        .collect();
                    if names.is_empty() {
                        // Embedded: named after its type.
                        if let GoType::Named(n) | GoType::Inst(n, _) = &ty {
                            let name = n.rsplit('.').next().unwrap_or(n).to_string();
                            fields.push((name, ty));
                        }
                        continue;
                    }
                    for n in names.into_iter().filter(|n| *n != "_") {
                        fields.push((n.to_string(), ty.clone()));
                    }
                }
                let ty = GoType::Struct(fields);
                if parts(&ty) > MAX_PARTS {
                    return GoType::Unknown;
                }
                ty
            }
            _ => GoType::Unknown,
        }
    }

    /// The path a value is read by.
    fn value(&self, v: Node) -> Option<GoExpr> {
        let field = |f: &str| v.child_by_field_name(f);
        let typed = |ty: GoType| {
            (ty != GoType::Unknown).then_some(GoExpr {
                head: GoHead::Type(ty),
                steps: Vec::new(),
            })
        };
        let step = |of: Option<Node>, s: GoStep| {
            let mut e = self.value(of?)?;
            if e.steps.len() >= MAX_STEPS {
                return None;
            }
            e.steps.push(s);
            Some(e)
        };
        match v.kind() {
            "identifier" => {
                let name = self.text(v);
                (name != "_").then(|| GoExpr {
                    head: GoHead::Name(name.to_string()),
                    steps: Vec::new(),
                })
            }
            "parenthesized_expression" => self.value(v.named_child(0)?),
            "unary_expression" => match v.child(0)?.kind() {
                "&" | "*" => self.value(field("operand")?),
                "<-" => step(field("operand"), GoStep::Receive),
                _ => None,
            },
            "selector_expression" => {
                let name = self.text(field("field")?).to_string();
                step(field("operand"), GoStep::Field(name))
            }
            "index_expression" => step(field("operand"), GoStep::Index),
            "slice_expression" => self.value(field("operand")?),
            "type_assertion_expression" => typed(self.type_of(field("type")?)),
            // `F[int](x)` reads as a conversion to a generic type.
            "type_conversion_expression" => {
                let ty = field("type")?;
                if ty.kind() != "generic_type" {
                    return typed(self.type_of(ty));
                }
                let head = ty.child_by_field_name("type")?;
                let mut names = self.text(head).split('.');
                let mut steps: Vec<GoStep> = Vec::new();
                let first = names.next()?.to_string();
                steps.extend(names.map(|n| GoStep::Field(n.to_string())));
                let args = ty.child_by_field_name("type_arguments")?;
                steps.push(GoStep::Inst(self.type_arguments(args)));
                steps.push(GoStep::Call(0));
                Some(GoExpr {
                    head: GoHead::Name(first),
                    steps,
                })
            }
            "composite_literal" => typed(self.type_of(field("type")?)),
            "func_literal" => typed(GoType::Func(self.result_types(v))),
            "call_expression" => {
                let f = field("function")?;
                let name = if f.kind() == "identifier" {
                    self.text(f)
                } else {
                    ""
                };
                let builtin = cgg_core::stdlib::GO_BUILTIN_FUNCS.contains(&name)
                    && !self.bindings.contains_key(name);
                if !builtin {
                    // `F[T](x)`: `F[T]` reads as an element of `F`.
                    let given = match field("type_arguments") {
                        Some(a) => Some((f, self.type_arguments(a))),
                        None if f.kind() == "index_expression" => {
                            let mut at = f.child_by_field_name("index")?;
                            if at.kind() == "unary_expression" {
                                at = at.child_by_field_name("operand")?;
                            }
                            let of = f.child_by_field_name("operand")?;
                            Some((of, vec![self.type_of(at)]))
                        }
                        None => None,
                    };
                    let (f, before) = match given {
                        Some((f, types)) => (f, Some(GoStep::Inst(types))),
                        None if self.by_name(f) => (f, self.arguments(v)),
                        None => (f, None),
                    };
                    let mut e = step(Some(f), GoStep::Call(0))?;
                    if let Some(before) = before {
                        e.steps.insert(e.steps.len() - 1, before);
                    }
                    return Some(e);
                }
                let first = field("arguments")?.named_child(0)?;
                match name {
                    "make" | "new" => typed(self.type_of(first)),
                    "append" => self.value(first),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// `x := v`, `a, b := f()`, `var x = v`, `var x T`.
    fn assigned(&mut self, node: Node) {
        let mut c = node.walk();
        let names: Vec<Node> = match node.child_by_field_name("left") {
            Some(l) => l.named_children(&mut c).collect(),
            None => node.children_by_field_name("name", &mut c).collect(),
        };
        let values = node
            .child_by_field_name("right")
            .or_else(|| node.child_by_field_name("value"));
        let mut vc = node.walk();
        let values: Vec<Node> = values
            .map(|v| v.named_children(&mut vc).collect())
            .unwrap_or_default();
        let declared = node
            .child_by_field_name("type")
            .map(|t| self.type_of(t))
            .filter(|t| *t != GoType::Unknown);
        if self.inside == 0 {
            for (i, name) in names.iter().enumerate() {
                let value = || {
                    let v = values.get(i).filter(|_| values.len() == names.len())?;
                    self.value(*v)
                };
                let mut ty = declared.clone();
                if ty.is_none() {
                    match value() {
                        Some(GoExpr {
                            head: GoHead::Type(t),
                            steps,
                        }) if steps.is_empty() => ty = Some(t),
                        Some(e)
                            if e.steps.iter().any(|s| matches!(s, GoStep::Inst(_))) =>
                        {
                            self.out.made.push((self.text(*name).to_string(), e));
                        }
                        _ => {}
                    }
                }
                // One of a named type is in `FileFacts::module_types`.
                if let Some(ty) =
                    ty.filter(|t| !matches!(t, GoType::Named(_) | GoType::Interface))
                {
                    self.out.vars.push((self.text(*name).to_string(), ty));
                }
            }
            return;
        }
        for (i, name) in names.iter().enumerate() {
            // `var x Shape = &square{}`: the plugin says what is built.
            if matches!(declared, Some(GoType::Named(_))) && !values.is_empty() {
                continue;
            }
            if let Some(ty) = &declared {
                let at = node.end_byte() as u32;
                let source = GoExpr {
                    head: GoHead::Type(ty.clone()),
                    steps: Vec::new(),
                };
                self.bind(*name, node, source, at);
                continue;
            }
            if node.child_by_field_name("type").is_some() {
                continue;
            }
            if values.len() == names.len() {
                if let Some(source) = self.value(values[i]) {
                    self.bind(*name, node, source, values[i].start_byte() as u32);
                }
            } else if let [v] = values.as_slice()
                && let Some(source) = self.nth(*v, i)
            {
                self.bind(*name, node, source, v.start_byte() as u32);
            }
        }
    }

    /// What `v` gives the name of this position: the result of a call, or
    /// the value of `x, ok := m[k]`.
    fn nth(&self, v: Node, i: usize) -> Option<GoExpr> {
        let mut e = self.value(v)?;
        if i == 0 {
            return Some(e);
        }
        match (v.kind(), e.steps.last_mut()) {
            ("call_expression" | "type_conversion_expression", Some(GoStep::Call(n))) => {
                *n = i as u32;
                Some(e)
            }
            _ => None,
        }
    }

    /// `for k, v := range x`.
    fn range(&mut self, node: Node) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        let Some(over) = self.value(right) else {
            return;
        };
        let mut c = left.walk();
        let names: Vec<Node> = left.named_children(&mut c).collect();
        for (name, step) in names
            .into_iter()
            .zip([GoStep::RangeFirst, GoStep::RangeSecond])
        {
            let mut source = over.clone();
            source.steps.push(step);
            self.bind(name, node, source, right.start_byte() as u32);
        }
    }

    /// `case v := <-ch:`.
    fn received(&mut self, node: Node) {
        if let Some(name) = node
            .child_by_field_name("left")
            .and_then(|l| l.named_child(0))
            && let Some(right) = node.child_by_field_name("right")
            && let Some(source) = self.value(right)
        {
            self.bind(name, node, source, right.start_byte() as u32);
        }
    }

    /// `switch x := v.(type) { case T: … }`: a `T` in that clause.
    fn type_switch(&mut self, node: Node) {
        let Some(alias) = node
            .child_by_field_name("alias")
            .and_then(|a| a.named_child(0))
        else {
            return;
        };
        let name = self.text(alias);
        let at = alias.start_byte() as u32;
        let Some(b) = self.binding(name, at, node.start_byte() as u32, at) else {
            return;
        };
        let decl_byte = b.decl_byte;
        let mut c = node.walk();
        for case in node.named_children(&mut c) {
            if case.kind() != "type_case" {
                continue;
            }
            let mut tc = case.walk();
            let mut types = case
                .children_by_field_name("type", &mut tc)
                .filter(|n| n.is_named());
            let (Some(ty), None) = (types.next(), types.next()) else {
                continue;
            };
            let end = ty.end_byte() as u32;
            let ty = self.type_of(ty);
            if ty != GoType::Unknown {
                self.out.values.push(GoValue {
                    name: name.to_string(),
                    source: GoExpr {
                        head: GoHead::Type(ty),
                        steps: Vec::new(),
                    },
                    value_byte: end,
                    decl_byte,
                    start_byte: end,
                    end_byte: case.end_byte() as u32,
                });
            }
        }
    }

    /// The binding the declaration from `from` made of `name` at `at`,
    /// after its value at `value`.
    fn binding(
        &self,
        name: &str,
        at: u32,
        from: u32,
        value: u32,
    ) -> Option<&'a LocalBinding> {
        self.bindings
            .get(name)?
            .iter()
            .filter(|b| b.decl_byte <= at && b.decl_byte >= from && b.start_byte >= value)
            .max_by_key(|b| b.decl_byte)
            .copied()
    }

    fn bind(&mut self, name: Node, node: Node, source: GoExpr, value_byte: u32) {
        let text = self.text(name);
        if name.kind() != "identifier" || text == "_" {
            return;
        }
        let from = self.outer.min(node.start_byte() as u32);
        let at = name.start_byte() as u32;
        let Some(b) = self.binding(text, at, from, value_byte.min(at)) else {
            return;
        };
        let (decl_byte, start_byte, end_byte) = (b.decl_byte, b.start_byte, b.end_byte);
        if matches!(node.kind(), "short_var_declaration" | "var_spec")
            && let Some(source) = dotted(&source)
        {
            self.copies.push(ValueCopy {
                name: text.to_string(),
                source,
                value_byte,
                decl_byte,
                start_byte,
                end_byte,
            });
        }
        self.out.values.push(GoValue {
            name: text.to_string(),
            source,
            value_byte,
            decl_byte,
            start_byte,
            end_byte,
        });
    }

    /// The receiver of a call, when it is more than names and fields.
    fn receiver(&mut self, node: Node) {
        let Some(operand) = node
            .child_by_field_name("function")
            .filter(|f| f.kind() == "selector_expression")
            .and_then(|f| f.child_by_field_name("operand"))
        else {
            return;
        };
        let p = crate::receiver::peel("go", operand, self.src);
        if p.type_name().is_some() {
            return;
        }
        let mut at = p.node;
        while at.kind() == "selector_expression" {
            let Some(o) = at.child_by_field_name("operand") else {
                return;
            };
            at = o;
        }
        if at.kind() == "identifier" {
            return;
        }
        if let Some(value) = self.value(p.node) {
            let len = p.node.utf8_text(self.src).unwrap_or("").len() as u32;
            self.out.receivers.push(GoReceiver {
                site_byte: node.start_byte() as u32,
                len,
                value,
            });
        }
    }
}

fn named(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

/// `s.store.db`, for a value reached by names alone.
fn dotted(e: &GoExpr) -> Option<String> {
    let GoHead::Name(head) = &e.head else {
        return None;
    };
    let mut out = head.clone();
    for s in &e.steps {
        let GoStep::Field(f) = s else {
            return None;
        };
        out.push('.');
        out.push_str(f);
    }
    Some(out)
}

fn parts(t: &GoType) -> usize {
    1 + match t {
        GoType::List(e) | GoType::Chan(e) => parts(e),
        GoType::Map(kv) => parts(&kv.0) + parts(&kv.1),
        GoType::Func(rs) => rs.iter().map(parts).sum(),
        GoType::Inst(_, args) => args.iter().map(parts).sum(),
        GoType::Struct(fs) => fs.iter().map(|(_, t)| parts(t)).sum(),
        _ => 0,
    }
}
