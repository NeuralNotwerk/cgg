//! The Swift walk.

use cgg_core::elements::{EL_NONE, ElDecl, ElType, ElValue};
use tree_sitter::Node;

use super::{MAX_ELEMENTS, Walker, child, kids};

/// Every child of `n`, its tokens too.
fn all(n: Node<'_>) -> Vec<Node<'_>> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

/// The first type written after the token `mark` in `n`.
fn type_after<'t>(n: Node<'t>, mark: &str) -> Option<Node<'t>> {
    let mut c = n.walk();
    n.children(&mut c)
        .skip_while(|k| k.kind() != mark)
        .find(|k| k.is_named() && k.kind() != "comment")
}

fn upper(name: &str) -> bool {
    name.trim_start_matches('_')
        .starts_with(|c: char| c.is_uppercase())
}

/// Whether every argument of a call is a literal or a case.
fn plain_arguments(suffix: Node<'_>) -> bool {
    kids(suffix).into_iter().all(|k| {
        k.kind() == "value_arguments"
            && kids(k).into_iter().all(|a| {
                let value = a.child_by_field_name("value");
                value.is_none_or(|v| match v.kind() {
                    "nil" | "integer_literal" | "real_literal" | "boolean_literal" => {
                        true
                    }
                    "line_string_literal" => kids(v)
                        .iter()
                        .all(|k| k.kind() != "interpolated_expression"),
                    "prefix_expression" => {
                        let case = v.child(0).is_some_and(|c| c.kind() == ".");
                        let number = |k: &Node| k.kind().ends_with("_literal");
                        kids(v).iter().all(|k| case || number(k))
                    }
                    _ => false,
                })
            })
    })
}

impl<'a> Walker<'a> {
    pub(super) fn swift_file(&mut self, root: Node<'a>) {
        let src = std::str::from_utf8(self.src).unwrap_or("");
        let seconds = src.match_indices("$1").map(|(i, _)| i as u32);
        self.seconds = seconds.collect();
        for k in kids(root) {
            self.swift_declares(k);
        }
        self.swift_all(root);
    }

    // ---- declarations ----

    fn swift_declares(&mut self, n: Node<'a>) {
        match n.kind() {
            "property_declaration" | "protocol_property_declaration" => {
                let mut name: Option<Node<'a>> = None;
                let mut ty = ElType::Unknown;
                for k in kids(n) {
                    match k.kind() {
                        "pattern" => {
                            if let Some(name) = name.take() {
                                let ty = std::mem::take(&mut ty);
                                self.declares(self.text(name), ty);
                            }
                            name = k.child_by_field_name("bound_identifier");
                        }
                        "type_annotation" => {
                            ty = self.declared(self.annotation(k), &[]);
                        }
                        _ if ty == ElType::Unknown && name.is_some() => {
                            ty = self.swift_built(k, 0);
                        }
                        _ => {}
                    }
                }
                if let Some(name) = name {
                    self.declares(self.text(name), ty);
                }
            }
            "function_declaration" | "protocol_function_declaration" => {
                let name = n.child_by_field_name("name");
                let ty = self.swift_returns(n);
                self.declares(
                    name.map_or("", |n| self.text(n)),
                    ElType::Function(Box::new(ty)),
                );
            }
            "subscript_declaration" => {
                let ty = self.swift_returns(n);
                self.declares("[]", ElType::Function(Box::new(ty)));
            }
            "enum_entry" => {
                let own = ElType::Named(
                    self.path.last().cloned().unwrap_or_default(),
                    Vec::new(),
                );
                let mut last = None;
                for k in kids(n) {
                    match k.kind() {
                        "simple_identifier" => {
                            if let Some(name) = last.replace(k) {
                                self.declares(self.text(name), own.clone());
                            }
                        }
                        "enum_type_parameters" => {
                            if let Some(name) = last.take() {
                                let own = ElType::Function(Box::new(own.clone()));
                                self.declares(self.text(name), own);
                            }
                        }
                        _ => {}
                    }
                }
                if let Some(name) = last {
                    self.declares(self.text(name), own);
                }
            }
            _ => {}
        }
    }

    /// What a function gives to those who call it.
    fn swift_returns(&self, n: Node<'a>) -> ElType {
        let own = self.swift_type_params(n);
        type_after(n, "->").map_or(ElType::Unknown, |t| self.declared(self.text(t), &own))
    }

    fn annotation(&self, n: Node<'a>) -> &'a str {
        self.text(n).trim_start_matches(':').trim()
    }

    fn swift_type_params(&self, n: Node<'a>) -> Vec<(String, ElType)> {
        let Some(list) = child(n, "type_parameters") else {
            return Vec::new();
        };
        let params = kids(list)
            .into_iter()
            .filter(|p| p.kind() == "type_parameter");
        params
            .map(|p| {
                let text = self.text(p);
                let (name, bound) = text.split_once(':').unwrap_or((text, ""));
                (name.trim().to_string(), self.ty(bound))
            })
            .collect()
    }

    fn swift_type(&mut self, n: Node<'a>) {
        let kind = n.child_by_field_name("declaration_kind");
        let extends = kind.is_some_and(|k| self.text(k) == "extension");
        let written = n.child_by_field_name("name").map_or("", |n| self.text(n));
        let mut decl = ElDecl {
            params: self.swift_type_params(n),
            ..ElDecl::default()
        };
        for k in kids(n) {
            if k.kind() == "inheritance_specifier" {
                let base = super::parse("swift", self.text(k));
                if base != ElType::Unknown {
                    decl.bases.push(base);
                }
            }
        }
        let name = if extends {
            let mut on = super::parse("swift", written);
            if let Some(limits) = child(n, "type_constraints") {
                self.element_is(&mut on, self.text(limits));
            }
            let name = match &on {
                ElType::Named(name, _) => name.clone(),
                _ => String::new(),
            };
            decl.on = on;
            name
        } else {
            decl.name = match self.path.last() {
                Some(around) => format!("{around}.{written}"),
                None => written.to_string(),
            };
            decl.name.clone()
        };
        if extends && !matches!(&decl.on, ElType::Named(_, args) if !args.is_empty()) {
            decl.name.clone_from(&name);
        }
        let every_case = decl
            .bases
            .contains(&ElType::Named("CaseIterable".into(), Vec::new()));
        let body = n.child_by_field_name("body");
        // The path holds full names.
        self.within(decl, &name, |w| {
            if let Some(body) = body {
                if every_case {
                    let own = ElType::Named(
                        w.path.last().cloned().unwrap_or_default(),
                        Vec::new(),
                    );
                    w.declares("allCases", ElType::Named("Array".into(), vec![own]));
                }
                for k in kids(body) {
                    w.swift_declares(k);
                }
                w.swift_all(body);
            }
        });
    }

    /// `extension Array where Element == A` is on `Array<A>`.
    fn element_is(&self, on: &mut ElType, limits: &str) {
        let ElType::Named(_, args) = on else { return };
        if !args.is_empty() {
            return;
        }
        let limits = limits.strip_prefix("where").unwrap_or(limits);
        for limit in limits.split(',') {
            let sides = limit.split_once("==").or_else(|| limit.split_once(':'));
            if let Some((what, ty)) = sides
                && matches!(what.trim(), "Element" | "Self.Element")
            {
                *args = vec![super::parse("swift", ty)];
            }
        }
    }

    /// The type a value has whatever is around it: `[A]()`, `Foo()`.
    fn swift_built(&self, v: Node<'a>, depth: u32) -> ElType {
        let list = |name: &str, args: Vec<ElType>| ElType::Named(name.to_string(), args);
        match v.kind() {
            "call_expression" => {
                let Some(on) = v.named_child(0) else {
                    return ElType::Unknown;
                };
                if child(v, "call_suffix")
                    .and_then(|s| self.subscript(s))
                    .is_some()
                {
                    return ElType::Unknown;
                }
                match on.kind() {
                    "array_literal" | "dictionary_literal" => {
                        super::parse("swift", self.text(on))
                    }
                    "simple_identifier" | "navigation_expression" => {
                        let name = self.text(on);
                        let path = name.split('.').all(upper);
                        // `Set(xs)` holds what `xs` does.
                        let holds =
                            |n| cgg_core::stdlib::element_types::holds("swift", n);
                        if path && holds(name).is_none() {
                            list(name, Vec::new())
                        } else {
                            ElType::Unknown
                        }
                    }
                    _ => ElType::Unknown,
                }
            }
            "constructor_expression" => {
                let ty = v.child_by_field_name("constructed_type");
                ty.map_or(ElType::Unknown, |t| super::parse("swift", self.text(t)))
            }
            "array_literal" if depth < 3 => {
                let items = kids(v);
                if items.len() > MAX_ELEMENTS {
                    return ElType::Unknown;
                }
                let mut of = items.into_iter().map(|k| self.swift_built(k, depth + 1));
                match of.next() {
                    Some(first) if first != ElType::Unknown && of.all(|t| t == first) => {
                        list("Array", vec![first])
                    }
                    _ => ElType::Unknown,
                }
            }
            _ => ElType::Unknown,
        }
    }

    // ---- functions ----

    fn swift_function(&mut self, n: Node<'a>) {
        if self.in_function > 0
            && let Some(name) = n.child_by_field_name("name")
            && n.kind() == "function_declaration"
        {
            let mut ty = self.swift_returns(n);
            self.bounded(&mut ty);
            let v = self.of(ElType::Function(Box::new(ty)));
            self.bind(self.text(name), v);
        }
        let mark = self.enter();
        self.in_function += 1;
        let own = self.swift_type_params(n);
        self.types.extend(own);
        for p in kids(n) {
            match p.kind() {
                "parameter" => {
                    let text = self.text(p);
                    let ty = text.split_once(':').map_or("", |(_, t)| t.trim());
                    let mut ty = match ty.strip_suffix("...") {
                        Some(of) => ElType::Named("Array".into(), vec![self.ty(of)]),
                        None => self.ty(ty),
                    };
                    if matches!(&ty, ElType::Named(_, a) if a[..] == [ElType::Unknown]) {
                        ty = ElType::Unknown;
                    }
                    let v = self.of(ty);
                    if let Some(name) = p.child_by_field_name("name") {
                        self.bind(self.text(name), v);
                    }
                }
                "modifiers" | "type_parameters" | "attribute" => {}
                "function_body" | "computed_property" => {
                    self.returns.push(None);
                    self.swift_all(p);
                    self.returns.pop();
                }
                // A default value.
                _ => {
                    self.swift(p);
                }
            }
        }
        self.in_function -= 1;
        self.leave(mark);
    }

    /// Reads a closure handed to `given`; what it returns.
    fn swift_closure(&mut self, f: Node<'a>, given: u32) -> u32 {
        let mark = self.enter();
        self.in_function += 1;
        for c in child(f, "capture_list").map_or_else(Vec::new, kids) {
            if let Some(value) = c.child_by_field_name("value") {
                let v = self.swift(value);
                let name = c.child_by_field_name("name");
                self.bind(name.map_or("", |n| self.text(n)), v);
            }
        }
        match child(f, "lambda_function_type") {
            Some(head) => {
                let params = child(head, "lambda_function_type_parameters");
                let params: Vec<Node<'a>> = params
                    .map_or_else(Vec::new, kids)
                    .into_iter()
                    .filter(|p| p.kind() == "lambda_parameter")
                    .collect();
                let n = params.len() as u32;
                for (i, p) in params.into_iter().enumerate() {
                    let v = match self.text(p).split_once(':') {
                        Some((_, ty)) => {
                            let ty = self.ty(ty);
                            self.given(ty)
                        }
                        None => self.off(given, ElValue::Param(given, i as u32, n)),
                    };
                    let name = p.child_by_field_name("name").unwrap_or(p);
                    self.bind(self.text(name), v);
                }
            }
            None => {
                let at = self
                    .seconds
                    .partition_point(|s| (*s as usize) < f.start_byte());
                let two = self
                    .seconds
                    .get(at)
                    .is_some_and(|s| (*s as usize) < f.end_byte());
                let n = 1 + u32::from(two);
                for (i, name) in ["$0", "$1", "$2"].into_iter().enumerate() {
                    let i = i as u32;
                    let given = if i < n { given } else { EL_NONE };
                    let v = self.off(given, ElValue::Param(given, i, n));
                    self.bind(name, v);
                }
            }
        }
        self.returns.push(None);
        let mut v = EL_NONE;
        let body = child(f, "statements").map_or_else(Vec::new, kids);
        let one = body.len() == 1;
        for k in body {
            v = self.swift(k);
        }
        let returned = self.returns.pop().flatten();
        self.in_function -= 1;
        self.leave(mark);
        match returned {
            Some(r) => r,
            None if one => v,
            None => EL_NONE,
        }
    }

    // ---- values ----

    fn swift_all(&mut self, n: Node<'a>) {
        for k in kids(n) {
            self.swift(k);
        }
    }

    /// The argument list of a subscript, in the suffix of a call.
    fn subscript(&self, suffix: Node<'a>) -> Option<Node<'a>> {
        if !matches!(self.src.get(suffix.start_byte()), Some(b'[')) {
            return None;
        }
        let args = child(suffix, "value_arguments")?;
        (self.src.get(args.start_byte()) == Some(&b'[')).then_some(args)
    }

    /// Reads `n` and what is in it; returns the value it is.
    fn swift(&mut self, n: Node<'a>) -> u32 {
        let field = |f: &str| n.child_by_field_name(f);
        match n.kind() {
            "modifiers"
            | "attribute"
            | "type_annotation"
            | "type_arguments"
            | "type_parameters"
            | "type_constraints"
            | "import_declaration"
            | "user_type"
            | "value_argument_label"
            | "inheritance_specifier" => EL_NONE,
            "simple_identifier" => match self.text(n) {
                "self" => self.this(),
                name => self.name(name),
            },
            "self_expression" => self.this(),
            "line_string_literal"
            | "multi_line_string_literal"
            | "raw_string_literal" => {
                self.swift_all(n);
                self.of(ElType::Named("String".into(), Vec::new()))
            }
            "navigation_expression" => self.swift_member(n).1,
            "postfix_expression" => {
                let on = field("target").map_or(EL_NONE, |t| self.swift(t));
                match field("operation").map(|o| o.kind()) {
                    Some("bang") => self.off(on, ElValue::Unwrap(on)),
                    _ => EL_NONE,
                }
            }
            "call_expression" => self.swift_call(n),
            "constructor_expression" => {
                if let Some(s) = child(n, "constructor_suffix") {
                    self.swift_arguments(s, EL_NONE);
                }
                let ty = field("constructed_type").map_or("", |t| self.text(t));
                let ty = self.ty(ty);
                self.of(ty)
            }
            "lambda_literal" => {
                self.swift_closure(n, EL_NONE);
                EL_NONE
            }
            "try_expression" | "await_expression" => {
                // `try? x` is an optional of it, which only `if let` opens.
                field("expr").map_or(EL_NONE, |e| self.swift(e))
            }
            "nil_coalescing_expression" => {
                let a = field("value").map_or(EL_NONE, |k| self.swift(k));
                let b = field("if_nil").map_or(EL_NONE, |k| self.swift(k));
                let a = self.off(a, ElValue::Unwrap(a));
                self.either(a, b)
            }
            "ternary_expression" => {
                if let Some(c) = field("condition") {
                    self.swift(c);
                }
                let a = field("if_true").map_or(EL_NONE, |k| self.swift(k));
                let b = field("if_false").map_or(EL_NONE, |k| self.swift(k));
                self.either(a, b)
            }
            "additive_expression" => {
                let a = field("lhs").map_or(EL_NONE, |k| self.swift(k));
                let b = field("rhs").map_or(EL_NONE, |k| self.swift(k));
                match field("op").map(|o| self.text(o)) {
                    Some("+") => self.either(a, b),
                    _ => EL_NONE,
                }
            }
            "as_expression" => {
                if let Some(e) = field("expr") {
                    self.swift(e);
                }
                let (op, ty) = self.cast(n);
                let v = self.of(ty);
                match op {
                    "as?" => self.optional(v),
                    _ => v,
                }
            }
            "tuple_expression" => {
                let mut parts = Vec::new();
                let mut label = "";
                let mut c = n.walk();
                if c.goto_first_child() {
                    loop {
                        let k = c.node();
                        match c.field_name() {
                            Some("name") => label = self.text(k),
                            Some("value") if k.is_named() => {
                                let v = self.swift(k);
                                parts.push((std::mem::take(&mut label).to_string(), v));
                            }
                            _ => {}
                        }
                        if !c.goto_next_sibling() {
                            break;
                        }
                    }
                }
                match parts.len() {
                    0 => EL_NONE,
                    1 => parts[0].1,
                    _ => self.push(ElValue::Tuple(parts)),
                }
            }
            "array_literal" => {
                let values: Vec<u32> =
                    kids(n).into_iter().map(|k| self.swift(k)).collect();
                if values.is_empty()
                    || values.len() > MAX_ELEMENTS
                    || values.contains(&EL_NONE)
                {
                    return EL_NONE;
                }
                self.push(ElValue::List(values, false))
            }
            "dictionary_literal" => {
                let mut c = n.walk();
                let mut sides: [Vec<u32>; 2] = Default::default();
                let entries: Vec<(usize, Node<'a>)> = {
                    let mut out = Vec::new();
                    if c.goto_first_child() {
                        loop {
                            match c.field_name() {
                                Some("key") => out.push((0, c.node())),
                                Some("value") => out.push((1, c.node())),
                                _ => {}
                            }
                            if !c.goto_next_sibling() {
                                break;
                            }
                        }
                    }
                    out
                };
                for (side, k) in entries {
                    let v = self.swift(k);
                    sides[side].push(v);
                }
                let mut one = |vs: &[u32]| {
                    let mut vs = vs.iter().copied();
                    let first = vs.next().unwrap_or(EL_NONE);
                    vs.fold(first, |a, b| self.either(a, b))
                };
                let (k, v) = (one(&sides[0]), one(&sides[1]));
                if v == EL_NONE {
                    return EL_NONE;
                }
                self.push(ElValue::Dict(k, v))
            }
            "control_transfer_statement" => {
                let returns = n.child(0).is_some_and(|k| k.kind() == "return");
                let v = field("result").map(|r| self.swift(r));
                if let Some(v) = v.filter(|_| returns) {
                    self.give_back(v);
                } else if v.is_none() {
                    self.swift_all(n);
                }
                EL_NONE
            }
            "directly_assignable_expression" => {
                n.named_child(0).map_or(EL_NONE, |k| self.swift(k))
            }
            _ => {
                self.swift_statement(n);
                EL_NONE
            }
        }
    }

    fn optional(&mut self, v: u32) -> u32 {
        match self.values.get(v as usize) {
            Some(super::Value::Other(ElValue::Of(ty, at))) => {
                let at = *at;
                let ty = ElType::Optional(Box::new(ty.clone()));
                self.push(ElValue::Of(ty, at))
            }
            _ => v,
        }
    }

    /// The operator and type of `x as? B`, `let x as B`.
    fn cast(&self, n: Node<'a>) -> (&'a str, ElType) {
        let mut op = "";
        for k in all(n) {
            if matches!(k.kind(), "as_operator" | "as" | "as?" | "as!") {
                op = self.text(k);
            } else if !op.is_empty() && k.is_named() {
                return (op, self.ty(self.text(k)));
            }
        }
        (op, ElType::Unknown)
    }

    /// Whether a `?` is written before `n`, on what it is read off.
    fn optional_before(&self, n: Node<'a>) -> bool {
        let before = self.src[..n.start_byte()].iter().rev();
        before.copied().find(|b| !b.is_ascii_whitespace()) == Some(b'?')
    }

    /// What a member is read off, and the member.
    fn swift_member(&mut self, n: Node<'a>) -> (u32, u32) {
        let mut on = EL_NONE;
        if let Some(t) = n.child_by_field_name("target") {
            on = match t.kind() {
                "key_path_expression" => return (EL_NONE, EL_NONE),
                _ => self.swift(t),
            };
        }
        let after = n.child_by_field_name("suffix");
        if let Some(after) = after
            && self.optional_before(after)
        {
            on = self.off(on, ElValue::Unwrap(on));
        }
        let suffix = after.and_then(|s| s.child_by_field_name("suffix"));
        let Some(suffix) = suffix else {
            return (on, EL_NONE);
        };
        let name = self.text(suffix);
        let member = match name.parse::<u32>() {
            Ok(place) => self.off(on, ElValue::Part(on, place)),
            Err(_) if name == "self" => on,
            Err(_) => self.member(on, name),
        };
        (on, member)
    }

    fn swift_call(&mut self, n: Node<'a>) -> u32 {
        let parts = kids(n);
        let Some(&f) = parts.first() else {
            return EL_NONE;
        };
        let suffix = parts.iter().find(|k| k.kind() == "call_suffix").copied();
        if let Some(args) = suffix.and_then(|s| self.subscript(s)) {
            let mut on = self.swift(f);
            if suffix.is_some_and(|s| self.optional_before(s)) {
                on = self.off(on, ElValue::Unwrap(on));
            }
            let mut slice = false;
            let mut default = false;
            for (i, a) in kids(args).into_iter().enumerate() {
                default |= i > 0 && a.child_by_field_name("name").is_some();
                if let Some(v) = a.child_by_field_name("value") {
                    slice |= v.kind().contains("range_expression");
                    self.swift(v);
                }
            }
            let v = self.off(on, ElValue::Index(on, slice));
            return if default {
                self.off(v, ElValue::Unwrap(v))
            } else {
                v
            };
        }
        // `[A]()`.
        if matches!(f.kind(), "array_literal" | "dictionary_literal") {
            if let Some(s) = suffix {
                self.swift_arguments(s, EL_NONE);
            }
            let ty = self.ty(self.text(f));
            return self.of(ty);
        }
        let callee = if f.kind() == "navigation_expression" {
            let (on, member) = self.swift_member(f);
            let name = f
                .child_by_field_name("suffix")
                .and_then(|s| s.child_by_field_name("suffix"));
            if let Some(name) = name {
                self.site(n.start_byte(), self.text(name), on);
            }
            member
        } else {
            self.swift(f)
        };
        let (closure, first) =
            suffix.map_or((EL_NONE, EL_NONE), |s| self.swift_arguments(s, callee));
        let plain = suffix.is_some_and(plain_arguments);
        self.off(callee, ElValue::Call(callee, closure, first, plain))
    }

    /// What the first closure among the arguments returns, and the first
    /// other argument.
    fn swift_arguments(&mut self, suffix: Node<'a>, callee: u32) -> (u32, u32) {
        let mut closure = None;
        let mut first = None;
        for k in kids(suffix) {
            if k.kind() == "lambda_literal" {
                let v = self.swift_closure(k, callee);
                closure.get_or_insert(v);
                continue;
            }
            for a in kids(k) {
                let Some(value) = a.child_by_field_name("value") else {
                    continue;
                };
                if value.kind() == "lambda_literal" {
                    let v = self.swift_closure(value, callee);
                    closure.get_or_insert(v);
                } else {
                    let v = self.swift(value);
                    if a.child_by_field_name("name").is_none() {
                        first.get_or_insert(v);
                    }
                }
            }
        }
        (closure.unwrap_or(EL_NONE), first.unwrap_or(EL_NONE))
    }

    // ---- statements ----

    fn swift_statement(&mut self, n: Node<'a>) {
        match n.kind() {
            "class_declaration" | "protocol_declaration" => self.swift_type(n),
            "typealias_declaration" => {
                let text = self.text(n);
                let name = n.child_by_field_name("name");
                if let Some((_, ty)) = text.split_once('=')
                    && let Some(name) = name.map(|n| self.text(n))
                {
                    let ty = ty.split(" where ").next().unwrap_or(ty);
                    let ty = super::parse("swift", ty);
                    let name = match self.path.last() {
                        Some(around) => format!("{around}.{name}"),
                        None => name.to_string(),
                    };
                    let params = self.swift_type_params(n);
                    let params = params.into_iter().map(|(n, _)| n).collect();
                    self.out.aliases.push((name, params, ty));
                }
            }
            "function_declaration"
            | "protocol_function_declaration"
            | "init_declaration"
            | "deinit_declaration"
            | "subscript_declaration" => self.swift_function(n),
            "property_declaration" => self.swift_property(n),
            "statements" => {
                let mark = self.enter();
                self.swift_all(n);
                self.leave(mark);
            }
            "if_statement" | "while_statement" | "guard_statement" => {
                self.swift_condition(n);
            }
            "for_statement" => {
                let mark = self.enter();
                let on = n.child_by_field_name("collection");
                let on = on.map_or(EL_NONE, |c| self.swift(c));
                let mut c = n.walk();
                let waits = n.children(&mut c).any(|k| k.kind() == "await");
                let v = self.off(on, ElValue::Element(on, waits));
                let mut item = None;
                for k in kids(n) {
                    if item.is_none() && k.kind() == "pattern" {
                        item = Some(k);
                        self.swift_pattern(k, v, true);
                    } else if k.kind() == "type_annotation" {
                        let ty = self.ty(self.annotation(k));
                        let v = self.given(ty);
                        if let Some(p) = item {
                            self.swift_pattern(p, v, true);
                        }
                    } else if matches!(k.kind(), "statements" | "where_clause") {
                        self.swift(k);
                    }
                }
                self.leave(mark);
            }
            "switch_statement" => {
                let on = n.child_by_field_name("expr");
                let on = on.map_or(EL_NONE, |e| self.swift(e));
                for e in kids(n) {
                    if e.kind() != "switch_entry" {
                        continue;
                    }
                    let mark = self.enter();
                    for k in kids(e) {
                        if k.kind() == "switch_pattern" {
                            for p in kids(k) {
                                self.swift_pattern(p, on, false);
                            }
                        } else {
                            self.swift(k);
                        }
                    }
                    self.leave(mark);
                }
            }
            "catch_block" => {
                let mark = self.enter();
                self.bind("error", EL_NONE);
                for k in kids(n) {
                    if k.kind() == "pattern" {
                        self.swift_pattern(k, EL_NONE, false);
                    } else {
                        self.swift(k);
                    }
                }
                self.leave(mark);
            }
            _ => self.swift_all(n),
        }
    }

    fn swift_property(&mut self, n: Node<'a>) {
        let local = self.in_function > 0;
        let mut name: Option<Node<'a>> = None;
        let mut ty = None;
        let mut v = EL_NONE;
        for k in kids(n) {
            match k.kind() {
                "pattern" => {
                    if let Some(p) = name.replace(k).filter(|_| local) {
                        self.swift_pattern(p, v, true);
                    }
                    (ty, v) = (None, EL_NONE);
                }
                "type_annotation" => {
                    let written = self.ty(self.annotation(k));
                    v = self.of(written.clone());
                    ty = Some(written);
                }
                "computed_property" | "willset_didset_block" => {
                    self.swift_accessors(k, ty.clone());
                }
                "value_binding_pattern" | "modifiers" | "property_behavior_modifier" => {}
                _ => {
                    let value = self.swift(k);
                    if ty.is_none() {
                        v = value;
                    }
                }
            }
        }
        if let Some(p) = name.filter(|_| local) {
            self.swift_pattern(p, v, true);
        }
    }

    fn swift_accessors(&mut self, n: Node<'a>, ty: Option<ElType>) {
        self.in_function += 1;
        for k in kids(n) {
            let mark = self.enter();
            let given = match k.kind() {
                "computed_setter" | "willset_clause" => "newValue",
                "didset_clause" => "oldValue",
                _ => "",
            };
            if !given.is_empty() {
                let v = self.of(ty.clone().unwrap_or_default());
                // `set(items)` names it.
                let named = child(k, "simple_identifier").map(|n| self.text(n));
                self.bind(named.unwrap_or(given), v);
            }
            self.returns.push(None);
            if k.kind() == "statements" {
                self.swift(k);
            } else {
                self.swift_all(k);
            }
            self.returns.pop();
            self.leave(mark);
        }
        self.in_function -= 1;
    }

    /// Reads an `if`, `while` or `guard`: `let x = v` binds its name for the
    /// block, and for what stands after a `guard`.
    fn swift_condition(&mut self, n: Node<'a>) {
        let guard = n.kind() == "guard_statement";
        let mark = self.enter();
        let mut binds = false;
        let mut case = false;
        let mut taken_apart = false;
        let mut name: Option<Node<'a>> = None;
        let mut ty = None;
        let mut assigned = false;
        let mut patterns: Vec<Node<'a>> = Vec::new();
        for k in all(n) {
            match k.kind() {
                "value_binding_pattern" => binds = true,
                "case" => case = true,
                "=" => assigned = true,
                "." | "(" if case && !assigned => taken_apart = true,
                "," | "else" | "{" | "statements" if !assigned && binds && !case => {
                    // `if let x`.
                    if let Some(name) = name.take() {
                        let v = self.name(self.text(name));
                        let v = self.off(v, ElValue::Unwrap(v));
                        self.bind(self.text(name), v);
                    }
                    binds = false;
                }
                _ => {}
            }
            match k.kind() {
                "else" if !guard => {
                    self.unbind(&mark);
                }
                _ if !k.is_named() || k.kind() == "value_binding_pattern" => {}
                "statements" if guard => {
                    // The other way out sees none of the names.
                    self.swift(k);
                }
                "type_annotation" => ty = Some(self.ty(self.annotation(k))),
                "pattern" if !assigned => patterns.push(k),
                "simple_identifier" if (binds || case) && !assigned => {
                    if name.is_none() && !taken_apart {
                        name = Some(k);
                    } else if taken_apart && binds {
                        self.bind(self.text(k), EL_NONE);
                    }
                }
                _ => {
                    let mut v = self.swift(k);
                    if !assigned {
                        continue;
                    }
                    if let Some(ty) = ty.take() {
                        v = self.of(ty);
                    }
                    let v = self.off(v, ElValue::Unwrap(v));
                    let whole = if taken_apart { EL_NONE } else { v };
                    if let Some(name) = name.take().filter(|_| binds) {
                        self.bind(self.text(name), whole);
                    }
                    for p in patterns.drain(..) {
                        self.swift_pattern(p, whole, binds);
                    }
                    (binds, case, taken_apart, assigned) = (false, false, false, false);
                }
            }
        }
        if !guard {
            self.leave(mark);
        }
    }

    /// Binds the names of the pattern `p`, which the value `v` matches;
    /// `declares`: a plain name in it is a variable's.
    fn swift_pattern(&mut self, p: Node<'a>, v: u32, declares: bool) {
        let parts = all(p);
        let mut declares = declares;
        let mut v = v;
        let mut tuple = false;
        // `.a(let x)`, `Kind.a(let x)`: what the case holds is not followed.
        let mut held = false;
        for k in &parts {
            match k.kind() {
                "value_binding_pattern" => declares = true,
                "(" if !held => tuple = true,
                "." | "user_type" if !tuple => held = true,
                "simple_identifier" if !tuple => {
                    held |= p.child_by_field_name("bound_identifier").is_none()
                        && parts.iter().any(|k| k.kind() == "(");
                }
                "?" => v = self.off(v, ElValue::Unwrap(v)),
                "as" | "as_operator" => {
                    let (_, ty) = self.cast(p);
                    v = self.given(ty);
                    held = false;
                }
                _ => {}
            }
        }
        if held {
            // `.some(let x)`.
            let some = child(p, "simple_identifier").map(|k| self.text(k));
            v = match some {
                Some("some") => self.off(v, ElValue::Unwrap(v)),
                _ => EL_NONE,
            };
        }
        if let Some(name) = p.child_by_field_name("bound_identifier") {
            self.bind(self.text(name), v);
            return;
        }
        let mut place = 0;
        let mut label = None;
        for (i, k) in parts.iter().enumerate() {
            match k.kind() {
                "pattern" => {
                    let of = if held || !tuple {
                        v
                    } else if let Some(label) = label.take() {
                        self.part(v, label)
                    } else {
                        self.off(v, ElValue::Part(v, place))
                    };
                    place += 1;
                    self.swift_pattern(*k, of, declares);
                }
                "simple_identifier" if tuple && !held => {
                    if parts.get(i + 1).is_some_and(|n| n.kind() == ":") {
                        label = Some(self.text(*k));
                    }
                }
                "simple_identifier" if declares && !held => {
                    self.bind(self.text(*k), v);
                }
                _ => {}
            }
        }
    }
}
