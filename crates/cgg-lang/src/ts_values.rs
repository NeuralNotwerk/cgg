//! TypeScript: the types a file declares and the values it calls methods on,
//! in [`TsFacts`].
//!
//! `xs[0].run()`, `for (const x of this.items) x.run()`, `m.get(k)!.run()`
//! and `xs.forEach(x => x.run())` are typed by the declarations they are read
//! through. This walk visits each node once, with the scopes around it, and
//! records every value by the ones it is read off;
//! `cgg_resolve::ts_values` follows them to the declarations.

use std::collections::{BTreeSet, HashMap};

use cgg_core::typescript::{
    TS_NONE, TsClass, TsFacts, TsMember, TsSite, TsType, TsValue,
};
use tree_sitter::{Node, Tree};

/// Arguments recorded of one call.
const MAX_ARGS: usize = 8;
/// Elements recorded of one array literal.
const MAX_ELEMENTS: usize = 16;
/// Nesting read of one written type.
const TYPE_DEPTH: u32 = 8;

/// `None` for a file that calls no method on such a value and declares no
/// type.
pub(crate) fn collect(tree: &Tree, src: &[u8]) -> Option<TsFacts> {
    let mut w = Walker {
        src,
        values: Vec::new(),
        out: TsFacts::default(),
        locals: HashMap::new(),
        undo: Vec::new(),
        type_params: Vec::new(),
        params_named: BTreeSet::new(),
        type_names: BTreeSet::new(),
        this: TS_NONE,
        held: "",
        returns: Vec::new(),
        depth: 0,
    };
    w.program(tree.root_node());
    w.finish()
}

/// [`TsValue`] while the file is walked, by borrowed names.
enum Value<'a> {
    Null,
    Of(TsType),
    Global(&'a str),
    This(u32, bool),
    Member(u32, &'a str),
    Index(u32, Option<u32>),
    Element(u32),
    Part(u32, u32),
    Copy(u32),
    Await(u32),
    Call(u32, Vec<u32>),
    New(TsType, u32),
    Function(u32),
    Promised(u32),
    Guard,
    Param(u32, u32, u32),
    Either(u32, u32),
    List(Vec<u32>),
}

impl Value<'_> {
    fn operands(&self, mut f: impl FnMut(u32)) {
        match self {
            Value::Null
            | Value::Of(_)
            | Value::Global(_)
            | Value::This(..)
            | Value::Guard => {}
            Value::Member(a, _)
            | Value::Index(a, _)
            | Value::Element(a)
            | Value::Part(a, _)
            | Value::Copy(a)
            | Value::Await(a)
            | Value::New(_, a)
            | Value::Function(a)
            | Value::Promised(a)
            | Value::Param(a, ..) => f(*a),
            Value::Either(a, b) => {
                f(*a);
                f(*b);
            }
            Value::Call(a, args) => {
                f(*a);
                args.iter().for_each(|v| f(*v));
            }
            Value::List(parts) => parts.iter().for_each(|v| f(*v)),
        }
    }

    fn owned(self, at: &[u32]) -> TsValue {
        let m = |v: u32| if v == TS_NONE { v } else { at[v as usize] };
        let all = |v: Vec<u32>| v.into_iter().map(m).collect();
        match self {
            Value::Null => TsValue::Null,
            Value::Of(t) => TsValue::Of(t),
            Value::Global(n) => TsValue::Global(n.to_string()),
            Value::This(c, s) => TsValue::This(c, s),
            Value::Member(a, n) => TsValue::Member(m(a), n.to_string()),
            Value::Index(a, n) => TsValue::Index(m(a), n),
            Value::Element(a) => TsValue::Element(m(a)),
            Value::Part(a, n) => TsValue::Part(m(a), n),
            Value::Copy(a) => TsValue::Copy(m(a)),
            Value::Await(a) => TsValue::Await(m(a)),
            Value::Call(a, args) => TsValue::Call(m(a), all(args)),
            Value::New(t, a) => TsValue::New(t, m(a)),
            Value::Function(a) => TsValue::Function(m(a)),
            Value::Promised(a) => TsValue::Promised(m(a)),
            Value::Guard => TsValue::Guard,
            Value::Param(a, i, n) => TsValue::Param(m(a), i, n),
            Value::Either(a, b) => TsValue::Either(m(a), m(b)),
            Value::List(parts) => TsValue::List(all(parts)),
        }
    }
}

/// What one function without a written return type gives back.
#[derive(Clone, Copy)]
enum Returns {
    Nothing,
    One(u32),
    Several,
}

/// What a type parameter stands for.
#[derive(Clone, Copy)]
enum Params {
    /// A class's or an alias's: what it is given where it is named.
    Given,
    /// A function's in its own body: its bound.
    Within,
    /// A function's to its callers, where each call chooses.
    Open,
}

struct Walker<'a> {
    src: &'a [u8],
    values: Vec<Value<'a>>,
    out: TsFacts,
    /// What each name in scope holds, and what leaving a scope puts back.
    locals: HashMap<&'a str, u32>,
    undo: Vec<(&'a str, Option<u32>)>,
    /// The type parameters and the types declared in a function, innermost
    /// last, with what a value of one can be used as.
    type_params: Vec<(&'a str, TsType)>,
    params_named: BTreeSet<&'a str>,
    type_names: BTreeSet<&'a str>,
    this: u32,
    /// The variable the class read next is the value of.
    held: &'a str,
    returns: Vec<Returns>,
    /// Functions, blocks and classes around the node.
    depth: u32,
}

impl<'a> Walker<'a> {
    fn finish(mut self) -> Option<TsFacts> {
        let mut used = vec![false; self.values.len()];
        for s in &self.out.sites {
            used[s.on as usize] = true;
        }
        for i in (0..used.len()).rev() {
            if used[i] {
                self.values[i].operands(|v| {
                    if v != TS_NONE {
                        used[v as usize] = true;
                    }
                });
            }
        }
        let mut at = vec![TS_NONE; used.len()];
        let mut n = 0;
        for (i, used) in used.iter().enumerate() {
            if *used {
                at[i] = n;
                n += 1;
            }
        }
        let kept = std::mem::take(&mut self.values).into_iter().zip(&used);
        self.out.values = kept
            .filter(|(_, used)| **used)
            .map(|(v, _)| v.owned(&at))
            .collect();
        for s in &mut self.out.sites {
            s.on = at[s.on as usize];
        }
        let names = |s: BTreeSet<&str>| s.into_iter().map(str::to_string).collect();
        self.out.type_names = names(self.type_names);
        self.out.type_params = names(self.params_named);
        let o = &self.out;
        let empty = o.sites.is_empty()
            && o.classes.is_empty()
            && o.aliases.is_empty()
            && o.values_named.is_empty();
        (!empty).then_some(self.out)
    }

    fn text(&self, n: Node) -> &'a str {
        std::str::from_utf8(&self.src[n.byte_range()]).unwrap_or("")
    }

    fn push(&mut self, v: Value<'a>) -> u32 {
        self.values.push(v);
        (self.values.len() - 1) as u32
    }

    /// A value read off `of`, when that is one.
    fn off(&mut self, of: u32, v: Value<'a>) -> u32 {
        if of == TS_NONE { of } else { self.push(v) }
    }

    fn of(&mut self, ty: TsType) -> u32 {
        if ty == TsType::Unknown {
            TS_NONE
        } else {
            self.push(Value::Of(ty))
        }
    }

    fn bind(&mut self, name: &'a str, v: u32) {
        let was = self.locals.insert(name, v);
        self.undo.push((name, was));
    }

    fn leave(&mut self, mark: (usize, usize)) {
        while self.undo.len() > mark.0 {
            if let Some((name, was)) = self.undo.pop() {
                match was {
                    Some(v) => self.locals.insert(name, v),
                    None => self.locals.remove(name),
                };
            }
        }
        self.type_params.truncate(mark.1);
        self.depth -= 1;
    }

    fn enter(&mut self) -> (usize, usize) {
        self.depth += 1;
        (self.undo.len(), self.type_params.len())
    }

    fn children(&mut self, node: Node<'a>) {
        let mut c = node.walk();
        let kids: Vec<Node<'a>> = node.named_children(&mut c).collect();
        for k in kids {
            self.visit(k);
        }
    }

    fn field(&mut self, node: Node<'a>, name: &str) -> u32 {
        node.child_by_field_name(name)
            .map_or(TS_NONE, |n| self.visit(n))
    }

    // ---- declarations ----

    fn program(&mut self, root: Node<'a>) {
        self.declare(root, true);
        self.children(root);
    }

    /// Binds what the statements of `block` declare before any is read: a
    /// name used above its declaration is that one, not an outer one.
    fn declare(&mut self, block: Node<'a>, top: bool) {
        let mut c = block.walk();
        let kids: Vec<Node<'a>> = block.named_children(&mut c).collect();
        for k in kids {
            let k = match k.kind() {
                "export_statement" => match k.child_by_field_name("declaration") {
                    Some(d) => d,
                    None => continue,
                },
                "ambient_declaration" => match k.named_child(0) {
                    Some(d) => d,
                    None => continue,
                },
                _ => k,
            };
            let name = k.child_by_field_name("name").map(|n| self.text(n));
            match k.kind() {
                "lexical_declaration" | "variable_declaration" => {
                    let mut c = k.walk();
                    for d in k.named_children(&mut c) {
                        if top && let Some(name) = self.held_class(d) {
                            self.type_names.insert(name);
                        } else if let Some(p) = d.child_by_field_name("name") {
                            self.bind_pattern(p, TS_NONE);
                        }
                    }
                }
                "function_declaration"
                | "generator_function_declaration"
                | "function_signature" => {
                    let Some(name) = name else { continue };
                    let ty = self.return_type(k);
                    if top && ty != TsType::Unknown {
                        self.out.values_named.push((
                            name.to_string(),
                            TsType::Function(Box::new(ty.clone())),
                        ));
                    }
                    let v = match ty {
                        TsType::Unknown => TS_NONE,
                        ty => self.push(Value::Of(TsType::Function(Box::new(ty)))),
                    };
                    self.bind(name, v);
                }
                "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "type_alias_declaration"
                | "enum_declaration" => {
                    let Some(name) = name else { continue };
                    if top {
                        self.type_names.insert(name);
                    } else {
                        // The resolver places the file's own level alone.
                        self.type_params.push((name, TsType::Unknown));
                        self.bind(name, TS_NONE);
                    }
                }
                "import_statement" => self.imported(k),
                _ => {}
            }
        }
    }

    fn imported(&mut self, node: Node<'a>) {
        let mut stack = vec![node];
        while let Some(n) = stack.pop() {
            match n.kind() {
                "import_specifier" => {
                    let as_name = n
                        .child_by_field_name("alias")
                        .or_else(|| n.child_by_field_name("name"));
                    if let Some(name) = as_name {
                        self.type_names.insert(self.text(name));
                    }
                }
                "identifier" => {
                    self.type_names.insert(self.text(n));
                }
                "string" => {}
                _ => {
                    let mut c = n.walk();
                    stack.extend(n.named_children(&mut c));
                }
            }
        }
    }

    /// The written return type of a function or method.
    fn return_type(&mut self, f: Node<'a>) -> TsType {
        let mark = self.type_params.len();
        self.push_type_params(f, Params::Open);
        let ty = f
            .child_by_field_name("return_type")
            .map_or(TsType::Unknown, |t| self.ty(t, 0));
        self.type_params.truncate(mark);
        ty
    }

    /// Those `node` declares.
    fn push_type_params(&mut self, node: Node<'a>, used: Params) {
        let Some(list) = node.child_by_field_name("type_parameters") else {
            return;
        };
        let mut c = list.walk();
        let params: Vec<Node<'a>> = list
            .named_children(&mut c)
            .filter(|k| k.kind() == "type_parameter")
            .collect();
        for (i, p) in params.into_iter().enumerate() {
            let Some(name) = p.child_by_field_name("name") else {
                continue;
            };
            let bound = p
                .child_by_field_name("constraint")
                .and_then(|b| b.named_child(0))
                .map_or(TsType::Unknown, |b| self.ty(b, 1));
            let ty = match used {
                Params::Given => TsType::Param(i as u32, Box::new(bound)),
                Params::Within => bound,
                Params::Open => TsType::Unknown,
            };
            self.params_named.insert(self.text(name));
            self.type_params.push((self.text(name), ty));
        }
    }

    fn ty(&self, n: Node<'a>, depth: u32) -> TsType {
        if depth > TYPE_DEPTH {
            return TsType::Unknown;
        }
        let first = |n: Node<'a>| n.named_child(0);
        let inner =
            |n: Option<Node<'a>>| n.map_or(TsType::Unknown, |k| self.ty(k, depth + 1));
        match n.kind() {
            "type_annotation" | "readonly_type" | "parenthesized_type"
            | "optional_type" | "constraint" => inner(first(n)),
            "type_identifier" | "nested_type_identifier" | "identifier" => {
                self.named(self.text(n), Vec::new())
            }
            "generic_type" => {
                let args = n.child_by_field_name("type_arguments");
                let args = args.map_or_else(Vec::new, |a| self.types(a, depth));
                let name = n.child_by_field_name("name").map_or("", |k| self.text(k));
                self.named(name, args)
            }
            "array_type" => match inner(first(n)) {
                TsType::Unknown => TsType::Array(Box::new(TsType::Unknown)),
                t => TsType::Array(Box::new(t)),
            },
            "tuple_type" => {
                let mut c = n.walk();
                let kids: Vec<Node<'a>> = n.named_children(&mut c).collect();
                if kids.iter().any(|k| k.kind() == "rest_type") {
                    return TsType::Unknown;
                }
                let part = |k: Node<'a>| match k.kind() {
                    "required_parameter" | "optional_parameter" => {
                        inner(k.child_by_field_name("type"))
                    }
                    _ => self.ty(k, depth + 1),
                };
                TsType::Tuple(kids.into_iter().map(part).collect())
            }
            "union_type" => {
                // `A | null | undefined`.
                let mut stack = vec![n];
                let mut one = None;
                while let Some(u) = stack.pop() {
                    let mut c = u.walk();
                    for k in u.named_children(&mut c) {
                        match k.kind() {
                            "union_type" => stack.push(k),
                            "literal_type"
                                if matches!(self.text(k), "null" | "undefined") => {}
                            "predefined_type" if self.text(k) == "void" => {}
                            _ => {
                                let t = self.ty(k, depth + 1);
                                match &one {
                                    None => one = Some(t),
                                    Some(o) if *o == t => {}
                                    Some(_) => return TsType::Unknown,
                                }
                            }
                        }
                    }
                }
                one.unwrap_or_default()
            }
            "predefined_type" => match self.text(n) {
                "string" | "number" | "boolean" | "symbol" => TsType::Primitive,
                _ => TsType::Unknown,
            },
            "template_literal_type" => TsType::Primitive,
            "literal_type" => match self.text(n) {
                "null" | "undefined" => TsType::Unknown,
                _ => TsType::Primitive,
            },
            "function_type" => {
                TsType::Function(Box::new(inner(n.child_by_field_name("return_type"))))
            }
            "object_type" => {
                let mut c = n.walk();
                let mut fields = Vec::new();
                for k in n.named_children(&mut c) {
                    match k.kind() {
                        "property_signature" => {
                            if let Some(name) = k.child_by_field_name("name") {
                                let t = inner(k.child_by_field_name("type"));
                                fields.push((self.text(name).to_string(), t));
                            }
                        }
                        // `{ [id: string]: A }` is a `Record<string, A>`.
                        "index_signature" => {
                            let t = inner(k.child_by_field_name("type"));
                            return if n.named_child_count() == 1 {
                                TsType::Named("Record".into(), vec![TsType::Primitive, t])
                            } else {
                                TsType::Unknown
                            };
                        }
                        _ => {}
                    }
                }
                TsType::Object(fields)
            }
            _ => TsType::Unknown,
        }
    }

    fn types(&self, args: Node<'a>, depth: u32) -> Vec<TsType> {
        let mut c = args.walk();
        args.named_children(&mut c)
            .filter(|k| !k.kind().contains("comment"))
            .map(|k| self.ty(k, depth + 1))
            .collect()
    }

    fn named(&self, name: &str, args: Vec<TsType>) -> TsType {
        match self.type_params.iter().rev().find(|(n, _)| *n == name) {
            Some((_, t)) => t.clone(),
            None if name.is_empty() => TsType::Unknown,
            None => TsType::Named(name.to_string(), args),
        }
    }

    // ---- classes ----

    fn class(&mut self, node: Node<'a>) {
        let top = self.depth == 0;
        let held = std::mem::take(&mut self.held);
        let name = node
            .child_by_field_name("name")
            .map_or(held, |n| self.text(n));
        let mark = self.enter();
        let (this, returns) = (self.this, std::mem::take(&mut self.returns));
        self.push_type_params(node, Params::Given);
        let at = self.out.classes.len();
        self.out.classes.push(TsClass {
            name: name.to_string(),
            top: top && !name.is_empty(),
            members: Vec::new(),
        });
        // `extends Mix(Base)` is read outside the class.
        let mut c = node.walk();
        let kids: Vec<Node<'a>> = node.named_children(&mut c).collect();
        for k in kids {
            if matches!(k.kind(), "class_heritage" | "decorator") {
                self.visit(k);
            }
        }
        let own = self.push(Value::This(at as u32, false));
        let of_class = self.push(Value::This(at as u32, true));
        let Some(body) = node.child_by_field_name("body") else {
            (self.this, self.returns) = (this, returns);
            self.leave(mark);
            return;
        };
        let mut c = body.walk();
        let members: Vec<Node<'a>> = body.named_children(&mut c).collect();
        for m in &members {
            self.member(*m, at);
        }
        for m in members {
            let mut c = m.walk();
            let is_static = m.kind() == "class_static_block"
                || m.children(&mut c).any(|k| k.kind() == "static");
            self.this = if is_static { of_class } else { own };
            if m.kind() == "public_field_definition" {
                self.field(m, "value");
            } else {
                self.visit(m);
            }
        }
        (self.this, self.returns) = (this, returns);
        self.leave(mark);
    }

    /// The type of the member `m` declares.
    fn member(&mut self, m: Node<'a>, class: usize) {
        let mut c = m.walk();
        let marks: Vec<&str> = m.children(&mut c).map(|k| k.kind()).collect();
        let is_static = marks.contains(&"static");
        let name = m
            .child_by_field_name("name")
            .filter(|n| n.kind() != "computed_property_name")
            .map(|n| self.text(n).trim_matches(['"', '\'']).to_string());
        let ty = match m.kind() {
            "public_field_definition" | "property_signature" => {
                match m.child_by_field_name("type") {
                    Some(t) => self.ty(t, 0),
                    None => m
                        .child_by_field_name("value")
                        .map_or(TsType::Unknown, |v| self.value_type(v)),
                }
            }
            "method_definition" | "method_signature" | "abstract_method_signature" => {
                if name.as_deref() == Some("constructor") {
                    self.parameter_properties(m, class);
                    return;
                }
                if marks.contains(&"set") {
                    return;
                }
                let ty = self.return_type(m);
                if marks.contains(&"get") {
                    ty
                } else {
                    TsType::Function(Box::new(ty))
                }
            }
            _ => return,
        };
        if let Some(name) = name {
            self.out.classes[class].members.push(TsMember {
                name,
                ty,
                is_static,
            });
        }
    }

    /// `constructor(private xs: A[])` declares the field `xs`.
    fn parameter_properties(&mut self, constructor: Node<'a>, class: usize) {
        let Some(params) = constructor.child_by_field_name("parameters") else {
            return;
        };
        let mut c = params.walk();
        for p in params.named_children(&mut c) {
            let mut kc = p.walk();
            let property = p.children(&mut kc).any(|k| {
                matches!(
                    k.kind(),
                    "accessibility_modifier" | "readonly" | "override_modifier"
                )
            });
            let name = p
                .child_by_field_name("pattern")
                .filter(|n| property && n.kind() == "identifier");
            if let Some(name) = name {
                let ty = p
                    .child_by_field_name("type")
                    .map_or(TsType::Unknown, |t| self.ty(t, 0));
                let name = self.text(name).to_string();
                self.out.classes[class].members.push(TsMember {
                    name,
                    ty,
                    is_static: false,
                });
            }
        }
    }

    /// The type a field without a written one has from its initializer.
    fn value_type(&self, v: Node<'a>) -> TsType {
        match v.kind() {
            "new_expression" => {
                let args = v.child_by_field_name("type_arguments");
                let args = args.map_or_else(Vec::new, |a| self.types(a, 0));
                match v.child_by_field_name("constructor") {
                    Some(k)
                        if matches!(k.kind(), "identifier" | "member_expression")
                            && !self.locals.contains_key(self.text(k)) =>
                    {
                        self.named(self.text(k), args)
                    }
                    _ => TsType::Unknown,
                }
            }
            "as_expression" => {
                v.named_child(1).map_or(TsType::Unknown, |t| self.ty(t, 0))
            }
            "arrow_function" | "function_expression" => TsType::Function(Box::new(
                v.child_by_field_name("return_type")
                    .filter(|_| v.child_by_field_name("type_parameters").is_none())
                    .map_or(TsType::Unknown, |t| self.ty(t, 0)),
            )),
            "string" | "number" | "template_string" | "true" | "false" => {
                TsType::Primitive
            }
            _ => TsType::Unknown,
        }
    }

    // ---- functions ----

    /// `given`: the callee's value and the argument the function is.
    fn function(&mut self, node: Node<'a>, given: Option<(u32, u32)>) -> u32 {
        let mark = self.enter();
        let this = self.this;
        if !matches!(node.kind(), "arrow_function" | "method_definition") {
            self.this = TS_NONE;
        }
        self.push_type_params(node, Params::Within);
        if let Some(name) = node
            .child_by_field_name("name")
            .filter(|_| node.kind() == "function_expression")
        {
            self.bind(self.text(name), TS_NONE);
        }
        if let Some(p) = node.child_by_field_name("parameter") {
            let v = self.given(given, 0);
            self.bind_pattern(p, v);
        }
        if let Some(params) = node.child_by_field_name("parameters") {
            let mut c = params.walk();
            let params: Vec<Node<'a>> = params
                .named_children(&mut c)
                .filter(|p| {
                    matches!(p.kind(), "required_parameter" | "optional_parameter")
                })
                .collect();
            for (i, p) in params.into_iter().enumerate() {
                let Some(pattern) = p.child_by_field_name("pattern") else {
                    continue;
                };
                let default = self.field(p, "value");
                let v = match p.child_by_field_name("type") {
                    Some(t) => {
                        let ty = self.ty(t, 0);
                        self.of(ty)
                    }
                    None if default != TS_NONE => default,
                    None => self.given(given, i as u32),
                };
                match pattern.named_child(0) {
                    // `...xs: A[]` is typed whole.
                    Some(name) if pattern.kind() == "rest_pattern" => {
                        let typed = p.child_by_field_name("type").is_some();
                        self.bind_pattern(name, if typed { v } else { TS_NONE });
                    }
                    _ => self.bind_pattern(pattern, v),
                }
            }
        }
        let written = node.child_by_field_name("return_type");
        self.returns.push(Returns::Nothing);
        let body = node.child_by_field_name("body");
        let value = match body {
            Some(b) if b.kind() == "statement_block" => {
                self.declare(b, false);
                self.children(b);
                TS_NONE
            }
            Some(b) => self.visit(b),
            None => TS_NONE,
        };
        let returned = match self.returns.pop() {
            Some(Returns::One(v)) => v,
            _ => value,
        };
        let mut c = node.walk();
        let marks: Vec<&str> = node.children(&mut c).map(|k| k.kind()).collect();
        let result = match written {
            Some(t) if t.kind() == "type_annotation" => {
                let ty = self.return_type(node);
                self.of(ty)
            }
            // `x is A`, `asserts x`.
            Some(_) => {
                self.this = this;
                self.leave(mark);
                return self.push(Value::Guard);
            }
            None if marks.contains(&"*") => TS_NONE,
            None if marks.contains(&"async") => {
                self.off(returned, Value::Promised(returned))
            }
            None => returned,
        };
        self.this = this;
        self.leave(mark);
        self.push(Value::Function(result))
    }

    fn given(&mut self, given: Option<(u32, u32)>, index: u32) -> u32 {
        match given {
            Some((callee, arg)) => self.off(callee, Value::Param(callee, arg, index)),
            None => TS_NONE,
        }
    }

    /// Binds the names of `pattern`, which is given the value `v`.
    fn bind_pattern(&mut self, pattern: Node<'a>, v: u32) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.bind(self.text(pattern), v);
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = pattern.child_by_field_name("left") {
                    if left.kind() == "shorthand_property_identifier_pattern" {
                        self.bind_property(left, v);
                    } else {
                        self.bind_pattern(left, v);
                    }
                }
            }
            "array_pattern" => {
                let mut at = 0;
                let mut c = pattern.walk();
                let kids: Vec<Node<'a>> = pattern.children(&mut c).collect();
                for k in kids {
                    match k.kind() {
                        "," => at += 1,
                        "rest_pattern" => {
                            let rest = self.off(v, Value::Copy(v));
                            if let Some(name) = k.named_child(0) {
                                self.bind_pattern(name, rest);
                            }
                        }
                        _ if k.is_named() => {
                            let part = self.off(v, Value::Part(v, at));
                            self.bind_pattern(k, part);
                        }
                        _ => {}
                    }
                }
            }
            "object_pattern" => {
                let mut c = pattern.walk();
                let kids: Vec<Node<'a>> = pattern.named_children(&mut c).collect();
                for k in kids {
                    match k.kind() {
                        "shorthand_property_identifier_pattern" => {
                            self.bind_property(k, v);
                        }
                        "object_assignment_pattern" => self.bind_pattern(k, v),
                        "pair_pattern" => {
                            let key = k.child_by_field_name("key");
                            let of = match key {
                                Some(k) if k.kind() == "property_identifier" => {
                                    self.off(v, Value::Member(v, self.text(k)))
                                }
                                _ => TS_NONE,
                            };
                            if let Some(p) = k.child_by_field_name("value") {
                                self.bind_pattern(p, of);
                            }
                        }
                        "rest_pattern" => {
                            if let Some(name) = k.named_child(0) {
                                self.bind_pattern(name, TS_NONE);
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// `{ items }` binds the property of that name.
    fn bind_property(&mut self, name: Node<'a>, v: u32) {
        let text = self.text(name);
        let of = self.off(v, Value::Member(v, text));
        self.bind(text, of);
    }

    // ---- values ----

    /// Reads `node` and what is in it; returns the value it is.
    fn visit(&mut self, node: Node<'a>) -> u32 {
        match node.kind() {
            "comment"
            | "type_annotation"
            | "type_arguments"
            | "type_parameters"
            | "property_identifier"
            | "import_statement" => TS_NONE,
            "identifier" => {
                let name = self.text(node);
                match self.locals.get(name) {
                    Some(v) => *v,
                    None if name == "undefined" => self.push(Value::Null),
                    None => self.push(Value::Global(name)),
                }
            }
            "undefined" | "null" => self.push(Value::Null),
            "string" | "number" | "true" | "false" => self.of(TsType::Primitive),
            "template_string" => {
                self.children(node);
                self.of(TsType::Primitive)
            }
            "this" => self.this,
            "member_expression" => {
                let on = self.field(node, "object");
                let name = node.child_by_field_name("property");
                let name = name.map_or("", |n| self.text(n));
                self.off(on, Value::Member(on, name))
            }
            "subscript_expression" => {
                let on = self.field(node, "object");
                self.field(node, "index");
                let index = node.child_by_field_name("index");
                let at = index
                    .filter(|i| i.kind() == "number")
                    .and_then(|i| self.text(i).parse().ok());
                match index {
                    Some(i) if i.kind() == "string" => {
                        let key = self.text(i).trim_matches(['"', '\'']);
                        self.off(on, Value::Member(on, key))
                    }
                    _ => self.off(on, Value::Index(on, at)),
                }
            }
            "call_expression" => self.call(node),
            "new_expression" => self.new_expression(node),
            "await_expression" => {
                let v = node.named_child(0).map_or(TS_NONE, |k| self.visit(k));
                self.off(v, Value::Await(v))
            }
            "parenthesized_expression"
            | "non_null_expression"
            | "satisfies_expression" => {
                let mut c = node.walk();
                let first = node.named_children(&mut c).find(|k| k.kind() != "comment");
                first.map_or(TS_NONE, |k| self.visit(k))
            }
            "as_expression" => {
                let v = node.named_child(0).map_or(TS_NONE, |k| self.visit(k));
                match node.named_child(1) {
                    Some(t) => {
                        let ty = self.ty(t, 0);
                        self.of(ty)
                    }
                    // `as const`
                    None => v,
                }
            }
            "type_assertion" => {
                if let Some(k) = node.named_child(1) {
                    self.visit(k);
                }
                let ty = node
                    .named_child(0)
                    .and_then(|a| a.named_child(0))
                    .map_or(TsType::Unknown, |t| self.ty(t, 0));
                self.of(ty)
            }
            "array" => self.array(node),
            "ternary_expression" => {
                self.field(node, "condition");
                let a = self.field(node, "consequence");
                let b = self.field(node, "alternative");
                self.either(a, b)
            }
            "binary_expression" => {
                let a = self.field(node, "left");
                let b = self.field(node, "right");
                let op = node.child_by_field_name("operator");
                match op.map(|o| o.kind()) {
                    Some("??" | "||") => self.either(a, b),
                    Some("&&") => b,
                    _ => TS_NONE,
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                let left = node.child_by_field_name("left");
                if let Some(l) = left.filter(|l| l.kind() != "identifier") {
                    self.visit(l);
                }
                let v = self.field(node, "right");
                if let Some(l) = left {
                    self.reassign(l, v);
                }
                v
            }
            "arrow_function"
            | "function_expression"
            | "generator_function"
            | "function_declaration"
            | "generator_function_declaration"
            | "method_definition" => self.function(node, None),
            "class"
            | "class_declaration"
            | "abstract_class_declaration"
            | "interface_declaration" => {
                self.class(node);
                TS_NONE
            }
            "type_alias_declaration" => {
                self.alias(node);
                TS_NONE
            }
            "variable_declarator" => {
                self.variable(node);
                TS_NONE
            }
            "for_in_statement" => {
                self.for_in(node);
                TS_NONE
            }
            "statement_block" | "for_statement" | "switch_body" | "internal_module"
            | "module" => {
                let mark = self.enter();
                if node.kind() == "switch_body" {
                    let mut c = node.walk();
                    let cases: Vec<Node<'a>> = node.named_children(&mut c).collect();
                    for k in cases {
                        self.declare(k, false);
                    }
                } else {
                    self.declare(node, false);
                }
                self.children(node);
                self.leave(mark);
                TS_NONE
            }
            "catch_clause" => {
                let mark = self.enter();
                if let Some(p) = node.child_by_field_name("parameter") {
                    self.bind_pattern(p, TS_NONE);
                }
                self.field(node, "body");
                self.leave(mark);
                TS_NONE
            }
            "return_statement" => {
                let v = node.named_child(0).map_or(TS_NONE, |k| self.visit(k));
                if let Some(r) = self.returns.last_mut() {
                    *r = match *r {
                        Returns::Nothing => Returns::One(v),
                        _ => Returns::Several,
                    };
                }
                TS_NONE
            }
            _ => {
                self.children(node);
                TS_NONE
            }
        }
    }

    /// `x = v`: a local without a written type may hold either from here on.
    fn reassign(&mut self, left: Node<'a>, v: u32) {
        match left.kind() {
            "identifier" => {
                let name = self.text(left);
                let Some(&was) = self.locals.get(name) else {
                    return;
                };
                if was == TS_NONE || matches!(self.values[was as usize], Value::Of(_)) {
                    return;
                }
                let now = self.either(was, v);
                self.locals.insert(name, now);
            }
            "array_pattern" | "object_pattern" => {
                let mut c = left.walk();
                let kids: Vec<Node<'a>> = left.named_children(&mut c).collect();
                for k in kids {
                    self.reassign(k, TS_NONE);
                }
            }
            "pair_pattern" => {
                if let Some(k) = left.child_by_field_name("value") {
                    self.reassign(k, TS_NONE);
                }
            }
            "shorthand_property_identifier_pattern" => {
                let name = self.text(left);
                if self.locals.contains_key(name) {
                    self.locals.insert(name, TS_NONE);
                }
            }
            _ => {}
        }
    }

    fn either(&mut self, a: u32, b: u32) -> u32 {
        if a == TS_NONE || b == TS_NONE {
            TS_NONE
        } else {
            self.push(Value::Either(a, b))
        }
    }

    fn array(&mut self, node: Node<'a>) -> u32 {
        let mut c = node.walk();
        let kids: Vec<Node<'a>> = node
            .named_children(&mut c)
            .filter(|k| k.kind() != "comment")
            .collect();
        if let [only] = kids.as_slice()
            && only.kind() == "spread_element"
        {
            let v = only.named_child(0).map_or(TS_NONE, |k| self.visit(k));
            return self.off(v, Value::Copy(v));
        }
        let plain = !kids.is_empty()
            && kids.len() <= MAX_ELEMENTS
            && kids.iter().all(|k| k.kind() != "spread_element");
        let parts: Vec<u32> = kids.into_iter().map(|k| self.visit(k)).collect();
        if plain && parts.iter().any(|v| *v != TS_NONE) {
            self.push(Value::List(parts))
        } else {
            TS_NONE
        }
    }

    fn call(&mut self, node: Node<'a>) -> u32 {
        let Some(func) = node.child_by_field_name("function") else {
            self.children(node);
            return TS_NONE;
        };
        // `await f<A>()` is parsed as a call of `await f`.
        let awaited = func.kind() == "await_expression"
            && node.child_by_field_name("type_arguments").is_some();
        let func = func.named_child(0).filter(|_| awaited).unwrap_or(func);
        let callee = self.visit(func);
        if callee != TS_NONE
            && func.kind() == "member_expression"
            && let Value::Member(on, name) = self.values[callee as usize]
            && self.followed(on)
        {
            self.out.sites.push(TsSite {
                site_byte: node.start_byte() as u32,
                name: name.to_string(),
                on,
            });
        }
        let Some(args) = node.child_by_field_name("arguments") else {
            return TS_NONE;
        };
        let mut c = args.walk();
        let kids: Vec<Node<'a>> = args
            .named_children(&mut c)
            .filter(|k| k.kind() != "comment")
            .collect();
        let mut given = Vec::new();
        for (i, a) in kids.into_iter().enumerate() {
            let v = match a.kind() {
                "arrow_function" | "function_expression" => {
                    self.function(a, Some((callee, i as u32)))
                }
                _ => self.visit(a),
            };
            if i < MAX_ARGS {
                given.push(v);
            }
        }
        let v = self.off(callee, Value::Call(callee, given));
        if awaited {
            self.off(v, Value::Await(v))
        } else {
            v
        }
    }

    /// Whether the value `v` needs more than the name's own type: the type
    /// propagation reads `x.run()` with `x: A`.
    fn followed(&self, v: u32) -> bool {
        !matches!(
            &self.values[v as usize],
            Value::Global(_)
                | Value::This(..)
                | Value::New(..)
                | Value::Null
                | Value::Function(_)
                | Value::Guard
        )
    }

    fn new_expression(&mut self, node: Node<'a>) -> u32 {
        let mut first = TS_NONE;
        if let Some(args) = node.child_by_field_name("arguments") {
            let mut c = args.walk();
            let kids: Vec<Node<'a>> = args.named_children(&mut c).collect();
            for (i, k) in kids.into_iter().enumerate() {
                let v = self.visit(k);
                if i == 0 {
                    first = v;
                }
            }
        }
        let Some(class) = node.child_by_field_name("constructor") else {
            return TS_NONE;
        };
        if !matches!(class.kind(), "identifier" | "member_expression") {
            self.visit(class);
            return TS_NONE;
        }
        let name = self.text(class);
        let head = name.split('.').next().unwrap_or(name);
        if self.locals.contains_key(head) {
            return TS_NONE;
        }
        let args = node.child_by_field_name("type_arguments");
        let args = args.map_or_else(Vec::new, |a| self.types(a, 0));
        match self.named(name, args) {
            TsType::Unknown => TS_NONE,
            ty => self.push(Value::New(ty, first)),
        }
    }

    fn alias(&mut self, node: Node<'a>) {
        if self.depth > 0 {
            return;
        }
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mark = self.type_params.len();
        self.push_type_params(node, Params::Given);
        let ty = node
            .child_by_field_name("value")
            .map_or(TsType::Unknown, |t| self.ty(t, 0));
        self.type_params.truncate(mark);
        self.out.aliases.push((self.text(name).to_string(), ty));
    }

    /// The variable that holds a class: `const C = class { … }`.
    fn held_class(&self, declarator: Node<'a>) -> Option<&'a str> {
        let name = declarator.child_by_field_name("name")?;
        let value = declarator.child_by_field_name("value")?;
        (name.kind() == "identifier" && value.kind() == "class").then(|| self.text(name))
    }

    fn variable(&mut self, node: Node<'a>) {
        if self.depth == 0
            && let Some(name) = self.held_class(node)
        {
            self.held = name;
            self.field(node, "value");
            return;
        }
        let value = self.field(node, "value");
        let Some(pattern) = node.child_by_field_name("name") else {
            return;
        };
        let v = match node.child_by_field_name("type") {
            Some(t) => {
                let ty = self.ty(t, 0);
                if self.depth == 0 && pattern.kind() == "identifier" {
                    let named = (self.text(pattern).to_string(), ty.clone());
                    self.out.values_named.push(named);
                }
                self.of(ty)
            }
            None => {
                if self.depth == 0
                    && pattern.kind() == "identifier"
                    && let Some(v) = node.child_by_field_name("value")
                {
                    let ty = self.value_type(v);
                    if !matches!(&ty, TsType::Unknown | TsType::Primitive) {
                        let named = (self.text(pattern).to_string(), ty);
                        self.out.values_named.push(named);
                    }
                }
                // `let x = null;` is given its type later.
                let null = value != TS_NONE
                    && matches!(self.values[value as usize], Value::Null);
                if null { TS_NONE } else { value }
            }
        };
        self.bind_pattern(pattern, v);
    }

    fn for_in(&mut self, node: Node<'a>) {
        let mark = self.enter();
        let right = self.field(node, "right");
        let mut c = node.walk();
        let marks: Vec<&str> = node.children(&mut c).map(|k| k.kind()).collect();
        let mut v = if marks.contains(&"of") {
            self.off(right, Value::Element(right))
        } else {
            self.of(TsType::Primitive)
        };
        if marks.contains(&"await") {
            v = self.off(v, Value::Await(v));
        }
        if let Some(left) = node.child_by_field_name("left") {
            if node.child_by_field_name("kind").is_some() {
                self.bind_pattern(left, v);
            } else {
                self.visit(left);
                self.reassign(left, v);
            }
        }
        self.field(node, "body");
        self.leave(mark);
    }
}
