//! C#: what a file declares and the values it calls methods on, in
//! [`CsFacts`].
//!
//! `xs[0].Run()`, `foreach (var x in b.Items) x.Run()` and `b.Get().Run()`
//! are typed by the declarations they are read through. This walk visits
//! each node once and records every value by the ones it is read off, with
//! locals already replaced by what they hold; `cgg_resolve::cs_values`
//! follows them to the declarations.

use std::collections::HashMap;

use cgg_core::csharp::{
    CS_NONE, CsDecl, CsFacts, CsKind, CsMember, CsMethod, CsSite, CsType, CsValue,
};
use tree_sitter::{Node, Tree};

/// Arguments recorded of one call.
const MAX_ARGS: usize = 8;
/// Nesting read of one written type.
const TYPE_DEPTH: u32 = 6;

pub fn collect(tree: &Tree, src: &[u8]) -> CsFacts {
    let mut w = Walker {
        src,
        out: CsFacts::default(),
        owner: CS_NONE,
        type_params: Vec::new(),
        locals: HashMap::new(),
        undo: Vec::new(),
        conditions: Vec::new(),
        names: Vec::new(),
    };
    w.visit(tree.root_node());
    w.out.sites.sort_by_key(|s| s.site_byte);
    w.out.generic_calls.sort_unstable();
    keep_used(&mut w.out, &w.names, src);
    w.out
}

/// Drops the values no site is read off.
fn keep_used(out: &mut CsFacts, names: &[(u32, std::ops::Range<usize>)], src: &[u8]) {
    let mut used = vec![false; out.values.len()];
    for s in &out.sites {
        used[s.on as usize] = true;
    }
    for i in (0..used.len()).rev() {
        if used[i] {
            operands(&mut out.values[i].1, |v| {
                if *v != CS_NONE {
                    used[*v as usize] = true;
                }
            });
        }
    }
    for (i, at) in names.iter().filter(|(i, _)| used[*i as usize]) {
        let text = std::str::from_utf8(&src[at.clone()]).unwrap_or("");
        out.values[*i as usize].1 =
            CsValue::Name(text.split_whitespace().collect::<String>());
    }
    let mut at = vec![CS_NONE; used.len()];
    for (n, i) in (0..used.len()).filter(|i| used[*i]).enumerate() {
        at[i] = n as u32;
    }
    let moved = |v: &mut u32| {
        if *v != CS_NONE {
            *v = at[*v as usize];
        }
    };
    let mut i = 0;
    out.values.retain_mut(|(_, v)| {
        i += 1;
        if used[i - 1] {
            operands(v, moved);
        }
        used[i - 1]
    });
    out.values.shrink_to_fit();
    for s in &mut out.sites {
        moved(&mut s.on);
    }
}

fn operands(v: &mut CsValue, mut f: impl FnMut(&mut u32)) {
    match v {
        CsValue::Null
        | CsValue::Of(_)
        | CsValue::Name(_)
        | CsValue::This
        | CsValue::Base
        | CsValue::Function(_) => {}
        CsValue::Member(a, _)
        | CsValue::LambdaParam(a, ..)
        | CsValue::Out(a, _)
        | CsValue::Invoke(a)
        | CsValue::Index(a)
        | CsValue::Element(a)
        | CsValue::Await(a)
        | CsValue::Part(a, _)
        | CsValue::Many(a) => f(a),
        CsValue::Either(a, b) => {
            f(a);
            f(b);
        }
        CsValue::Callee { on, args, .. } => {
            on.iter_mut().for_each(&mut f);
            args.iter_mut().for_each(f);
        }
        CsValue::Tuple(parts) => parts.iter_mut().for_each(|(_, v)| f(v)),
        CsValue::Call(a, lambdas) => {
            f(a);
            lambdas.iter_mut().for_each(|(_, v)| f(v));
        }
    }
}

struct TypeParam<'a> {
    name: &'a str,
    /// What a signature says for it.
    signature: CsType,
    /// What a value of it can be used as.
    bound: CsType,
}

struct Walker<'a> {
    src: &'a [u8],
    out: CsFacts,
    /// The declaration being walked.
    owner: u32,
    /// Those in scope, innermost last.
    type_params: Vec<TypeParam<'a>>,
    /// What each local in scope holds, and what leaving a scope puts back.
    locals: HashMap<&'a str, u32>,
    undo: Vec<(&'a str, Option<u32>)>,
    /// The values the `?.`s around the node are read off.
    conditions: Vec<u32>,
    /// Where each [`CsValue::Name`] is written, whose text is read once it
    /// is known to be used.
    names: Vec<(u32, std::ops::Range<usize>)>,
}

fn named<'a>(n: Node<'a>) -> Vec<Node<'a>> {
    if n.named_child_count() == 0 {
        return Vec::new();
    }
    let mut c = n.walk();
    n.named_children(&mut c)
        .filter(|n| n.kind() != "comment")
        .collect()
}

fn child<'a>(n: Node<'a>, kind: &str) -> Option<Node<'a>> {
    let mut c = n.walk();
    n.named_children(&mut c).find(|n| n.kind() == kind)
}

fn field<'a>(n: Node<'a>, name: &str) -> Option<Node<'a>> {
    n.child_by_field_name(name)
}

impl<'a> Walker<'a> {
    fn text(&self, n: Node) -> &'a str {
        std::str::from_utf8(&self.src[n.byte_range()]).unwrap_or("")
    }

    fn add(&mut self, v: CsValue) -> u32 {
        self.out.values.push((self.owner, v));
        self.out.values.len() as u32 - 1
    }

    fn of(&mut self, ty: CsType) -> u32 {
        match ty {
            CsType::Unknown => CS_NONE,
            ty => self.add(CsValue::Of(ty)),
        }
    }

    /// A value read off `v`, unknown when `v` is.
    fn off(&mut self, v: u32, make: impl FnOnce(u32) -> CsValue) -> u32 {
        match v {
            CS_NONE => CS_NONE,
            v => self.add(make(v)),
        }
    }

    fn bind(&mut self, name: Node, v: u32) {
        let name = self.text(name);
        let before = self.locals.insert(name, v);
        self.undo.push((name, before));
    }

    fn leave(&mut self, mark: usize) {
        for (name, before) in self.undo.drain(mark..).rev() {
            match before {
                Some(v) => self.locals.insert(name, v),
                None => self.locals.remove(name),
            };
        }
    }

    /// Walks `n`'s children in a scope of their own.
    fn scoped(&mut self, n: Node<'a>) {
        let mark = self.undo.len();
        self.children(n);
        self.leave(mark);
    }

    fn children(&mut self, n: Node<'a>) {
        for c in named(n) {
            self.visit(c);
        }
    }

    // ---- types ----

    /// A type as a signature writes it, or (`signature` false) as code in
    /// its scope can use it.
    fn ty(&self, n: Node, signature: bool, depth: u32) -> CsType {
        if depth > TYPE_DEPTH {
            return CsType::Unknown;
        }
        let ty = |n: Node| self.ty(n, signature, depth + 1);
        match n.kind() {
            "identifier" => {
                let name = self.text(n);
                match self.type_params.iter().rfind(|p| p.name == name) {
                    Some(p) if signature => p.signature.clone(),
                    Some(p) => p.bound.clone(),
                    None if name == "dynamic" => CsType::Unknown,
                    None => CsType::Named(name.to_string(), Vec::new()),
                }
            }
            "predefined_type" if self.text(n) == "object" => CsType::Unknown,
            "predefined_type" => CsType::Named(self.text(n).to_string(), Vec::new()),
            "generic_name" => {
                let (Some(name), Some(args)) =
                    (child(n, "identifier"), child(n, "type_argument_list"))
                else {
                    return CsType::Unknown;
                };
                CsType::Named(
                    self.text(name).to_string(),
                    named(args).into_iter().map(ty).collect(),
                )
            }
            "qualified_name" => {
                let (Some(q), Some(name)) = (field(n, "qualifier"), field(n, "name"))
                else {
                    return CsType::Unknown;
                };
                match (ty(q), ty(name)) {
                    // A type nested in a generic one has its arguments.
                    (CsType::Named(q, of), CsType::Named(name, args))
                        if of.is_empty() =>
                    {
                        CsType::Named(format!("{q}.{name}"), args)
                    }
                    _ => CsType::Unknown,
                }
            }
            "alias_qualified_name" => match field(n, "name").map(ty) {
                Some(CsType::Named(name, args))
                    if field(n, "alias").is_some_and(|a| self.text(a) == "global") =>
                {
                    CsType::Named(format!("global::{name}"), args)
                }
                _ => CsType::Unknown,
            },
            "nullable_type" | "ref_type" | "scoped_type" => field(n, "type")
                .or_else(|| n.named_child(0))
                .map_or(CsType::Unknown, ty),
            "array_type" => match field(n, "type").map_or(CsType::Unknown, ty) {
                CsType::Unknown => CsType::Unknown,
                t => CsType::Array(Box::new(t)),
            },
            "tuple_type" => CsType::Tuple(
                named(n)
                    .into_iter()
                    .filter(|e| e.kind() == "tuple_element")
                    .map(|e| {
                        let name = field(e, "name").map_or("", |n| self.text(n));
                        let of = field(e, "type").map_or(CsType::Unknown, ty);
                        (name.to_string(), of)
                    })
                    .collect(),
            ),
            _ => CsType::Unknown,
        }
    }

    fn used(&self, n: Option<Node>) -> CsType {
        n.map_or(CsType::Unknown, |n| self.ty(n, false, 0))
    }

    fn written(&self, n: Option<Node>) -> CsType {
        n.map_or(CsType::Unknown, |n| self.ty(n, true, 0))
    }

    /// Puts the type parameters `n` declares in scope; what each must be.
    fn open_params(&mut self, n: Node<'a>, method: bool) -> Vec<CsType> {
        let list =
            field(n, "type_parameters").or_else(|| child(n, "type_parameter_list"));
        let from = self.type_params.len();
        for p in list.map(named).unwrap_or_default() {
            let Some(name) = field(p, "name") else {
                continue;
            };
            let i = (self.type_params.len() - from) as u32;
            self.type_params.push(TypeParam {
                name: self.text(name),
                signature: match method {
                    true => CsType::OfMethod(i),
                    false => CsType::OfType(i),
                },
                bound: CsType::Unknown,
            });
        }
        if self.type_params.len() > from {
            for clause in named(n)
                .into_iter()
                .filter(|c| c.kind() == "type_parameter_constraints_clause")
            {
                let Some(name) = child(clause, "identifier").map(|n| self.text(n)) else {
                    continue;
                };
                let bound = named(clause)
                    .into_iter()
                    .filter(|c| c.kind() == "type_parameter_constraint")
                    .find_map(|c| field(c, "type"))
                    .map_or(CsType::Unknown, |t| self.ty(t, false, 0));
                if let Some(p) =
                    self.type_params[from..].iter_mut().find(|p| p.name == name)
                {
                    p.bound = bound;
                }
            }
        }
        self.type_params[from..]
            .iter()
            .map(|p| p.bound.clone())
            .collect()
    }

    // ---- declarations ----

    fn declaration(&mut self, n: Node<'a>, kind: CsKind) {
        let Some(name) = field(n, "name") else {
            return self.children(n);
        };
        let outer = self.owner;
        let qn = match self.out.decls.get(outer as usize) {
            Some(o) => format!("{}.{}", o.qn, self.text(name)),
            None => self.block_namespaces(n) + self.text(name),
        };
        // An outer type's parameters are not among this one's arguments.
        let hidden = self.type_params.len();
        let hide: Vec<CsType> = self
            .type_params
            .iter_mut()
            .map(|p| std::mem::take(&mut p.signature))
            .collect();
        let locals = std::mem::take(&mut self.locals);
        let undo = std::mem::take(&mut self.undo);
        let params = self.open_params(n, false);
        let mut bases = Vec::new();
        for b in child(n, "base_list").map(named).unwrap_or_default() {
            match b.kind() {
                "primary_constructor_base_type" => {
                    bases.push(self.written(field(b, "type")))
                }
                "argument_list" => {}
                _ => bases.push(self.written(Some(b))),
            }
        }
        self.owner = self.out.decls.len() as u32;
        self.out.decls.push(CsDecl {
            qn,
            outer: (outer != CS_NONE).then_some(outer),
            params,
            bases,
            kind,
        });
        match kind {
            CsKind::Delegate => {
                let method = self.method_of(n, 0);
                let ty = self.written(field(n, "type"));
                self.member("Invoke".to_string(), ty, Some(method));
            }
            CsKind::Enum => {
                let own = CsType::Named(self.text(name).to_string(), Vec::new());
                for m in field(n, "body").map(named).unwrap_or_default() {
                    if let Some(name) = field(m, "name") {
                        self.member(self.text(name).to_string(), own.clone(), None);
                    }
                }
            }
            CsKind::Type => {
                // `record R(Foo F)`, `class C(IRepo repo)`.
                let list = child(n, "parameter_list");
                if list.is_some() && n.kind().starts_with("record") {
                    let method = self.method_of(n, 0);
                    self.member("Deconstruct".into(), CsType::Unknown, Some(method));
                }
                for p in list.map(named).unwrap_or_default() {
                    if let Some(name) = field(p, "name") {
                        let ty = self.written(field(p, "type"));
                        self.member(self.text(name).to_string(), ty, None);
                    }
                }
                self.children(n);
            }
        }
        self.owner = outer;
        self.locals = locals;
        self.undo = undo;
        self.type_params.truncate(hidden);
        for (p, s) in self.type_params.iter_mut().zip(hide) {
            p.signature = s;
        }
    }

    /// The block namespaces around `n`, as the plugin's names spell them.
    fn block_namespaces(&self, n: Node) -> String {
        let mut out = String::new();
        let mut at = n.parent();
        while let Some(p) = at {
            if p.kind() == "namespace_declaration"
                && let Some(name) = field(p, "name")
            {
                out.insert_str(0, &format!("{}.", self.text(name)));
            }
            at = p.parent();
        }
        out
    }

    fn member(&mut self, name: String, ty: CsType, method: Option<CsMethod>) {
        if self.owner != CS_NONE {
            self.out.members.push(CsMember {
                owner: self.owner,
                name,
                ty,
                method,
            });
        }
    }

    /// The parameters of a method, whose type parameters are in scope.
    fn method_of(&self, n: Node, type_params: usize) -> CsMethod {
        let mut out = CsMethod {
            params: Vec::new(),
            required: 0,
            variadic: false,
            type_params: type_params as u32,
            extension: false,
        };
        let list = field(n, "parameters").or_else(|| child(n, "parameter_list"));
        let Some(list) = list else {
            return out;
        };
        let modified = |p: Node, by: &str| {
            let mut c = p.walk();
            p.children(&mut c)
                .any(|m| m.kind() == "modifier" && self.text(m) == by || m.kind() == by)
        };
        // `params T[] xs` is written straight into the list.
        let mut c = list.walk();
        let mut pending = false;
        for p in list.children(&mut c) {
            match p.kind() {
                "parameter" => {
                    out.extension |= out.params.is_empty() && modified(p, "this");
                    let ty = self.written(field(p, "type"));
                    if modified(p, "params") {
                        out.variadic = true;
                        out.params.push(ty);
                        continue;
                    }
                    out.params.push(ty);
                    let mut c = p.walk();
                    if !p.children(&mut c).any(|c| c.kind() == "=") {
                        out.required = out.params.len() as u32;
                    }
                }
                "params" => pending = true,
                _ if pending && p.is_named() && p.kind() != "attribute_list" => {
                    pending = false;
                    out.variadic = true;
                    out.params.push(self.written(Some(p)));
                }
                _ => {}
            }
        }
        out
    }

    /// Binds the parameters of a method, constructor, lambda or accessor.
    fn bind_params(&mut self, list: Option<Node<'a>>) {
        let Some(list) = list else {
            return;
        };
        for p in named(list) {
            if p.kind() == "parameter"
                && let Some(name) = field(p, "name")
            {
                let ty = self.used(field(p, "type"));
                let v = self.of(ty);
                self.bind(name, v);
            }
        }
        // `params Foo[] xs`
        if let (Some(ty), Some(name)) = (field(list, "type"), field(list, "name")) {
            let ty = self.used(Some(ty));
            let v = self.of(ty);
            self.bind(name, v);
        }
    }

    fn callable(&mut self, n: Node<'a>) {
        let (mark, params) = (self.undo.len(), self.type_params.len());
        let bounds = self.open_params(n, true);
        let explicit = child(n, "explicit_interface_specifier").is_some();
        let returns = || field(n, "returns").or_else(|| field(n, "type"));
        let name = match n.kind() {
            "method_declaration" => field(n, "name").map(|n| self.text(n)),
            "indexer_declaration" => Some("[]"),
            _ => None,
        };
        if let Some(name) = name.filter(|_| !explicit) {
            let method = self.method_of(n, bounds.len());
            let ty = self.written(returns());
            self.member(name.to_string(), ty, Some(method));
        }
        self.bind_params(field(n, "parameters"));
        for c in named(n) {
            if !matches!(c.kind(), "parameter_list" | "bracketed_parameter_list") {
                self.visit(c);
            }
        }
        self.leave(mark);
        self.type_params.truncate(params);
    }

    // ---- statements and expressions ----

    /// The variables of a declaration, bound, or recorded as fields.
    fn variables(&mut self, n: Node<'a>, fields: bool) {
        let ty = field(n, "type");
        let implicit = ty.is_none_or(|t| t.kind() == "implicit_type");
        for d in named(n) {
            if d.kind() != "variable_declarator" {
                continue;
            }
            let name = field(d, "name");
            let mut held = CS_NONE;
            let mut parts = None;
            for c in named(d) {
                match c.kind() {
                    _ if Some(c) == name => {}
                    "tuple_pattern" => parts = Some(c),
                    _ => held = self.visit(c),
                }
            }
            if let Some(p) = parts {
                self.deconstruct(p, held);
            }
            let Some(name) = name.filter(|n| n.kind() == "identifier") else {
                continue;
            };
            if fields {
                let ty = self.written(ty);
                self.member(self.text(name).to_string(), ty, None);
            } else if implicit {
                self.bind(name, held);
            } else {
                let ty = self.used(ty);
                let v = self.of(ty);
                self.bind(name, v);
            }
        }
    }

    /// `(a, b)` taking `v` apart.
    fn deconstruct(&mut self, pattern: Node<'a>, v: u32) {
        for (i, p) in named(pattern).into_iter().enumerate() {
            let part = self.off(v, |v| CsValue::Part(v, i as u32));
            match p.kind() {
                "identifier" => self.bind(p, part),
                "tuple_pattern" => self.deconstruct(p, part),
                // `(Foo a, var b) = t`; a plain name is not declared here.
                "argument" => match p.named_child(0) {
                    Some(d) if d.kind() == "declaration_expression" => {
                        self.designate(d, part)
                    }
                    Some(d) => {
                        self.visit(d);
                    }
                    None => {}
                },
                _ => {}
            }
        }
    }

    /// Binds what a node of a pattern or declaration names, of the type it
    /// writes, or `v`.
    fn designate(&mut self, n: Node<'a>, v: u32) {
        let v = match field(n, "type") {
            Some(t) if t.kind() != "implicit_type" => {
                let ty = self.used(Some(t));
                self.of(ty)
            }
            _ => v,
        };
        if let Some(name) = field(n, "name").filter(|n| n.kind() == "identifier") {
            self.bind(name, v);
        }
        for c in named(n) {
            match c.kind() {
                "tuple_pattern" => self.deconstruct(c, v),
                "parenthesized_variable_designation" => self.designate(c, CS_NONE),
                "positional_pattern_clause" => self.children(c),
                "property_pattern_clause" => {
                    for p in named(c).into_iter().filter(|p| p.kind() == "subpattern") {
                        let parts = named(p);
                        let v = match parts.first() {
                            Some(m) if m.kind() == "identifier" => {
                                let name = self.text(*m).to_string();
                                self.off(v, |v| CsValue::Member(v, name))
                            }
                            _ => CS_NONE,
                        };
                        for p in parts.into_iter().skip(1) {
                            match p.kind() {
                                "declaration_pattern"
                                | "var_pattern"
                                | "recursive_pattern" => self.designate(p, v),
                                _ => {
                                    self.visit(p);
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn visit(&mut self, n: Node<'a>) -> u32 {
        match n.kind() {
            "identifier"
            | "member_access_expression"
            | "invocation_expression"
            | "string_literal"
            | "integer_literal" => return self.expression(n),
            "class_declaration"
            | "struct_declaration"
            | "record_declaration"
            | "record_struct_declaration"
            | "interface_declaration" => self.declaration(n, CsKind::Type),
            "enum_declaration" => self.declaration(n, CsKind::Enum),
            "delegate_declaration" => self.declaration(n, CsKind::Delegate),
            "using_directive"
            | "attribute_list"
            | "base_list"
            | "type_parameter_list"
            | "type_parameter_constraints_clause" => {}
            // A class's own parameters are its members.
            "parameter_list" => {}
            "method_declaration"
            | "constructor_declaration"
            | "destructor_declaration"
            | "operator_declaration"
            | "conversion_operator_declaration"
            | "indexer_declaration"
            | "local_function_statement" => self.callable(n),
            "property_declaration" | "event_declaration" => {
                if child(n, "explicit_interface_specifier").is_none()
                    && let Some(name) = field(n, "name")
                {
                    let ty = self.written(field(n, "type"));
                    self.member(self.text(name).to_string(), ty, None);
                }
                for c in named(n) {
                    if Some(c) != field(n, "type") && Some(c) != field(n, "name") {
                        self.visit(c);
                    }
                }
            }
            "field_declaration" | "event_field_declaration" => {
                if let Some(v) = child(n, "variable_declaration") {
                    self.variables(v, true);
                }
            }
            "variable_declaration" => self.variables(n, false),
            "block" => {
                let mark = self.undo.len();
                for f in named(n) {
                    if f.kind() == "local_function_statement"
                        && let Some(name) = field(f, "name")
                    {
                        let params = self.type_params.len();
                        self.open_params(f, true);
                        let ty = self.used(field(f, "type"));
                        self.type_params.truncate(params);
                        let v = self.add(CsValue::Function(ty));
                        self.bind(name, v);
                    }
                }
                self.children(n);
                self.leave(mark);
            }
            "accessor_declaration"
            | "for_statement"
            | "using_statement"
            | "fixed_statement"
            | "switch_section"
            | "switch_expression_arm"
            | "catch_clause" => self.scoped(n),
            "catch_declaration" => self.designate(n, CS_NONE),
            "foreach_statement" => {
                let mark = self.undo.len();
                let over = field(n, "right").map_or(CS_NONE, |r| self.visit(r));
                let mut each = self.off(over, CsValue::Element);
                if let Some(t) = field(n, "type").filter(|t| t.kind() != "implicit_type")
                {
                    let ty = self.used(Some(t));
                    each = self.of(ty);
                }
                match field(n, "left") {
                    Some(l)
                        if matches!(l.kind(), "tuple_pattern" | "tuple_expression") =>
                    {
                        self.deconstruct(l, each)
                    }
                    Some(l) if l.kind() == "identifier" => self.bind(l, each),
                    _ => {}
                }
                if let Some(b) = field(n, "body") {
                    self.visit(b);
                }
                self.leave(mark);
            }
            "declaration_pattern"
            | "var_pattern"
            | "recursive_pattern"
            | "list_pattern"
            | "declaration_expression" => {
                self.designate(n, CS_NONE);
                if n.kind() == "list_pattern" {
                    self.children(n);
                }
            }
            "constant_pattern" => self.children(n),
            _ => return self.expression(n),
        }
        CS_NONE
    }

    fn expression(&mut self, n: Node<'a>) -> u32 {
        let on = |f: &str| field(n, f);
        match n.kind() {
            "identifier" => match self.locals.get(self.text(n)) {
                Some(v) => *v,
                None => self.name(n),
            },
            "generic_name" | "predefined_type" | "alias_qualified_name" => {
                let ty = self.used(Some(n));
                self.of(ty)
            }
            "this" => self.add(CsValue::This),
            "base" => self.add(CsValue::Base),
            "null_literal" => self.add(CsValue::Null),
            "string_literal"
            | "verbatim_string_literal"
            | "raw_string_literal"
            | "interpolated_string_expression" => {
                if n.kind() == "interpolated_string_expression" {
                    self.children(n);
                }
                self.of(CsType::Named("string".to_string(), Vec::new()))
            }
            "integer_literal" => self.of(CsType::Named("int".to_string(), Vec::new())),
            "parenthesized_expression" | "checked_expression" => {
                n.named_child(0).map_or(CS_NONE, |c| self.visit(c))
            }
            "postfix_unary_expression" => {
                let v = n.named_child(0).map_or(CS_NONE, |c| self.visit(c));
                match self.text(n).ends_with('!') {
                    true => v,
                    false => CS_NONE,
                }
            }
            "await_expression" => {
                let v = n.named_child(0).map_or(CS_NONE, |c| self.visit(c));
                self.off(v, CsValue::Await)
            }
            "cast_expression" => {
                if let Some(v) = on("value") {
                    self.visit(v);
                }
                let ty = self.used(on("type"));
                self.of(ty)
            }
            "as_expression" => {
                if let Some(v) = on("left") {
                    self.visit(v);
                }
                let ty = self.used(on("right"));
                self.of(ty)
            }
            "object_creation_expression" | "array_creation_expression" => {
                for c in named(n) {
                    if Some(c) != on("type") {
                        self.visit(c);
                    }
                }
                let ty = self.used(on("type"));
                self.of(ty)
            }
            "implicit_array_creation_expression" => {
                let mut of = CS_NONE;
                for c in child(n, "initializer_expression")
                    .map(named)
                    .unwrap_or_default()
                {
                    let v = self.visit(c);
                    of = if of == CS_NONE { v } else { of };
                }
                self.off(of, CsValue::Many)
            }
            "conditional_expression" => {
                if let Some(c) = on("condition") {
                    self.visit(c);
                }
                let a = on("consequence").map_or(CS_NONE, |c| self.visit(c));
                let b = on("alternative").map_or(CS_NONE, |c| self.visit(c));
                self.either(a, b)
            }
            "binary_expression" => {
                let a = on("left").map_or(CS_NONE, |c| self.visit(c));
                let b = on("right").map_or(CS_NONE, |c| self.visit(c));
                match on("operator").is_some_and(|o| o.kind() == "??") {
                    true => self.either(a, b),
                    false => CS_NONE,
                }
            }
            "assignment_expression"
                if on("left").is_some_and(|l| l.kind() == "tuple_expression") =>
            {
                let v = on("right").map_or(CS_NONE, |r| self.visit(r));
                if let Some(l) = on("left") {
                    self.deconstruct(l, v);
                }
                CS_NONE
            }
            "tuple_expression" => {
                let mut parts = Vec::new();
                for a in named(n) {
                    let label = field(a, "name").map_or("", |l| self.text(l));
                    let value = named(a).into_iter().last();
                    let v = value.map_or(CS_NONE, |v| self.visit(v));
                    parts.push((label.to_string(), v));
                }
                self.add(CsValue::Tuple(parts))
            }
            "anonymous_object_creation_expression" => {
                let mut parts = Vec::new();
                let mut label = None;
                for c in named(n) {
                    if c.next_sibling().is_some_and(|s| s.kind() == "=") {
                        label = Some(self.text(c));
                        continue;
                    }
                    let own = match c.kind() {
                        "identifier" => self.text(c),
                        _ => field(c, "name").map_or("", |l| self.text(l)),
                    };
                    let name = label.take().unwrap_or(own).to_string();
                    parts.push((name, self.visit(c)));
                }
                self.add(CsValue::Tuple(parts))
            }
            "is_pattern_expression" => {
                let v = on("expression").map_or(CS_NONE, |c| self.visit(c));
                match on("pattern") {
                    Some(p)
                        if matches!(p.kind(), "var_pattern" | "recursive_pattern") =>
                    {
                        self.designate(p, v)
                    }
                    Some(p) => {
                        self.visit(p);
                    }
                    None => {}
                }
                CS_NONE
            }
            "element_access_expression" => {
                let v = on("expression").map_or(CS_NONE, |c| self.visit(c));
                if let Some(s) = on("subscript") {
                    self.children(s);
                }
                self.off(v, CsValue::Index)
            }
            "element_binding_expression" => {
                self.children(n);
                let v = self.conditions.last().copied().unwrap_or(CS_NONE);
                self.off(v, CsValue::Index)
            }
            "member_binding_expression" => {
                let v = self.conditions.last().copied().unwrap_or(CS_NONE);
                let name = on("name").map_or("", |n| self.text(n)).to_string();
                self.off(v, |v| CsValue::Member(v, name))
            }
            "conditional_access_expression" => {
                let v = on("condition").map_or(CS_NONE, |c| self.visit(c));
                let last = named(n).pop().filter(|l| Some(*l) != on("condition"));
                self.conditions.push(v);
                let out = last.map_or(CS_NONE, |l| self.visit(l));
                self.conditions.pop();
                out
            }
            "member_access_expression" => {
                if self.is_path(n) {
                    return self.name(n);
                }
                let v = on("expression").map_or(CS_NONE, |c| self.visit(c));
                let name = on("name").map_or("", |n| self.text(n)).to_string();
                self.off(v, |v| CsValue::Member(v, name))
            }
            "invocation_expression" => self.call(n),
            "lambda_expression" | "anonymous_method_expression" => {
                self.lambda(n, None);
                CS_NONE
            }
            "query_expression" => self.query(n),
            "with_expression" => {
                let mut parts = named(n).into_iter();
                let v = parts.next().map_or(CS_NONE, |v| self.visit(v));
                for p in parts {
                    self.children(p);
                }
                v
            }
            "typeof_expression" => {
                self.of(CsType::Named("System.Type".to_string(), Vec::new()))
            }
            _ => {
                self.children(n);
                CS_NONE
            }
        }
    }

    fn either(&mut self, a: u32, b: u32) -> u32 {
        match a == CS_NONE || b == CS_NONE {
            true => CS_NONE,
            false => self.add(CsValue::Either(a, b)),
        }
    }

    fn name(&mut self, n: Node) -> u32 {
        let v = self.add(CsValue::Name(String::new()));
        self.names.push((v, n.byte_range()));
        v
    }

    /// Whether a node is `A.B.C`, headed by no local.
    fn is_path(&self, n: Node) -> bool {
        let mut at = n;
        loop {
            match at.kind() {
                "member_access_expression" if at.child_count() == 3 => {
                    let (Some(name), Some(on)) = (at.child(2), at.child(0)) else {
                        return false;
                    };
                    if name.kind() != "identifier" {
                        return false;
                    }
                    at = on;
                }
                "identifier" => return !self.locals.contains_key(self.text(at)),
                "alias_qualified_name" => {
                    return self.text(at).starts_with("global::");
                }
                _ => return false,
            }
        }
    }

    fn type_args(&self, name: Node) -> (String, Vec<CsType>) {
        if name.kind() != "generic_name" {
            return (self.text(name).to_string(), Vec::new());
        }
        match self.ty(name, false, 0) {
            CsType::Named(n, args) => (n, args),
            _ => (String::new(), Vec::new()),
        }
    }

    fn call(&mut self, n: Node<'a>) -> u32 {
        let Some(mut f) = field(n, "function") else {
            self.children(n);
            return CS_NONE;
        };
        let pushed = self.conditions.len();
        while f.kind() == "conditional_access_expression" {
            let v = field(f, "condition").map_or(CS_NONE, |c| self.visit(c));
            self.conditions.push(v);
            match named(f).pop() {
                Some(l) if Some(l) != field(f, "condition") => f = l,
                _ => break,
            }
        }
        let (on, name) = match f.kind() {
            "member_access_expression" => (
                Some(field(f, "expression").map_or(CS_NONE, |e| self.visit(e))),
                field(f, "name"),
            ),
            "member_binding_expression" => (
                Some(self.conditions.last().copied().unwrap_or(CS_NONE)),
                field(f, "name"),
            ),
            "identifier" | "generic_name" => (None, Some(f)),
            _ => {
                let v = self.visit(f);
                self.conditions.truncate(pushed);
                if let Some(a) = field(n, "arguments") {
                    self.children(a);
                }
                return self.off(v, CsValue::Invoke);
            }
        };
        self.conditions.truncate(pushed);
        let own = field(f, "expression").is_none_or(|e| e.kind() == "this");
        if own && name.is_some_and(|n| n.kind() == "generic_name") {
            self.out.generic_calls.push(n.start_byte() as u32);
        }
        let (name, type_args) = name.map_or_else(Default::default, |n| self.type_args(n));
        if let Some(on) = on.filter(|v| *v != CS_NONE) {
            self.out.sites.push(CsSite {
                site_byte: n.start_byte() as u32,
                name: name.clone(),
                on,
            });
        }
        let held = match on {
            None => self.locals.get(name.as_str()).copied(),
            Some(_) => None,
        };
        let given = field(n, "arguments").map(named).unwrap_or_default();
        let value = |a: Node<'a>| {
            named(a)
                .pop()
                .filter(|v| Some(*v) != field(a, "name"))
                .unwrap_or(a)
        };
        let late = |v: Node| {
            matches!(
                v.kind(),
                "lambda_expression"
                    | "anonymous_method_expression"
                    | "declaration_expression"
            )
        };
        // A named argument is of another position.
        let ordered = given.iter().all(|a| field(*a, "name").is_none());
        let mut args = Vec::with_capacity(given.len());
        for a in &given {
            let v = value(*a);
            args.push(match late(v) {
                true => CS_NONE,
                false => self.visit(v),
            });
        }
        if !ordered {
            args.fill(CS_NONE);
        }
        let callee = match (on, held) {
            (Some(CS_NONE), _) => CS_NONE,
            (_, Some(v)) => {
                let out = self.off(v, CsValue::Invoke);
                for a in given {
                    if late(value(a)) {
                        self.visit(value(a));
                    }
                }
                return out;
            }
            _ if name.is_empty() || name == "nameof" || args.len() > MAX_ARGS => CS_NONE,
            (on, None) => self.add(CsValue::Callee {
                on,
                name,
                type_args,
                args,
            }),
        };
        let mut lambdas = Vec::new();
        for (i, a) in given.iter().enumerate() {
            let v = value(*a);
            if !late(v) {
                continue;
            }
            let i = i as u32;
            let known = (callee != CS_NONE && ordered).then_some((callee, i));
            if v.kind() == "declaration_expression" {
                let out = known.map(|(c, i)| self.add(CsValue::Out(c, i)));
                self.designate(v, out.unwrap_or(CS_NONE));
            } else {
                let gives = self.lambda(v, known);
                if gives != CS_NONE && known.is_some() {
                    lambdas.push((i, gives));
                }
            }
        }
        self.off(callee, |c| CsValue::Call(c, lambdas))
    }

    /// A lambda, passed as an argument of a call or not; what it returns.
    fn lambda(&mut self, n: Node<'a>, passed: Option<(u32, u32)>) -> u32 {
        let mark = self.undo.len();
        let params = field(n, "parameters");
        let mut names = Vec::new();
        match params {
            Some(p) if matches!(p.kind(), "implicit_parameter" | "identifier") => {
                names.push((p, None))
            }
            Some(p) => names.extend(
                named(p)
                    .into_iter()
                    .filter(|p| p.kind() == "parameter")
                    .filter_map(|p| Some((field(p, "name")?, field(p, "type")))),
            ),
            None => {}
        }
        for (i, (name, ty)) in names.into_iter().enumerate() {
            let v = match (ty, passed) {
                (Some(ty), _) => {
                    let ty = self.used(Some(ty));
                    self.of(ty)
                }
                (None, Some((c, a))) => self.add(CsValue::LambdaParam(c, a, i as u32)),
                (None, None) => CS_NONE,
            };
            self.bind(name, v);
        }
        let mut gives = CS_NONE;
        if let Some(body) = field(n, "body").or_else(|| child(n, "block")) {
            let v = self.visit(body);
            if body.kind() != "block" {
                gives = v;
            }
        }
        self.leave(mark);
        gives
    }

    /// `from x in xs … select e`
    fn query(&mut self, n: Node<'a>) -> u32 {
        let mark = self.undo.len();
        let mut out = CS_NONE;
        for c in named(n) {
            match c.kind() {
                "from_clause" | "join_clause" => {
                    let name = field(c, "name").or_else(|| child(c, "identifier"));
                    let ty = field(c, "type");
                    let mut over = CS_NONE;
                    let mut rest = named(c)
                        .into_iter()
                        .filter(|p| Some(*p) != name && Some(*p) != ty);
                    if let Some(s) = rest.next() {
                        over = self.visit(s);
                    }
                    let mut each = self.off(over, CsValue::Element);
                    if ty.is_some() {
                        let ty = self.used(ty);
                        each = self.of(ty);
                    }
                    if let Some(name) = name {
                        self.bind(name, each);
                    }
                    for r in rest {
                        self.visit(r);
                    }
                }
                "let_clause" => {
                    let parts = named(c);
                    let v = parts.last().map_or(CS_NONE, |v| self.visit(*v));
                    if let Some(name) = parts.first().filter(|n| n.kind() == "identifier")
                    {
                        self.bind(*name, v);
                    }
                }
                "join_into_clause" | "query_continuation" => {
                    for i in named(c) {
                        if i.kind() == "identifier" {
                            self.bind(i, CS_NONE);
                        }
                    }
                    out = CS_NONE;
                }
                "select_clause" => {
                    let v = c.named_child(0).map_or(CS_NONE, |c| self.visit(c));
                    out = self.off(v, CsValue::Many);
                }
                "identifier" => {
                    self.bind(c, CS_NONE);
                }
                _ => {
                    self.visit(c);
                    out = CS_NONE;
                }
            }
        }
        self.leave(mark);
        out
    }
}
