//! The Dart walk.

use cgg_core::elements::{EL_NONE, ElDecl, ElShorthand, ElType, ElValue};
use cgg_core::stdlib::element_types::holds;
use tree_sitter::Node;

use super::{MAX_ELEMENTS, Walker, child, kids};
use crate::plugins::dart_headers;
use crate::receiver::{dart_closure_value, dart_type_name};

/// The arrow closure the chain `n` starts with, whose body it goes on with.
fn arrow_head(n: Node<'_>) -> Option<Node<'_>> {
    let mut head = n;
    loop {
        head = match head.kind() {
            "member_expression"
            | "null_aware_member_expression"
            | "index_expression"
            | "null_aware_index_expression" => head.child_by_field_name("object")?,
            "call_expression" | "instantiation_expression" => {
                head.child_by_field_name("function")?
            }
            "null_assertion_expression" => head.child_by_field_name("value")?,
            "function_expression" if head.id() != n.id() => {
                return dart_closure_value(head).map(|_| head);
            }
            _ => return None,
        }
    }
}

/// Brackets and conditions read around a `.make()`.
const MAX_SHORTHANDS: u32 = 24;

fn is_async(body: Option<Node>) -> bool {
    body.and_then(|b| b.child(0))
        .is_some_and(|k| matches!(k.kind(), "async" | "async*" | "sync*" | "sync"))
}

impl<'a> Walker<'a> {
    pub(super) fn dart_file(&mut self, root: Node<'a>) {
        for k in kids(root) {
            self.dart_declares(k);
        }
        self.dart_all(root);
    }

    // ---- declarations ----

    /// The names and types the member or file-level declaration `n` adds to
    /// what is around it.
    fn dart_declares(&mut self, n: Node<'a>) {
        match n.kind() {
            "function_declaration"
            | "getter_declaration"
            | "method_declaration"
            | "external_getter_declaration"
            | "external_function_declaration" => {
                if let Some(sig) = n.child_by_field_name("signature") {
                    self.dart_signature(sig);
                }
            }
            "class_member" => {
                for k in kids(n) {
                    self.dart_declares(k);
                }
            }
            "declaration" | "top_level_variable_declaration" => {
                let mut ty = None;
                for k in kids(n) {
                    match k.kind() {
                        "type" => ty = Some(k),
                        "function_signature" | "getter_signature" => {
                            self.dart_signature(k);
                        }
                        "initialized_identifier_list"
                        | "static_final_declaration_list"
                        | "identifier_list" => {
                            for item in kids(k) {
                                let name =
                                    item.child_by_field_name("name").unwrap_or(item);
                                let ty = match ty {
                                    Some(t) => self.declared(self.text(t), &[]),
                                    None => item
                                        .child_by_field_name("value")
                                        .map_or(ElType::Unknown, |v| self.dart_built(v)),
                                };
                                self.declares(self.text(name), ty);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "enum_constant" => {
                let own = self.path.last().cloned().unwrap_or_default();
                if let Some(name) = n.child_by_field_name("name") {
                    self.declares(self.text(name), ElType::Named(own, Vec::new()));
                }
            }
            _ => {}
        }
    }

    fn dart_signature(&mut self, sig: Node<'a>) {
        let sig = match sig.kind() {
            "method_signature" => match kids(sig).into_iter().next() {
                Some(s) => s,
                None => return,
            },
            _ => sig,
        };
        let own = self.dart_type_params(sig);
        let ty = sig
            .child_by_field_name("return_type")
            .map_or(ElType::Unknown, |t| self.declared(self.text(t), &own));
        let name = sig.child_by_field_name("name").map_or("", |n| self.text(n));
        match sig.kind() {
            "function_signature" => self.declares(name, ElType::Function(Box::new(ty))),
            "getter_signature" => self.declares(name, ty),
            "operator_signature" => {
                let op = sig.child_by_field_name("operator");
                if op.is_some_and(|o| self.text(o) == "[]") {
                    self.declares("[]", ElType::Function(Box::new(ty)));
                }
            }
            _ => {}
        }
    }

    fn dart_type_params(&self, n: Node<'a>) -> Vec<(String, ElType)> {
        let Some(list) = child(n, "type_parameters") else {
            return Vec::new();
        };
        kids(list)
            .into_iter()
            .filter_map(|p| {
                let name = p.child_by_field_name("name")?;
                let bound = p.child_by_field_name("bound");
                let bound = bound.map_or(ElType::Unknown, |b| self.ty(self.text(b)));
                Some((self.text(name).to_string(), bound))
            })
            .collect()
    }

    fn dart_class(&mut self, n: Node<'a>) {
        let mut decl = ElDecl {
            params: self.dart_type_params(n),
            ..ElDecl::default()
        };
        let mut name = n.child_by_field_name("name");
        let mut applies = Vec::new();
        if let Some(a) = child(n, "mixin_application_class") {
            name = a.named_child(0);
            decl.params = self.dart_type_params(a);
            let applied = child(a, "mixin_application").map_or("", |m| self.text(m));
            let (base, mixins) = applied.split_once(" with ").unwrap_or((applied, ""));
            let base = super::parse("dart", base);
            let mixins = dart_headers::pieces(mixins, true);
            applies.push(base.clone());
            applies.extend(mixins.iter().map(|m| super::parse("dart", m)));
            if let (Some(name), ElType::Named(..)) = (name, &base) {
                let name = self.text(name).to_string();
                self.out.applications.push((name, base));
            }
        }
        if let Some(e) = name.filter(|e| e.kind() == "extension_type_name") {
            name = e.named_child(0);
            decl.params = self.dart_type_params(e);
        }
        let body = n.child_by_field_name("body");
        let src = self.src;
        let written = |from: usize, to: usize| {
            src.get(from..to)
                .and_then(|s| std::str::from_utf8(s).ok())
                .unwrap_or("")
        };
        let mut fields = Vec::new();
        if n.kind() == "extension_declaration" {
            name = None;
            if let Some(on) = n.child_by_field_name("class") {
                decl.on = parse_on(self, self.text(on), &decl.params);
            }
        } else if let Some(name) = name {
            let mut from =
                child(n, "type_parameters").map_or(name.end_byte(), |t| t.end_byte());
            let primary = dart_headers::primary(src, name.end_byte())
                .filter(|p| !p.params.is_empty());
            let bases = match &primary {
                Some(p) => {
                    fields = p.fields(src);
                    from = p.params.end;
                    p.bases(src)
                }
                None => Vec::new(),
            };
            if let Some(r) = n.child_by_field_name("representation") {
                from = r.end_byte();
                let part = |f: &str| r.child_by_field_name(f).map(|t| self.text(t));
                if let Some((name, ty)) = part("name").zip(part("type")) {
                    fields.push((name.to_string(), ty.to_string()));
                }
            }
            let header = body.map_or("", |b| written(from, b.start_byte()));
            let header = dart_headers::pieces(header, true);
            decl.bases = bases
                .iter()
                .chain(&header)
                .map(|b| super::parse("dart", b.strip_prefix("on ").unwrap_or(b)))
                .chain(applies)
                .filter(|b| *b != ElType::Unknown)
                .collect();
        }
        let name = name.map_or("", |n| self.text(n));
        decl.name = name.to_string();
        let is_enum = n.kind() == "enum_declaration";
        self.within(decl, name, |w| {
            for (field, ty) in fields {
                let ty = w.declared(&ty, &[]);
                w.declares(&field, ty);
            }
            if is_enum {
                let own = ElType::Named(name.to_string(), Vec::new());
                w.declares("values", ElType::Named("List".into(), vec![own]));
            }
            if let Some(body) = body {
                for k in kids(body) {
                    w.dart_declares(k);
                }
                w.dart_all(body);
            }
        });
    }

    /// The type a value has whatever is around it: `<A>[]`, `Foo()`.
    fn dart_built(&self, v: Node<'a>) -> ElType {
        let list = |name: &str, args: Vec<ElType>| ElType::Named(name.to_string(), args);
        match v.kind() {
            "list_literal" | "set_or_map_literal" => {
                let items = kids(v);
                let args = items.iter().find(|k| k.kind() == "type_arguments");
                let set = v.kind() != "list_literal";
                if let Some(args) = args {
                    let args = self.dart_types(*args);
                    let name = match (set, args.len()) {
                        (false, _) => "List",
                        (true, 1) => "Set",
                        _ => "Map",
                    };
                    return list(name, args);
                }
                if set || items.len() > MAX_ELEMENTS {
                    return ElType::Unknown;
                }
                let mut of = items.into_iter().map(|k| self.dart_built(k));
                match of.next() {
                    Some(first) if first != ElType::Unknown && of.all(|t| t == first) => {
                        list("List", vec![first])
                    }
                    _ => ElType::Unknown,
                }
            }
            "call_expression" => {
                let Some(mut f) = v.child_by_field_name("function") else {
                    return ElType::Unknown;
                };
                let mut args = Vec::new();
                if f.kind() == "instantiation_expression" {
                    if let Some(a) = f.child_by_field_name("type_arguments") {
                        args = self.dart_types(a);
                    }
                    f = f.child_by_field_name("function").unwrap_or(f);
                }
                let name = self.text(f);
                if f.kind() == "identifier" && dart_type_name(name) {
                    list(name, args)
                } else {
                    ElType::Unknown
                }
            }
            "const_object_expression" | "new_expression" => {
                let named = v.child_by_field_name("constructor").is_some();
                let ty = v.child_by_field_name("type").filter(|_| !named);
                ty.map_or(ElType::Unknown, |t| self.declared(self.text(t), &[]))
            }
            _ => ElType::Unknown,
        }
    }

    fn dart_types(&self, args: Node<'a>) -> Vec<ElType> {
        let args = kids(args).into_iter();
        args.map(|a| super::parse("dart", self.text(a))).collect()
    }

    fn dart_alias(&mut self, n: Node<'a>) {
        let parts = kids(n);
        let name = parts.iter().find(|k| k.kind() == "type_identifier");
        let ty = parts.iter().rfind(|k| k.kind() == "type");
        if child(n, "formal_parameter_list").is_none()
            && let Some((name, ty)) = name.zip(ty)
        {
            let params = self.dart_type_params(n);
            let ty = super::parse("dart", self.text(*ty));
            self.out.aliases.push((
                self.text(*name).to_string(),
                params.into_iter().map(|(n, _)| n).collect(),
                ty,
            ));
        }
    }

    // ---- functions ----

    fn dart_params(&mut self, list: Node<'a>, given: u32) {
        let mut params = Vec::new();
        for k in kids(list) {
            match k.kind() {
                "formal_parameter" => params.push(k),
                "optional_formal_parameters" => {
                    for p in kids(k) {
                        if p.kind() == "formal_parameter" {
                            params.push(p);
                        } else {
                            // A default value.
                            self.dart(p);
                        }
                    }
                }
                _ => {}
            }
        }
        let n = params.len() as u32;
        for (i, p) in params.into_iter().enumerate() {
            let parts = kids(p);
            let ty = parts.iter().find(|k| k.kind() == "type");
            let name = p.child_by_field_name("name");
            // `this.x` and `super.x` are read as the field.
            let Some(name) =
                name.or_else(|| parts.iter().copied().find(|k| k.kind() == "identifier"))
            else {
                continue;
            };
            let v = match ty {
                // `A cb(int x)` is a function.
                _ if parts.iter().any(|k| k.kind() == "formal_parameter_list") => EL_NONE,
                Some(t) => {
                    let ty = self.ty(self.text(*t));
                    self.of(ty)
                }
                None => self.off(given, ElValue::Param(given, i as u32, n)),
            };
            self.bind(self.text(name), v);
        }
    }

    fn dart_function(&mut self, n: Node<'a>) {
        let sig = n
            .child_by_field_name("signature")
            .or_else(|| child(n, "function_signature"));
        let sigs = match sig {
            Some(s) if s.kind() == "method_signature" => kids(s),
            Some(s) => vec![s],
            // `K(A a) : b = a.b;`
            None => kids(n),
        };
        if n.kind() == "local_function_declaration"
            && let Some(sig) = sigs.first()
            && let Some(name) = sig.child_by_field_name("name")
        {
            let own = self.dart_type_params(*sig);
            let ty =
                sig.child_by_field_name("return_type")
                    .map_or(ElType::Unknown, |t| {
                        let ty = self.declared(self.text(t), &own);
                        let mut ty = ty;
                        self.bounded(&mut ty);
                        ty
                    });
            let v = self.of(ElType::Function(Box::new(ty)));
            self.bind(self.text(name), v);
        }
        let mark = self.enter();
        self.in_function += 1;
        for s in sigs {
            if s.kind() == "initializers" {
                self.dart_all(s);
                continue;
            }
            self.types.extend(self.dart_type_params(s));
            let mut c = s.walk();
            let lists: Vec<Node<'a>> = s
                .children_by_field_name("parameters", &mut c)
                .filter(|p| p.kind() == "formal_parameter_list")
                .collect();
            for l in lists {
                self.dart_params(l, EL_NONE);
            }
        }
        let body = n
            .child_by_field_name("body")
            .or_else(|| child(n, "function_body"));
        if let Some(body) = body {
            self.returns.push(None);
            self.dart_all(body);
            self.returns.pop();
        }
        self.in_function -= 1;
        self.leave(mark);
    }

    /// Reads the closure `f`, handed to the callee `given`; what it returns.
    fn dart_closure(&mut self, f: Node<'a>, given: u32) -> u32 {
        let mark = self.enter();
        self.in_function += 1;
        self.types.extend(self.dart_type_params(f));
        if let Some(list) = f.child_by_field_name("parameters") {
            self.dart_params(list, given);
        }
        let body = f.child_by_field_name("body");
        self.returns.push(None);
        let mut v = EL_NONE;
        let mut arrow = false;
        for k in body.map_or_else(Vec::new, kids) {
            arrow |= k.kind() != "block";
            self.dart_next(k, &mut v);
        }
        let returned = self.returns.pop().flatten().unwrap_or(EL_NONE);
        self.in_function -= 1;
        self.leave(mark);
        match is_async(body) {
            true => EL_NONE,
            false if arrow => v,
            false => returned,
        }
    }

    /// Reads the chain `n`, which goes on with the body of the arrow closure
    /// `f` it starts with; what the closure returns.
    fn dart_arrow(&mut self, n: Node<'a>, f: Node<'a>, given: u32) -> u32 {
        let mark = self.enter();
        self.in_function += 1;
        self.types.extend(self.dart_type_params(f));
        if let Some(list) = f.child_by_field_name("parameters") {
            self.dart_params(list, given);
        }
        let around = (self.head, self.tail);
        let tail = dart_closure_value(f).map(|t| t.id());
        self.head = Some(f.id());
        self.tail = tail.map(|t| (t, EL_NONE));
        self.returns.push(None);
        let v = self.dart_on(n);
        self.returns.pop();
        (self.head, self.tail) = around;
        self.in_function -= 1;
        self.leave(mark);
        let body = f.child_by_field_name("body");
        let whole = body.and_then(|b| b.named_child(0)).map(|b| b.id());
        if whole == tail && !is_async(body) {
            v
        } else {
            EL_NONE
        }
    }

    /// Reads an argument of the callee `given`: what it returns when it is a
    /// closure, else its value.
    fn dart_argument(&mut self, a: Node<'a>, given: u32) -> (bool, u32) {
        if a.kind() == "function_expression" {
            return (true, self.dart_closure(a, given));
        }
        match self.starts_arrow(a) {
            Some(f) => (true, self.dart_arrow(a, f, given)),
            None => (false, self.dart(a)),
        }
    }

    /// Notes each `.make()` the expression `value` may be, where the value
    /// `of` is expected.
    fn dart_expected(&mut self, value: Node<'a>, of: u32, depth: u32) {
        if of == EL_NONE || depth > MAX_SHORTHANDS {
            return;
        }
        let first = self.src.get(value.start_byte());
        match value.kind() {
            "parenthesized_expression" | "if_null_expression" => {
                for k in kids(value) {
                    self.dart_expected(k, of, depth + 1);
                }
            }
            "conditional_expression" => {
                for f in ["consequence", "alternative"] {
                    if let Some(k) = value.child_by_field_name(f) {
                        self.dart_expected(k, of, depth + 1);
                    }
                }
            }
            "list_literal" | "set_or_map_literal" => {
                let items = kids(value);
                if items.iter().any(|k| k.kind() == "type_arguments") {
                    return;
                }
                for k in items {
                    let value = match k.kind() {
                        "pair" => k.child_by_field_name("value"),
                        _ => Some(k),
                    };
                    let Some(v) = value.filter(|v| self.may_be_shorthand(*v)) else {
                        continue;
                    };
                    let part = match k.kind() {
                        "pair" => self.push(ElValue::Index(of, false)),
                        _ => self.push(ElValue::Element(of, false)),
                    };
                    self.dart_expected(v, part, depth + 1);
                }
            }
            // The head of `.make().next.go()`, or `const .make(1)`.
            _ if matches!(first, Some(b'.' | b'c')) => {
                let mut n = value;
                let mut called = false;
                while n.kind() != "static_member_shorthand" {
                    called = n.kind() == "call_expression";
                    let next = match n.kind() {
                        "call_expression" => n.child_by_field_name("function"),
                        "member_expression" | "null_aware_member_expression" => {
                            n.child_by_field_name("object")
                        }
                        "null_assertion_expression" => n.child_by_field_name("value"),
                        _ => None,
                    };
                    let Some(next) = next else { return };
                    n = next;
                }
                if !called && child(n, "arguments").is_none() {
                    return;
                }
                let name = child(n, "identifier").map_or("new", |k| self.text(k));
                self.out.shorthands.push(ElShorthand {
                    site_byte: n.start_byte() as u32,
                    site_line: n.start_position().row as u32 + 1,
                    name: name.to_string(),
                    of,
                });
            }
            _ => {}
        }
    }

    /// Whether [`Self::dart_expected`] may find one in `value`.
    fn may_be_shorthand(&self, value: Node<'a>) -> bool {
        self.src.get(value.start_byte()) == Some(&b'.')
            || matches!(
                value.kind(),
                "parenthesized_expression"
                    | "if_null_expression"
                    | "conditional_expression"
                    | "list_literal"
                    | "set_or_map_literal"
                    | "static_member_shorthand"
            )
    }

    fn starts_arrow(&self, n: Node<'a>) -> Option<Node<'a>> {
        let first = self.src.get(n.start_byte());
        if !matches!(first, Some(b'(' | b'<')) {
            return None;
        }
        arrow_head(n)
    }

    // ---- values ----

    fn dart_all(&mut self, n: Node<'a>) {
        let mut v = EL_NONE;
        for k in kids(n) {
            self.dart_next(k, &mut v);
        }
    }

    /// Reads `k`, the sibling after the one with the value `last`.
    fn dart_next(&mut self, k: Node<'a>, last: &mut u32) {
        if k.kind() == "cascade_section" {
            let around = std::mem::replace(&mut self.cascade, *last);
            self.dart_all(k);
            self.cascade = around;
        } else {
            *last = self.dart(k);
        }
    }

    /// Reads `node` and what is in it; returns the value it is.
    fn dart(&mut self, n: Node<'a>) -> u32 {
        if let Some(f) = self.starts_arrow(n) {
            self.dart_arrow(n, f, EL_NONE);
            return EL_NONE;
        }
        let v = self.dart_on(n);
        if let Some((id, value)) = &mut self.tail
            && *id == n.id()
        {
            *value = v;
        }
        v
    }

    /// The same, of the start of a chain.
    fn dart_on(&mut self, n: Node<'a>) -> u32 {
        let field = |f: &str| n.child_by_field_name(f);
        match n.kind() {
            "annotation"
            | "type"
            | "type_arguments"
            | "type_parameters"
            | "label"
            | "import_or_export"
            | "part_directive"
            | "part_of_directive"
            | "library_name"
            | "static_member_shorthand" => EL_NONE,
            "identifier" => self.name(self.text(n)),
            "this" | "super" => self.this(),
            "string_literal" => {
                self.dart_all(n);
                self.of(ElType::Named("String".into(), Vec::new()))
            }
            "member_expression" | "null_aware_member_expression" => self.dart_member(n).1,
            "index_expression" | "null_aware_index_expression" => {
                let on = field("object").map_or(EL_NONE, |o| self.dart_on_child(o));
                if let Some(i) = field("index") {
                    self.dart(i);
                }
                self.off(on, ElValue::Index(on, false))
            }
            "null_assertion_expression" => {
                field("value").map_or(EL_NONE, |o| self.dart_on_child(o))
            }
            "instantiation_expression" => {
                let on = field("function").map_or(EL_NONE, |o| self.dart_on_child(o));
                match field("type_arguments").map(|a| self.dart_types(a)) {
                    Some(mut args) => {
                        args.iter_mut().for_each(|a| self.bounded(a));
                        self.off(on, ElValue::Applied(on, args, self.decl))
                    }
                    None => on,
                }
            }
            "call_expression" => self.dart_call(n),
            "function_expression" => {
                if self.head == Some(n.id()) {
                    if let Some(body) = n.child_by_field_name("body") {
                        self.dart_all(body);
                    }
                    return self.tail.map_or(EL_NONE, |(_, v)| v);
                }
                self.dart_closure(n, EL_NONE);
                EL_NONE
            }
            "parenthesized_expression" => {
                let mut v = EL_NONE;
                for k in kids(n) {
                    self.dart_next(k, &mut v);
                }
                v
            }
            "unary_expression" => {
                let mut v = EL_NONE;
                for k in kids(n) {
                    self.dart_next(k, &mut v);
                }
                // `await` stands in one alone.
                let awaits = n.named_child(0).filter(|_| n.child_count() == 1);
                if awaits.is_some_and(|k| k.kind() == "await_expression") {
                    v
                } else {
                    EL_NONE
                }
            }
            "await_expression" => {
                let mut v = EL_NONE;
                for k in kids(n) {
                    self.dart_next(k, &mut v);
                }
                self.off(v, ElValue::Await(v))
            }
            "conditional_expression" => {
                if let Some(c) = n.named_child(0) {
                    self.dart(c);
                }
                let a = field("consequence").map_or(EL_NONE, |k| self.dart(k));
                let b = field("alternative").map_or(EL_NONE, |k| self.dart(k));
                self.either(a, b)
            }
            "if_null_expression" => {
                let parts: Vec<u32> = kids(n).into_iter().map(|k| self.dart(k)).collect();
                match parts[..] {
                    [a, b] => self.either(a, b),
                    _ => EL_NONE,
                }
            }
            "additive_expression" => {
                let parts: Vec<u32> = kids(n).into_iter().map(|k| self.dart(k)).collect();
                match parts[..] {
                    [a, b] if self.text(n).contains('+') => self.either(a, b),
                    _ => EL_NONE,
                }
            }
            "type_cast_expression" => {
                let mut ty = ElType::Unknown;
                for k in kids(n) {
                    if k.kind() == "type_cast" {
                        let t = self.text(k);
                        ty = self.ty(t.strip_prefix("as").unwrap_or(t));
                    } else {
                        self.dart(k);
                    }
                }
                self.of(ty)
            }
            "const_object_expression" | "new_expression" => {
                let named = field("constructor").is_some();
                let ty = field("type").map_or("", |t| self.text(t));
                if let Some(a) = field("arguments") {
                    let mut path = ty.split('<').next().unwrap_or(ty).split('.');
                    let mut callee = self.name(path.next().unwrap_or("").trim());
                    let named = field("constructor").map(|c| self.text(c));
                    for part in path.chain(named) {
                        callee = self.member(callee, part.trim());
                    }
                    self.dart_arguments(a, callee);
                }
                // `const Foo.of(1)` may be written as a type's path.
                let last = ty.split('<').next().unwrap_or(ty);
                let last = last.rsplit('.').next().unwrap_or(last);
                if named || !dart_type_name(last) {
                    return EL_NONE;
                }
                let ty = self.ty(ty);
                self.of(ty)
            }
            "list_literal" | "set_or_map_literal" => self.dart_literal(n),
            "record_literal" => {
                let mut parts = Vec::new();
                for f in kids(n) {
                    let label = child(f, "label").map_or("", |l| self.text(l));
                    let mut v = EL_NONE;
                    for k in kids(f) {
                        self.dart_next(k, &mut v);
                    }
                    let label = label.trim_end_matches(':').trim();
                    parts.push((label.to_string(), v));
                }
                self.push(ElValue::Tuple(parts))
            }
            "assignable_expression" => match field("property") {
                Some(_) => self.dart_member(n).1,
                None if field("index").is_some() => {
                    let on = field("object").map_or(EL_NONE, |o| self.dart_on_child(o));
                    if let Some(i) = field("index") {
                        self.dart(i);
                    }
                    self.off(on, ElValue::Index(on, false))
                }
                None => n.named_child(0).map_or(EL_NONE, |k| self.dart_on_child(k)),
            },
            "equality_expression" => {
                let mut sides = Vec::new();
                for k in kids(n) {
                    if let [left] = sides[..]
                        && self.may_be_shorthand(k)
                    {
                        self.dart_expected(k, left, 0);
                    }
                    let v = self.dart(k);
                    sides.push(v);
                }
                EL_NONE
            }
            "assignment_expression" => {
                if let (Some(left), Some(right)) = (field("left"), field("right"))
                    && self.may_be_shorthand(right)
                {
                    let on = self.dart(left);
                    self.dart_expected(right, on, 0);
                    self.dart(right);
                    return EL_NONE;
                }
                let mut v = EL_NONE;
                for k in kids(n) {
                    self.dart_next(k, &mut v);
                }
                v
            }
            "return_statement" => {
                let mut v = EL_NONE;
                for k in kids(n) {
                    self.dart_next(k, &mut v);
                }
                self.give_back(v);
                EL_NONE
            }
            "cascade_selector" => {
                let on = self.cascade;
                match n.named_child(0) {
                    Some(k)
                        if k.kind() == "identifier"
                            && k.byte_range() == n.byte_range() =>
                    {
                        self.member(on, self.text(k))
                    }
                    _ => {
                        self.dart_all(n);
                        self.off(on, ElValue::Index(on, false))
                    }
                }
            }
            "cascade_member_expression" | "cascade_null_aware_member_expression" => {
                self.dart_member(n).1
            }
            "cascade_index_expression" | "cascade_null_aware_index_expression" => {
                let on = field("object").map_or(EL_NONE, |o| self.dart_on(o));
                if let Some(i) = field("index") {
                    self.dart(i);
                }
                self.off(on, ElValue::Index(on, false))
            }
            "cascade_null_assertion_expression" => {
                field("value").map_or(EL_NONE, |o| self.dart_on(o))
            }
            "cascade_call_expression" => self.dart_call(n),
            _ => {
                self.dart_statement(n);
                EL_NONE
            }
        }
    }

    /// The start of a chain, whose value a closure's tail may want.
    fn dart_on_child(&mut self, n: Node<'a>) -> u32 {
        let v = self.dart_on(n);
        if let Some((id, value)) = &mut self.tail
            && *id == n.id()
        {
            *value = v;
        }
        v
    }

    /// What a member is read off, and the member.
    fn dart_member(&mut self, n: Node<'a>) -> (u32, u32) {
        let on = n.child_by_field_name("object").or_else(|| n.child(0));
        let on = on.map_or(EL_NONE, |o| self.dart_on_child(o));
        let name = n.child_by_field_name("property");
        (on, self.member(on, name.map_or("", |p| self.text(p))))
    }

    fn dart_call(&mut self, n: Node<'a>) -> u32 {
        let mut types = n.child_by_field_name("type_arguments");
        // `..add(x)`.
        let direct = n.child_by_field_name("property");
        let function = n.child_by_field_name("function").map(|f| {
            if f.kind() == "instantiation_expression" {
                types = f.child_by_field_name("type_arguments");
                f.child_by_field_name("function").unwrap_or(f)
            } else {
                f
            }
        });
        let mut called = None;
        let mut callee = match (direct, function) {
            (Some(p), _) => {
                let on = self.cascade;
                called = Some((self.text(p), on));
                self.member(on, self.text(p))
            }
            (None, Some(f)) if f.kind().ends_with("member_expression") => {
                let (on, member) = self.dart_member(f);
                let name = f.child_by_field_name("property");
                called = name.map(|p| (self.text(p), on));
                member
            }
            (None, Some(f)) => self.dart_on_child(f),
            _ => EL_NONE,
        };
        if let Some((name, on)) = called {
            self.site(n.start_byte(), name, on);
        }
        if let Some(t) = types.filter(|_| callee != EL_NONE) {
            let mut args = self.dart_types(t);
            args.iter_mut().for_each(|a| self.bounded(a));
            callee = self.push(ElValue::Applied(callee, args, self.decl));
        }
        let args = n.child_by_field_name("arguments");
        let (closure, first) = args.map_or((EL_NONE, EL_NONE), |a| {
            let around = std::mem::replace(&mut self.cascade, EL_NONE);
            let read = self.dart_arguments(a, callee);
            self.cascade = around;
            read
        });
        self.off(callee, ElValue::Call(callee, closure, first, false))
    }

    /// What the first closure among the arguments returns, and the first
    /// other argument.
    fn dart_arguments(&mut self, args: Node<'a>, callee: u32) -> (u32, u32) {
        let mut closure = None;
        let mut first = None;
        let mut last = EL_NONE;
        let mut place = 0;
        for a in kids(args) {
            if a.kind() == "cascade_section" {
                self.dart_next(a, &mut last);
                continue;
            }
            let named = a.kind() == "named_argument";
            let mut parts = if named { kids(a) } else { vec![a] }.into_iter();
            let Some(value) = parts.find(|k| k.kind() != "label") else {
                continue;
            };
            if callee != EL_NONE && self.may_be_shorthand(value) {
                let label = child(a, "label").filter(|_| named);
                let label = label.map_or("", |l| self.text(l));
                let label = label.trim_end_matches(':').trim().to_string();
                let of = self.push(ElValue::Argument(callee, place, label));
                self.dart_expected(value, of, 0);
            }
            place += u32::from(!named);
            let (is_closure, v) = self.dart_argument(value, callee);
            last = v;
            for k in parts {
                self.dart_next(k, &mut last);
            }
            if is_closure {
                last = EL_NONE;
            }
            if !named {
                let slot = if is_closure { &mut closure } else { &mut first };
                slot.get_or_insert(v);
            }
        }
        (closure.unwrap_or(EL_NONE), first.unwrap_or(EL_NONE))
    }

    fn dart_literal(&mut self, n: Node<'a>) -> u32 {
        let mut ty = None;
        let mut values = Vec::new();
        let mut pairs: Option<(u32, u32)> = None;
        let mut last = EL_NONE;
        let mut others = false;
        for k in kids(n) {
            match k.kind() {
                "type_arguments" => {
                    let mut args = self.dart_types(k);
                    args.iter_mut().for_each(|a| self.bounded(a));
                    let name = match (n.kind(), args.len()) {
                        ("list_literal", _) => "List",
                        (_, 1) => "Set",
                        _ => "Map",
                    };
                    ty = Some(ElType::Named(name.into(), args));
                }
                "cascade_section" => self.dart_next(k, &mut last),
                "spread_element" => {
                    let v = k.child_by_field_name("value");
                    let v = v.map_or(EL_NONE, |v| self.dart(v));
                    let v = self.off(v, ElValue::Spread(v));
                    values.push(v);
                }
                "pair" => {
                    self.dart_item(k, ty.clone());
                    let mut side =
                        |f| k.child_by_field_name(f).map_or(EL_NONE, |v| self.dart(v));
                    let pair = (side("key"), side("value"));
                    pairs = Some(match pairs {
                        None => pair,
                        Some(p) => (self.either(p.0, pair.0), self.either(p.1, pair.1)),
                    });
                }
                "for_element" => {
                    let v = self.dart_for(k);
                    values.push(v);
                }
                "if_element" => {
                    let mark = self.enter();
                    self.dart_if(k);
                    self.leave(mark);
                    others = true;
                }
                _ => {
                    self.dart_item(k, ty.clone());
                    last = self.dart(k);
                    values.push(last);
                }
            }
        }
        if let Some(ty) = ty {
            return self.of(ty);
        }
        if n.kind() != "list_literal" && (pairs.is_some() || values.is_empty()) {
            return match pairs {
                Some((k, v)) if !others && values.is_empty() => {
                    self.push(ElValue::Dict(k, v))
                }
                _ => EL_NONE,
            };
        }
        if others || values.len() > MAX_ELEMENTS || values.contains(&EL_NONE) {
            return EL_NONE;
        }
        self.push(ElValue::List(values, n.kind() != "list_literal"))
    }

    /// Reads the item `k` of a literal written with its type for `.make()`.
    fn dart_item(&mut self, k: Node<'a>, ty: Option<ElType>) {
        let value = match k.kind() {
            "pair" => k.child_by_field_name("value"),
            _ => Some(k),
        };
        if let Some(ElType::Named(_, args)) = ty
            && let Some(value) = value.filter(|v| self.may_be_shorthand(*v))
            && let Some(of) = args.last()
        {
            let of = self.of(of.clone());
            self.dart_expected(value, of, 0);
        }
    }

    // ---- statements ----

    fn dart_statement(&mut self, n: Node<'a>) {
        match n.kind() {
            "class_declaration"
            | "mixin_declaration"
            | "enum_declaration"
            | "extension_declaration"
            | "extension_type_declaration" => self.dart_class(n),
            "type_alias" => self.dart_alias(n),
            "function_declaration"
            | "local_function_declaration"
            | "method_declaration"
            | "getter_declaration"
            | "setter_declaration" => self.dart_function(n),
            "declaration"
                if kids(n)
                    .iter()
                    .any(|k| k.kind().ends_with("constructor_signature")) =>
            {
                self.dart_function(n);
            }
            "switch_expression" | "switch_statement" => self.dart_switch(n),
            "block" | "try_statement" => {
                let mark = self.enter();
                self.dart_all(n);
                self.leave(mark);
            }
            "catch_clause" => {
                for f in ["exception", "stack_trace"] {
                    if let Some(k) = n.child_by_field_name(f) {
                        self.bind(self.text(k), EL_NONE);
                    }
                }
            }
            "for_statement" | "for_element" => {
                self.dart_for(n);
            }
            "if_statement" | "if_element" => {
                let mark = self.enter();
                self.dart_if(n);
                self.leave(mark);
            }
            "initialized_variable_definition" => self.dart_variables(n),
            "initialized_identifier" | "static_final_declaration"
                if n.child_by_field_name("value").is_some() =>
            {
                let mut v = EL_NONE;
                for k in kids(n).into_iter().skip(1) {
                    self.dart_next(k, &mut v);
                }
            }
            "initialized_identifier" | "identifier_list" => {}
            "pattern_variable_declaration" => {
                let mut pattern = None;
                let mut v = EL_NONE;
                for k in kids(n) {
                    if pattern.is_none() {
                        pattern = Some(k);
                    } else {
                        self.dart_next(k, &mut v);
                    }
                }
                if let Some(p) = pattern {
                    self.dart_pattern(p, v, true);
                }
            }
            _ => self.dart_all(n),
        }
    }

    fn dart_variables(&mut self, n: Node<'a>) {
        let mut ty = None;
        let mut name = None;
        let mut v = EL_NONE;
        let typed = |w: &mut Self, ty: Option<Node<'a>>, v: u32| match ty {
            Some(t) => {
                let ty = w.ty(w.text(t));
                w.of(ty)
            }
            None => v,
        };
        for k in kids(n) {
            match k.kind() {
                "annotation" => {}
                "type" => ty = Some(k),
                "initialized_identifier" => {
                    // The first variable's value is over.
                    if let Some(first) = name.take() {
                        let v = typed(self, ty, v);
                        self.bind(first, v);
                    }
                    let mut v = EL_NONE;
                    let mut parts = kids(k).into_iter();
                    let Some(other) = parts.next() else { continue };
                    for p in parts {
                        self.dart_next(p, &mut v);
                    }
                    let v = typed(self, ty, v);
                    self.bind(self.text(other), v);
                }
                "identifier" if name.is_none() && v == EL_NONE => {
                    name = Some(self.text(k));
                    // `x = x` reads what is around.
                }
                _ => {
                    // `Color c = .make()` is the plugin's own to read.
                    let list = matches!(k.kind(), "list_literal" | "set_or_map_literal");
                    if let Some(t) = ty.filter(|_| list) {
                        let ty = self.ty(self.text(t));
                        let of = self.of(ty);
                        self.dart_expected(k, of, 0);
                    }
                    self.dart_next(k, &mut v);
                }
            }
        }
        if let Some(first) = name {
            let v = typed(self, ty, v);
            self.bind(first, v);
        }
    }

    /// Reads a loop; the value the body of one in a literal is.
    fn dart_for(&mut self, n: Node<'a>) -> u32 {
        let mark = self.enter();
        let mut c = n.walk();
        let await_for = n.child(0).is_some_and(|k| k.kind() == "await");
        let each = n.children(&mut c).any(|k| k.kind() == "in");
        let body = n.child_by_field_name("body");
        if each {
            let on = n.child_by_field_name("value");
            let mut v = on.map_or(EL_NONE, |o| self.dart(o));
            v = self.off(v, ElValue::Element(v, await_for));
            let parts = kids(n);
            if let Some(name) = n.child_by_field_name("name") {
                if let Some(t) = parts.iter().find(|k| k.kind() == "type") {
                    let ty = self.ty(self.text(*t));
                    v = self.of(ty);
                }
                self.bind(self.text(name), v);
            } else if let Some(p) = parts.iter().find(|k| k.kind().ends_with("_pattern"))
            {
                self.dart_pattern(*p, v, true);
            }
        } else {
            for k in kids(n) {
                if Some(k.id()) != body.map(|b| b.id()) {
                    self.dart(k);
                }
            }
        }
        let v = body.map_or(EL_NONE, |b| self.dart(b));
        self.leave(mark);
        v
    }

    fn dart_if(&mut self, n: Node<'a>) {
        let mut v = EL_NONE;
        for k in kids(n) {
            if k.kind().ends_with("_pattern") {
                self.dart_pattern(k, v, false);
            } else {
                self.dart_next(k, &mut v);
            }
        }
    }

    fn dart_switch(&mut self, n: Node<'a>) {
        let on = n.child_by_field_name("condition");
        let on = on.map_or(EL_NONE, |c| self.dart(c));
        let mut c = n.walk();
        let bodies: Vec<Node<'a>> = n
            .children_by_field_name("body", &mut c)
            .filter(|b| b.is_named())
            .collect();
        for b in bodies {
            let cases = if b.kind() == "switch_block" {
                kids(b)
            } else {
                vec![b]
            };
            for case in cases {
                let mark = self.enter();
                let mut v = EL_NONE;
                for (i, k) in kids(case).into_iter().enumerate() {
                    if i == 0 && k.kind().ends_with("_pattern") {
                        self.dart_pattern(k, on, false);
                    } else {
                        self.dart_next(k, &mut v);
                    }
                }
                self.leave(mark);
            }
        }
    }

    /// Binds the names of the pattern `p`, which the value `v` matches;
    /// `declares`: a plain name in it is a variable's.
    fn dart_pattern(&mut self, p: Node<'a>, v: u32, declares: bool) {
        match p.kind() {
            "variable_pattern" => {
                let v = match child(p, "type") {
                    Some(t) => {
                        let ty = self.ty(self.text(t));
                        self.of(ty)
                    }
                    None => v,
                };
                if let Some(name) = p.child_by_field_name("name") {
                    self.bind(self.text(name), v);
                }
            }
            "constant_pattern" => {
                let name = p.named_child(0).filter(|k| k.kind() == "identifier");
                if let Some(name) = name.filter(|_| declares) {
                    self.bind(self.text(name), v);
                }
            }
            "record_pattern" | "object_pattern" => {
                let mut v = v;
                let object = p.kind() == "object_pattern";
                if object
                    && let Some(t) = p.named_child(0).map(|t| self.text(t))
                    && (v == EL_NONE || holds("dart", t).is_none())
                {
                    let ty = self.ty(t);
                    v = self.of(ty);
                }
                let mut place = 0;
                // The label before a part: `a: …`, or empty for `:final a`.
                let mut label: Option<&'a str> = None;
                let mut c = p.walk();
                let parts: Vec<Node<'a>> = p.children(&mut c).collect();
                for k in parts {
                    match k.kind() {
                        ":" => label = Some(""),
                        "label" => {
                            label = Some(self.text(k).trim_end_matches(':').trim());
                        }
                        kind if kind.ends_with("_pattern") => {
                            let of = match label.take() {
                                Some("") => {
                                    let name = own_name(k).map_or("", |n| self.text(n));
                                    self.part(v, name)
                                }
                                Some(l) => self.part(v, l),
                                None if object => EL_NONE,
                                None => {
                                    place += 1;
                                    self.off(v, ElValue::Part(v, place - 1))
                                }
                            };
                            self.dart_pattern(k, of, declares);
                        }
                        _ => {}
                    }
                }
            }
            "list_pattern" => {
                for k in kids(p) {
                    let rest = k.kind() == "rest_pattern";
                    let of = self.off(v, ElValue::Index(v, rest));
                    if rest {
                        for k in kids(k) {
                            self.dart_pattern(k, of, declares);
                        }
                    } else {
                        self.dart_pattern(k, of, declares);
                    }
                }
            }
            "null_check_pattern" | "null_assert_pattern" | "parenthesized_pattern" => {
                for k in kids(p) {
                    self.dart_pattern(k, v, declares);
                }
            }
            _ => {
                for k in kids(p) {
                    if k.kind().ends_with("_pattern") {
                        self.dart_pattern(k, EL_NONE, declares);
                    }
                }
            }
        }
    }
}

/// The variable the pattern `p` is.
fn own_name(p: Node<'_>) -> Option<Node<'_>> {
    let mut p = p;
    for _ in 0..4 {
        match p.kind() {
            "variable_pattern" => return p.child_by_field_name("name"),
            "identifier" => return Some(p),
            _ => p = p.named_child(0)?,
        }
    }
    None
}

/// The type an extension with the type parameters `own` is on, each read as
/// its bound.
fn parse_on(w: &Walker, text: &str, own: &[(String, ElType)]) -> ElType {
    fn bounds(ty: &mut ElType, own: &[(String, ElType)]) {
        if let ElType::Named(name, args) = ty {
            if let Some((_, b)) = own.iter().find(|(n, _)| n == name) {
                *ty = b.clone();
            } else {
                args.iter_mut().for_each(|a| bounds(a, own));
            }
        }
    }
    let mut ty = w.ty(text);
    bounds(&mut ty, own);
    ty
}
