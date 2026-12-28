//! Reads a Java file's declarations, locals and call expressions into
//! [`JavaFacts`], for `cgg_resolve::java_types`.

use cgg_core::DefRecord;
use cgg_core::java::{
    JavaBinding, JavaClass, JavaClassKind, JavaExpr, JavaFacts, JavaField, JavaFunction,
    JavaImport, JavaLambda, JavaLocal, JavaSite, JavaTarget, JavaType, JavaTypeParam,
    NONE,
};
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

/// `definitions` are the file's, with those Lombok and the compiler
/// generate, which the tree does not show.
pub(super) fn read(tree: &Tree, source: &[u8], definitions: &[DefRecord]) -> JavaFacts {
    let root = tree.root_node();
    let mut r = Reader::new(root, source);
    r.children(root);
    r.generated(definitions);
    r.out.nested.sort_unstable();
    r.out
}

/// The function or lambda whose body is read.
pub(super) struct Body {
    /// What a lambda it returns is given to.
    pub(super) result: JavaTarget,
    pub(super) returns: Vec<u32>,
}

pub(super) struct Reader<'a> {
    pub(super) source: &'a [u8],
    pub(super) out: JavaFacts,
    known: HashMap<&'a str, u32>,
    /// The classes around the node, innermost last.
    pub(super) owners: Vec<u32>,
    pub(super) bodies: Vec<Body>,
    /// Where the innermost block, loop, function or lambda ends.
    pub(super) scope_end: u32,
    /// Where a variable that a condition's `instanceof` binds goes out of
    /// scope.
    pattern_end: u32,
}

impl<'a> Reader<'a> {
    pub(super) fn new(root: Node, source: &'a [u8]) -> Self {
        Reader {
            source,
            out: JavaFacts {
                broken: root.has_error(),
                names: vec![String::new()],
                ..Default::default()
            },
            known: HashMap::from([("", 0)]),
            owners: Vec::new(),
            bodies: Vec::new(),
            scope_end: root.end_byte() as u32,
            pattern_end: root.end_byte() as u32,
        }
    }

    pub(super) fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    pub(super) fn intern(&mut self, s: &'a str) -> u32 {
        if let Some(i) = self.known.get(s) {
            return *i;
        }
        let i = self.out.names.len() as u32;
        self.out.names.push(s.to_string());
        self.known.insert(s, i);
        i
    }

    /// A name that is not written so in the source.
    pub(super) fn intern_owned(&mut self, s: String) -> u32 {
        if let Some(i) = self.known.get(s.as_str()) {
            return *i;
        }
        self.out.names.push(s);
        self.out.names.len() as u32 - 1
    }

    pub(super) fn sym(&mut self, n: Node) -> u32 {
        let s = self.text(n);
        self.intern(s)
    }

    fn children(&mut self, node: Node) {
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.visit(k);
        }
    }

    /// Runs `f` in a scope that ends with `node`.
    pub(super) fn scoped(&mut self, node: Node, f: impl FnOnce(&mut Self)) {
        let end = node.end_byte() as u32;
        let outer = std::mem::replace(&mut self.scope_end, end);
        let pattern = std::mem::replace(&mut self.pattern_end, end);
        f(self);
        self.scope_end = outer;
        self.pattern_end = pattern;
    }

    fn visit(&mut self, node: Node) {
        match node.kind() {
            "package_declaration" => {
                if let Some(n) = named_child(node, &["scoped_identifier", "identifier"]) {
                    self.out.package = squeezed(self.text(n));
                }
            }
            "import_declaration" => self.import(node),
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration" => self.class(node),
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration" => self.function(node),
            "static_initializer" => {
                self.body(JavaTarget::Unknown, |r| {
                    r.scoped(node, |r| r.children(node));
                });
            }
            "block"
            | "constructor_body"
            | "for_statement"
            | "catch_clause"
            | "switch_rule"
            | "switch_block_statement_group" => {
                self.scoped(node, |r| r.children(node));
            }
            "enhanced_for_statement" => self.scoped(node, |r| r.for_each(node)),
            "try_with_resources_statement" => self.try_with(node),
            "resource" => self.resource(node),
            "if_statement" | "while_statement" => self.conditional(node),
            "formal_parameter" => {
                let ty = self.type_of(node, node);
                self.bind(node.child_by_field_name("name"), JavaBinding::Type(ty));
            }
            "spread_parameter" => {
                let (ty, name) = self.spread(node);
                self.bind(name, JavaBinding::Type(ty));
            }
            "catch_formal_parameter" => {
                let of = named_child(node, &["catch_type"])
                    .filter(|t| t.named_child_count() == 1)
                    .and_then(|t| t.named_child(0))
                    .map_or(JavaBinding::Unknown, |t| {
                        let ty = self.ty(t);
                        JavaBinding::Type(self.push_type(ty))
                    });
                self.bind(node.child_by_field_name("name"), of);
            }
            "local_variable_declaration" => self.local(node),
            "field_declaration" | "constant_declaration" => self.field(node),
            "enum_constant" => self.enum_constant(node),
            "return_statement" | "yield_statement" => {
                let is_return = node.kind() == "return_statement";
                if let Some(e) = operand(node) {
                    let e = self.expr(e);
                    if is_return && let Some(b) = self.bodies.last_mut() {
                        b.returns.push(e);
                        let target = b.result;
                        self.give(e, target);
                    }
                }
            }
            "type_pattern" | "record_pattern_component" => self.pattern(node),
            "annotation"
            | "marker_annotation"
            | "line_comment"
            | "block_comment"
            | "identifier"
            | "type_identifier"
            | "modifiers"
            | "generic_type"
            | "scoped_type_identifier"
            | "array_type"
            | "type_parameters" => {}
            _ if is_expression(node.kind()) => {
                self.expr(node);
            }
            _ => self.children(node),
        }
    }

    fn import(&mut self, node: Node) {
        let Some(path) = named_child(node, &["scoped_identifier", "identifier"]) else {
            return;
        };
        let path = squeezed(self.text(path));
        let mut c = node.walk();
        let (mut star, mut is_static) = (false, false);
        for k in node.children(&mut c) {
            star |= k.kind() == "asterisk";
            is_static |= k.kind() == "static";
        }
        self.out.imports.push(JavaImport {
            path,
            star,
            is_static,
            alias: None,
        });
    }

    fn type_params(&mut self, node: Node) -> (u32, u32) {
        let from = self.out.params.len() as u32;
        if let Some(list) = node.child_by_field_name("type_parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let Some(n) = named_child(p, &["type_identifier", "identifier"]) else {
                    continue;
                };
                let bound = named_child(p, &["type_bound"])
                    .and_then(|b| b.named_child(0))
                    .map_or(NONE, |b| {
                        let ty = self.ty(b);
                        self.push_type(ty)
                    });
                let name = self.sym(n);
                self.out.params.push(JavaTypeParam {
                    name,
                    bound,
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                });
            }
        }
        (from, self.out.params.len() as u32 - from)
    }

    fn class(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return self.children(node);
        };
        let name = self.sym(name);
        let mut bases = Vec::new();
        let mut extends = false;
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if matches!(
                k.kind(),
                "superclass" | "super_interfaces" | "extends_interfaces"
            ) {
                extends |= k.kind() == "superclass";
                self.types_in(k, &mut bases);
            }
        }
        let params = self.type_params(node);
        let kind = match node.kind() {
            "class_declaration" | "record_declaration" => JavaClassKind::Class,
            "enum_declaration" => JavaClassKind::Enum,
            _ => JavaClassKind::Interface,
        };
        let owner = self.enter(node, name, kind, bases, extends, params);
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if p.kind() == "formal_parameter"
                    && let Some(n) = p.child_by_field_name("name")
                {
                    let ty = self.type_of(p, p);
                    let name = self.sym(n);
                    self.out.fields.push(JavaField { owner, name, ty });
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.class_body(body);
        }
        self.owners.pop();
    }

    fn class_body(&mut self, body: Node) {
        self.body(JavaTarget::Unknown, |r| {
            r.scoped(body, |r| r.children(body));
        });
    }

    pub(super) fn enter(
        &mut self,
        node: Node,
        name: u32,
        kind: JavaClassKind,
        bases: Vec<u32>,
        extends: bool,
        params: (u32, u32),
    ) -> u32 {
        let at = self.out.classes.len() as u32;
        self.out.classes.push(JavaClass {
            name,
            outer: self.owners.last().copied().unwrap_or(NONE),
            kind,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            bases,
            extends,
            params,
        });
        self.owners.push(at);
        at
    }

    fn types_in(&mut self, node: Node, out: &mut Vec<u32>) {
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if k.kind() == "type_list" {
                self.types_in(k, out);
            } else if !k.kind().contains("comment") {
                let ty = self.ty(k);
                out.push(self.push_type(ty));
            }
        }
    }

    /// Runs `f` for the body of a function, which returns to `result`.
    pub(super) fn body(
        &mut self,
        result: JavaTarget,
        f: impl FnOnce(&mut Self),
    ) -> Vec<u32> {
        self.bodies.push(Body {
            result,
            returns: Vec::new(),
        });
        f(self);
        self.bodies.pop().map(|b| b.returns).unwrap_or_default()
    }

    fn function(&mut self, node: Node) {
        let (Some(name), Some(owner)) =
            (node.child_by_field_name("name"), self.owners.last())
        else {
            return self.children(node);
        };
        let owner = *owner;
        let mut params = Vec::new();
        let mut varargs = false;
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                match p.kind() {
                    "formal_parameter" => params.push(self.type_of(p, p)),
                    "spread_parameter" => {
                        params.push(self.spread(p).0);
                        varargs = true;
                    }
                    _ => {}
                }
            }
        }
        self.type_params(node);
        let returns = self.type_of(node, node);
        let name = self.sym(name);
        // A compact constructor takes the record's components.
        if node.kind() != "compact_constructor_declaration" {
            self.out.functions.push(JavaFunction {
                start_byte: node.start_byte() as u32,
                owner,
                name,
                constructor: node.kind() == "constructor_declaration",
                is_static: super::java::has_modifier(node, "static"),
                declared_only: node.child_by_field_name("body").is_none()
                    && !super::java::has_modifier(node, "native"),
                varargs,
                params,
                returns,
            });
        }
        self.body(JavaTarget::Type(returns), |r| {
            r.scoped(node, |r| r.children(node));
        });
    }

    fn enum_constant(&mut self, node: Node) {
        let (Some(owner), Some(n)) = (
            self.owners.last().copied(),
            node.child_by_field_name("name"),
        ) else {
            return;
        };
        let name = self.sym(n);
        self.out.fields.push(JavaField {
            owner,
            name,
            ty: NONE,
        });
        if let Some(args) = node.child_by_field_name("arguments") {
            self.children(args);
        }
        if let Some(body) = node.child_by_field_name("body") {
            let of = self.out.classes[owner as usize].name;
            let ty = self.push_type(JavaType {
                name: of,
                ..Default::default()
            });
            self.enter(body, 0, JavaClassKind::Class, vec![ty], true, (0, 0));
            self.class_body(body);
            self.owners.pop();
        }
    }

    pub(super) fn push_type(&mut self, ty: JavaType) -> u32 {
        // Most types repeat the one before (`String a, String b`).
        if self.out.types.last() != Some(&ty) {
            self.out.types.push(ty);
        }
        self.out.types.len() as u32 - 1
    }

    pub(super) fn named_type(&mut self, name: &'static str) -> u32 {
        let name = self.intern(name);
        self.push_type(JavaType {
            name,
            ..Default::default()
        })
    }

    /// The type `node` writes for what `named` names: `int a[]` is an array.
    fn type_of(&mut self, node: Node, named: Node) -> u32 {
        let mut ty = node
            .child_by_field_name("type")
            .map(|t| self.ty(t))
            .unwrap_or_default();
        ty.dims = ty.dims.saturating_add(self.dims(named));
        self.push_type(ty)
    }

    fn dims(&self, node: Node) -> u8 {
        node.child_by_field_name("dimensions").map_or(0, |d| {
            self.text(d).bytes().filter(|b| *b == b'[').count().min(200) as u8
        })
    }

    /// The array `T... xs` is, and its name.
    fn spread<'t>(&mut self, node: Node<'t>) -> (u32, Option<Node<'t>>) {
        let mut ty = JavaType::default();
        let mut name = None;
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            match k.kind() {
                "modifiers" | "annotation" | "marker_annotation" => {}
                "variable_declarator" => name = k.child_by_field_name("name"),
                _ => ty = self.ty(k),
            }
        }
        ty.dims = ty.dims.saturating_add(1);
        (self.push_type(ty), name)
    }

    fn ty(&mut self, t: Node) -> JavaType {
        match t.kind() {
            "void_type" => JavaType::default(),
            "array_type" => {
                let mut of = t
                    .child_by_field_name("element")
                    .map(|e| self.ty(e))
                    .unwrap_or_default();
                of.dims = of.dims.saturating_add(self.dims(t));
                of
            }
            "annotated_type" | "wildcard" => {
                let mut c = t.walk();
                let of = t
                    .named_children(&mut c)
                    .filter(|k| !k.kind().contains("annotation") && k.kind() != "super")
                    .last();
                of.map(|t| self.ty(t)).unwrap_or_default()
            }
            "generic_type" => {
                let mut c = t.walk();
                let mut out = JavaType::default();
                for k in t.named_children(&mut c) {
                    if k.kind() == "type_arguments" {
                        let mut a = k.walk();
                        for arg in k.named_children(&mut a) {
                            if !arg.kind().contains("comment") {
                                let arg = self.ty(arg);
                                out.args.push(arg);
                            }
                        }
                        // `new Box<>()` has none, like the raw `Box`.
                    } else if out.name == 0 {
                        out.name = self.ty(k).name;
                    }
                }
                out
            }
            _ => {
                let s = self.text(t);
                let name = if s == "var" {
                    0
                } else if s
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || b == b'<' || b == b'@')
                {
                    // `Outer<A>.Inner`, `java.lang.@Nullable String`.
                    self.intern_owned(plain_path(s))
                } else {
                    self.intern(s)
                };
                JavaType {
                    name,
                    ..Default::default()
                }
            }
        }
    }

    pub(super) fn bind(&mut self, name: Option<Node>, of: JavaBinding) {
        let end = self.scope_end;
        self.bind_until(name, of, end);
    }

    fn bind_until(&mut self, name: Option<Node>, of: JavaBinding, end_byte: u32) {
        let Some(n) = name.filter(|n| n.kind() == "identifier") else {
            return;
        };
        let name = self.sym(n);
        self.out.locals.push(JavaLocal {
            name,
            of,
            start_byte: n.start_byte() as u32,
            end_byte,
        });
    }

    fn for_each(&mut self, node: Node) {
        let value = node.child_by_field_name("value").map(|v| self.expr(v));
        let ty = self.type_of(node, node);
        let of = match value {
            _ if self.out.types[ty as usize].name != 0 => JavaBinding::Type(ty),
            Some(v) => JavaBinding::Element(v),
            None => JavaBinding::Unknown,
        };
        self.bind(node.child_by_field_name("name"), of);
        if let Some(b) = node.child_by_field_name("body") {
            self.visit(b);
        }
    }

    fn try_with(&mut self, node: Node) {
        let body = node.child_by_field_name("body");
        self.scoped(body.unwrap_or(node), |r| {
            for k in [node.child_by_field_name("resources"), body]
                .into_iter()
                .flatten()
            {
                r.children(k);
            }
        });
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if matches!(k.kind(), "catch_clause" | "finally_clause") {
                self.visit(k);
            }
        }
    }

    fn resource(&mut self, node: Node) {
        let Some(v) = node.child_by_field_name("value") else {
            return self.children(node);
        };
        self.declare(node, node, Some(v));
    }

    /// The variable `named` of the declaration `node`, and its value.
    fn declare(&mut self, node: Node, named: Node, value: Option<Node>) {
        let ty = self.type_of(node, named);
        let typed = self.out.types[ty as usize].name != 0;
        let value = value.map(|v| {
            let e = if v.kind() == "array_initializer" {
                self.children(v);
                self.push(v, JavaExpr::Unknown)
            } else {
                self.expr(v)
            };
            if typed {
                self.give(e, JavaTarget::Type(ty));
            }
            e
        });
        let of = match value {
            _ if typed => JavaBinding::Type(ty),
            Some(v) => JavaBinding::Value(v),
            None => JavaBinding::Unknown,
        };
        self.bind(named.child_by_field_name("name"), of);
    }

    fn local(&mut self, node: Node) {
        let mut c = node.walk();
        for d in node.children_by_field_name("declarator", &mut c) {
            self.declare(node, d, d.child_by_field_name("value"));
        }
    }

    fn field(&mut self, node: Node) {
        let mut c = node.walk();
        for d in node.children_by_field_name("declarator", &mut c) {
            let ty = self.type_of(node, d);
            if let (Some(owner), Some(n)) =
                (self.owners.last().copied(), d.child_by_field_name("name"))
            {
                let name = self.sym(n);
                self.out.fields.push(JavaField { owner, name, ty });
            }
            if let Some(v) = d.child_by_field_name("value") {
                if v.kind() == "array_initializer" {
                    self.children(v);
                } else {
                    let e = self.expr(v);
                    self.give(e, JavaTarget::Type(ty));
                }
            }
        }
    }

    /// `if (o instanceof T x) … else …`: `x` lasts to the end of the first
    /// branch, and past the statement where the test is negated.
    fn conditional(&mut self, node: Node) {
        let then = node
            .child_by_field_name("consequence")
            .or_else(|| node.child_by_field_name("body"));
        if let Some(cond) = node.child_by_field_name("condition") {
            let end = then.map_or(node, |t| t).end_byte() as u32;
            let outer = std::mem::replace(&mut self.pattern_end, end);
            self.visit(cond);
            self.pattern_end = outer;
        }
        for k in [then, node.child_by_field_name("alternative")]
            .into_iter()
            .flatten()
        {
            // `else if (…)` binds nothing after itself.
            self.scoped(k, |r| r.visit(k));
        }
    }

    /// `T x` of `case T x` or of a record pattern.
    fn pattern(&mut self, node: Node) {
        let mut c = node.walk();
        let kids: Vec<Node> = node
            .named_children(&mut c)
            .filter(|k| !k.kind().contains("comment"))
            .collect();
        match kids.as_slice() {
            [t, n] if n.kind() == "identifier" => {
                let ty = self.ty(*t);
                let of = match ty.name {
                    0 => JavaBinding::Unknown,
                    _ => JavaBinding::Type(self.push_type(ty)),
                };
                let end = self.pattern_end;
                self.bind_until(Some(*n), of, end);
            }
            _ => self.children(node),
        }
    }

    pub(super) fn push(&mut self, node: Node, e: JavaExpr) -> u32 {
        self.out.exprs.push((node.start_byte() as u32, e));
        self.out.exprs.len() as u32 - 1
    }

    /// Says what the value `e` is given to, where it is a lambda.
    pub(super) fn give(&mut self, e: u32, target: JavaTarget) {
        match self.out.exprs[e as usize].1 {
            JavaExpr::Lambda(l) => self.out.lambdas[l as usize].target = target,
            JavaExpr::Either(a, b) => {
                self.give(a, target);
                self.give(b, target);
            }
            JavaExpr::Call { .. } => {
                if let JavaTarget::Argument(to, at) = target {
                    self.out.nested.push((e, to, at));
                }
            }
            _ => {}
        }
    }

    /// The arguments of the call or construction `of`.
    fn args(&mut self, of: u32, list: Option<Node>) -> (u32, u16) {
        let mut given = Vec::new();
        if let Some(list) = list {
            let mut c = list.walk();
            for a in list.named_children(&mut c) {
                if !a.kind().contains("comment") {
                    let e = self.expr(a);
                    self.give(e, JavaTarget::Argument(of, given.len().min(9999) as u16));
                    given.push(e);
                }
            }
        }
        given.truncate(usize::from(u16::MAX));
        let from = self.out.args.len() as u32;
        self.out.args.extend(&given);
        (from, given.len() as u16)
    }

    fn unknown(&mut self, node: Node) -> u32 {
        self.children(node);
        self.push(node, JavaExpr::Unknown)
    }

    pub(super) fn value(&mut self, node: Node, name: &'static str) -> u32 {
        let ty = self.named_type(name);
        self.push(node, JavaExpr::Value(ty))
    }

    /// Reads an expression, and every call in it.
    fn expr(&mut self, node: Node) -> u32 {
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "identifier" => {
                let name = self.sym(node);
                self.push(node, JavaExpr::Name(name))
            }
            "this" => self.push(node, JavaExpr::This(0)),
            "super" => self.push(node, JavaExpr::Super),
            "parenthesized_expression" => match operand(node) {
                Some(e) => self.expr(e),
                None => self.unknown(node),
            },
            "field_access" => {
                let (Some(on), Some(f)) = (field("object"), field("field")) else {
                    return self.unknown(node);
                };
                if f.kind() == "this" {
                    let name = self.sym(on);
                    return self.push(node, JavaExpr::This(name));
                }
                // `T.super.f`.
                let on = match named_child(node, &["super"]) {
                    Some(s) if s.id() != on.id() => self.push(s, JavaExpr::Unknown),
                    _ => self.expr(on),
                };
                let name = self.sym(f);
                self.push(node, JavaExpr::Member(on, name))
            }
            "method_invocation" => self.call(node),
            "object_creation_expression" => self.construction(node),
            "array_access" => {
                let on = field("array").map(|a| self.expr(a));
                if let Some(i) = field("index") {
                    self.expr(i);
                }
                self.push(node, on.map_or(JavaExpr::Unknown, JavaExpr::Index))
            }
            "cast_expression" => {
                let ty = self.type_of(node, node);
                if let Some(v) = field("value") {
                    let e = self.expr(v);
                    self.give(e, JavaTarget::Type(ty));
                }
                self.push(node, JavaExpr::Value(ty))
            }
            "array_creation_expression" => {
                let mut dims = 0u8;
                let mut c = node.walk();
                for k in node.named_children(&mut c) {
                    match k.kind() {
                        "dimensions_expr" => {
                            dims = dims.saturating_add(1);
                            self.children(k);
                        }
                        "dimensions" => {
                            let n = self.text(k).bytes().filter(|b| *b == b'[').count();
                            dims = dims.saturating_add(n.min(200) as u8);
                        }
                        "array_initializer" => self.children(k),
                        _ => {}
                    }
                }
                let mut ty = field("type").map(|t| self.ty(t)).unwrap_or_default();
                ty.dims = ty.dims.saturating_add(dims);
                let ty = self.push_type(ty);
                self.push(node, JavaExpr::Value(ty))
            }
            "ternary_expression" => {
                let (Some(a), Some(b)) = (field("consequence"), field("alternative"))
                else {
                    return self.unknown(node);
                };
                let end = a.end_byte() as u32;
                let outer = std::mem::replace(&mut self.pattern_end, end);
                if let Some(c) = field("condition") {
                    self.expr(c);
                }
                self.pattern_end = outer;
                let (a, b) = (self.expr(a), self.expr(b));
                self.push(node, JavaExpr::Either(a, b))
            }
            "binary_expression" => {
                let of = self.binary(node);
                let op = field("operator").map_or("", |o| self.text(o));
                match (op, of) {
                    ("==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||", _) => {
                        self.value(node, "boolean")
                    }
                    ("+", _) if self.joins(node) => self.value(node, "String"),
                    ("+" | "-" | "*" | "/" | "%", Some((a, b))) => {
                        self.push(node, JavaExpr::Sum(a, b))
                    }
                    _ => self.push(node, JavaExpr::Unknown),
                }
            }
            "instanceof_expression" => {
                if let Some(l) = field("left") {
                    self.expr(l);
                }
                if let Some(p) = field("pattern") {
                    self.visit(p);
                }
                if let (Some(t), Some(n)) = (field("right"), field("name")) {
                    let ty = self.ty(t);
                    let ty = self.push_type(ty);
                    let end = self.pattern_end;
                    self.bind_until(Some(n), JavaBinding::Type(ty), end);
                }
                self.value(node, "boolean")
            }
            "assignment_expression" => {
                let left = field("left").map(|l| self.expr(l));
                if let Some(r) = field("right") {
                    self.expr(r);
                }
                left.unwrap_or_else(|| self.push(node, JavaExpr::Unknown))
            }
            "unary_expression" => {
                let not = field("operator").is_some_and(|o| self.text(o) == "!");
                let outer = self.pattern_end;
                if not {
                    self.pattern_end = self.scope_end;
                }
                self.children(node);
                self.pattern_end = outer;
                self.value(node, "int")
            }
            "update_expression" => {
                self.children(node);
                self.value(node, "int")
            }
            "lambda_expression" => self.lambda(node),
            "method_reference" => self.method_ref(node),
            "string_literal" | "text_block" => self.value(node, "String"),
            "null_literal" => self.push(node, JavaExpr::Null),
            "true" | "false" => self.value(node, "boolean"),
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "octal_integer_literal"
            | "binary_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_floating_point_literal" => {
                let float = node.kind().contains("floating");
                let last = node.end_byte().checked_sub(1).map(|i| self.source[i]);
                let ty = match last {
                    Some(b'l' | b'L') if !float => "long",
                    Some(b'f' | b'F') if float => "float",
                    _ if float => "double",
                    _ => "int",
                };
                self.value(node, ty)
            }
            "character_literal" => self.value(node, "char"),
            "class_literal" => {
                let ty = node.named_child(0).map(|t| self.ty(t)).unwrap_or_default();
                let ty = self.push_type(ty);
                self.push(node, JavaExpr::ClassOf(ty))
            }
            "type_identifier"
            | "scoped_type_identifier"
            | "generic_type"
            | "array_type"
            | "integral_type"
            | "floating_point_type"
            | "boolean_type" => {
                let ty = self.ty(node);
                let ty = self.push_type(ty);
                self.push(node, JavaExpr::Type(ty))
            }
            _ => self.unknown(node),
        }
    }

    /// Reads the operands of `a + b + c + …`, which nests to the left;
    /// the two of a plain `a + b` are given back.
    fn binary(&mut self, node: Node) -> Option<(u32, u32)> {
        let mut read = [None; 2];
        for (f, to) in ["left", "right"].into_iter().zip(&mut read) {
            match node.child_by_field_name(f) {
                Some(k) if k.kind() == "binary_expression" => {
                    self.binary(k);
                }
                Some(k)
                    if is_expression(k.kind())
                        || k.kind().ends_with("_literal")
                            && k.kind() != "string_literal" =>
                {
                    *to = Some(self.expr(k));
                }
                _ => {}
            }
        }
        read[0].zip(read[1])
    }

    /// Whether one of the values `a + b + …` adds is a string as written.
    fn joins(&self, node: Node) -> bool {
        let string = |n: Node| matches!(n.kind(), "string_literal" | "text_block");
        let mut at = node;
        while at.kind() == "binary_expression" {
            let plus = at.child_by_field_name("operator");
            if plus.is_none_or(|o| self.text(o) != "+") {
                return false;
            }
            if at.child_by_field_name("right").is_some_and(string) {
                return true;
            }
            match at.child_by_field_name("left") {
                Some(l) => at = l,
                None => return false,
            }
        }
        string(at)
    }

    fn call(&mut self, node: Node) -> u32 {
        let Some(n) = node.child_by_field_name("name") else {
            return self.unknown(node);
        };
        // Recorded before those inside it, as the references are.
        let e = self.push(node, JavaExpr::Unknown);
        self.out.sites.push(JavaSite {
            site_byte: node.start_byte() as u32,
            expr: e,
        });
        let name = self.sym(n);
        let object = node.child_by_field_name("object");
        let on = match (object, named_child(node, &["super"])) {
            // `T.super.m()`.
            (Some(o), Some(s)) if s.id() != o.id() => self.push(s, JavaExpr::Unknown),
            (Some(o), _) => match (self.expr(o), operand(o)) {
                // Of these only a string has methods.
                (_, Some(v))
                    if o.kind() == "parenthesized_expression"
                        && v.kind() == "binary_expression" =>
                {
                    self.value(o, "String")
                }
                (e, _) => e,
            },
            (None, _) => NONE,
        };
        let (args, count) = self.args(e, node.child_by_field_name("arguments"));
        self.out.exprs[e as usize].1 = JavaExpr::Call {
            on,
            name,
            args,
            count,
        };
        e
    }

    fn construction(&mut self, node: Node) -> u32 {
        let e = self.push(node, JavaExpr::Unknown);
        let Some(t) = node.child_by_field_name("type") else {
            self.children(node);
            return e;
        };
        // `outer.new Inner()`.
        let within = node.child(0).filter(|c| c.kind() != "new" && c.is_named());
        if let Some(o) = within {
            self.expr(o);
        }
        let ty = self.ty(t);
        let ty = self.push_type(ty);
        let (args, count) = self.args(e, node.child_by_field_name("arguments"));
        if let Some(body) = named_child(node, &["class_body"]) {
            let at = self.enter(body, 0, JavaClassKind::Class, vec![ty], false, (0, 0));
            self.class_body(body);
            self.owners.pop();
            self.out.exprs[e as usize].1 = JavaExpr::Anonymous(at);
        } else if within.is_none() {
            self.out.exprs[e as usize].1 = JavaExpr::New { ty, args, count };
        }
        e
    }

    fn lambda(&mut self, node: Node) -> u32 {
        let at = self.out.lambdas.len() as u32;
        let count = node.child_by_field_name("parameters").map_or(0, |p| {
            let mut c = p.walk();
            match p.kind() {
                "identifier" => 1,
                _ => p
                    .named_children(&mut c)
                    .filter(|k| !k.is_extra())
                    .count()
                    .min(999) as u16,
            }
        });
        self.out.lambdas.push(JavaLambda {
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            delegate: NONE,
            count,
            target: JavaTarget::Unknown,
            returns: Vec::new(),
        });
        let e = self.push(node, JavaExpr::Lambda(at));
        let mut returns = Vec::new();
        self.scoped(node, |r| {
            if let Some(p) = node.child_by_field_name("parameters") {
                match p.kind() {
                    "identifier" => r.bind(Some(p), JavaBinding::Param(at, 0)),
                    "inferred_parameters" => {
                        let mut c = p.walk();
                        let ids = p.named_children(&mut c);
                        for (i, id) in
                            ids.filter(|k| k.kind() == "identifier").enumerate()
                        {
                            r.bind(Some(id), JavaBinding::Param(at, i.min(999) as u16));
                        }
                    }
                    _ => r.children(p),
                }
            }
            let Some(b) = node.child_by_field_name("body") else {
                return;
            };
            returns = r.body(JavaTarget::Unknown, |r| {
                if b.kind() == "block" {
                    r.visit(b);
                } else {
                    let e = r.expr(b);
                    if let Some(b) = r.bodies.last_mut() {
                        b.returns.push(e);
                    }
                }
            });
        });
        self.out.lambdas[at as usize].returns = returns;
        e
    }

    fn method_ref(&mut self, node: Node) -> u32 {
        let mut c = node.walk();
        let kids: Vec<Node> = node.children(&mut c).collect();
        let on = kids
            .iter()
            .find(|n| n.is_named() && n.kind() != "type_arguments");
        let Some(on) = on else {
            return self.push(node, JavaExpr::Unknown);
        };
        let name = kids
            .iter()
            .rfind(|n| n.kind() == "identifier" && n.id() != on.id())
            .copied();
        let constructs = kids.iter().any(|n| n.kind() == "new");
        let on = self.expr(*on);
        let name = match name {
            Some(n) if !constructs => self.sym(n),
            _ if constructs => 0,
            _ => return self.push(node, JavaExpr::Unknown),
        };
        self.push(node, JavaExpr::MethodRef(on, name))
    }

    /// The members Lombok and the compiler generate, and the classes they
    /// are in where the source does not write them (`Foo.FooBuilder`).
    pub(super) fn generated(&mut self, definitions: &[DefRecord]) {
        let written: std::collections::HashSet<u32> =
            self.out.functions.iter().map(|f| f.start_byte).collect();
        let made = |d: &&DefRecord| {
            d.start_byte == d.end_byte
                && !written.contains(&d.start_byte)
                && d.attributes.iter().any(|a| a.starts_with("derive:"))
        };
        if !definitions.iter().any(|d| made(&d)) {
            return;
        }
        let mut by_path: HashMap<String, u32> = HashMap::new();
        for i in 0..self.out.classes.len() {
            if self.out.classes[i].name != 0
                && let Some(path) = self.path_of(i)
            {
                by_path.entry(path).or_insert(i as u32);
            }
        }
        for d in definitions.iter().filter(made) {
            let Some((owner, _)) = d.qualified_name.rsplit_once('.') else {
                continue;
            };
            let owner = match by_path.get(owner) {
                Some(o) => *o,
                None => {
                    let Some((outer, name)) = owner
                        .rsplit_once('.')
                        .and_then(|(o, n)| Some((*by_path.get(o)?, n)))
                    else {
                        continue;
                    };
                    let name = self.intern_owned(name.to_string());
                    let at = self.out.classes.len() as u32;
                    self.out.classes.push(JavaClass {
                        name,
                        outer,
                        kind: JavaClassKind::Class,
                        start_byte: 0,
                        end_byte: 0,
                        bases: Vec::new(),
                        extends: false,
                        params: (0, 0),
                    });
                    by_path.insert(owner.to_string(), at);
                    at
                }
            };
            let sig = without_annotations(&d.signature_hint);
            let Some((head, params)) = signature(&sig, &d.simple_name) else {
                continue;
            };
            let returns = self.written(head.result);
            let params = params.into_iter().map(|p| self.written(p)).collect();
            let name = self.intern_owned(d.simple_name.clone());
            self.out.functions.push(JavaFunction {
                start_byte: d.start_byte,
                owner,
                name,
                // An untyped Groovy property's getter has no type either.
                constructor: head.result.is_empty()
                    && self.out.name(self.out.classes[owner as usize].name)
                        == d.simple_name,
                is_static: head.is_static,
                declared_only: false,
                varargs: false,
                params,
                returns,
            });
        }
    }

    fn path_of(&self, class: usize) -> Option<String> {
        let mut names = Vec::new();
        let mut at = class as u32;
        while at != NONE {
            let c = &self.out.classes[at as usize];
            names.push(self.out.name(c.name));
            at = c.outer;
        }
        if !self.out.package.is_empty() {
            names.push(&self.out.package);
        }
        names.reverse();
        Some(names.join("."))
    }

    /// A type written in a generated signature.
    fn written(&mut self, s: &str) -> u32 {
        let mut rest = s;
        let ty = self.parse(&mut rest, 0);
        self.push_type(ty)
    }

    fn parse(&mut self, s: &mut &str, depth: u32) -> JavaType {
        let mut out = JavaType::default();
        if depth > 32 {
            *s = "";
            return out;
        }
        *s = s.trim_start();
        for word in ["?", "extends ", "super "] {
            if let Some(r) = s.strip_prefix(word) {
                *s = r.trim_start();
            }
        }
        let end = s
            .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.')))
            .unwrap_or(s.len());
        let (name, rest) = s.split_at(end);
        out.name = self.intern_owned(name.to_string());
        *s = rest.trim_start();
        if let Some(r) = s.strip_prefix('<') {
            *s = r;
            while !s.is_empty() {
                let before = s.len();
                let arg = self.parse(s, depth + 1);
                out.args.push(arg);
                *s = s.trim_start();
                if let Some(r) = s.strip_prefix(',') {
                    *s = r;
                } else if let Some(r) = s.strip_prefix('>') {
                    *s = r.trim_start();
                    break;
                }
                if s.len() == before {
                    // Nothing read: not a type.
                    *s = "";
                }
            }
        }
        while let Some(r) = s.strip_prefix("[]") {
            out.dims = out.dims.saturating_add(1);
            *s = r.trim_start();
        }
        out
    }
}

struct Head<'s> {
    is_static: bool,
    /// Empty for a constructor.
    result: &'s str,
}

/// `List<Label> getLabels()` of `List<@Valid Label> getLabels()`: a generated
/// member keeps the annotations of the field it is made for.
fn without_annotations(sig: &str) -> std::borrow::Cow<'_, str> {
    if !sig.contains('@') {
        return sig.into();
    }
    let mut out = String::with_capacity(sig.len());
    let mut rest = sig;
    while let Some(at) = rest.find('@') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let end = rest
            .find(|c: char| !c.is_alphanumeric() && c != '.' && c != '_')
            .unwrap_or(rest.len());
        rest = &rest[end..];
        if rest.starts_with('(') {
            let mut depth = 0;
            let mut quoted = false;
            let close = rest.char_indices().find(|(_, c)| {
                match c {
                    '"' => quoted = !quoted,
                    '(' if !quoted => depth += 1,
                    ')' if !quoted => depth -= 1,
                    _ => {}
                }
                depth == 0
            });
            rest = close.map_or("", |(i, _)| &rest[i + 1..]);
        }
        rest = rest.trim_start();
    }
    out.push_str(rest);
    out.into()
}

/// The parts of `public static List<T> name(A a, B b)`; `None` where the
/// signature has type parameters of its own.
fn signature<'s>(sig: &'s str, name: &str) -> Option<(Head<'s>, Vec<&'s str>)> {
    let open = sig.find('(')?;
    let mut head = sig[..open].trim_end().strip_suffix(name)?.trim();
    let mut is_static = false;
    while let Some((word, rest)) = head.split_once(char::is_whitespace) {
        match word {
            "static" => is_static = true,
            "public" | "protected" | "private" | "final" | "abstract" => {}
            _ => break,
        }
        head = rest.trim_start();
    }
    if matches!(head, "public" | "protected" | "private") {
        head = "";
    }
    if head.starts_with('<') || head.contains('@') {
        return None;
    }
    let inner = &sig[open + 1..sig.rfind(')').filter(|e| *e > open)?];
    let mut params = Vec::new();
    let (mut depth, mut from) = (0i32, 0);
    for (i, c) in inner.char_indices() {
        match c {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                params.push(inner[from..i].trim());
                from = i + 1;
            }
            _ => {}
        }
    }
    if !inner[from..].trim().is_empty() {
        params.push(inner[from..].trim());
    }
    Some((
        Head {
            is_static,
            result: head,
        },
        params,
    ))
}

pub(super) fn named_child<'t>(node: Node<'t>, kinds: &[&str]) -> Option<Node<'t>> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .find(|k| kinds.contains(&k.kind()))
}

fn operand(node: Node) -> Option<Node> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .find(|k| !k.kind().contains("comment"))
}

pub(super) fn squeezed(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// `Outer<A>.Inner`, `java.lang.@Nullable String`: the path alone.
fn plain_path(s: &str) -> String {
    let mut out = String::new();
    let (mut depth, mut skip) = (0u32, false);
    for c in s.chars() {
        match c {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            '@' => skip = true,
            c if c.is_whitespace() => skip = false,
            _ if !skip => out.push(c),
            _ => {}
        }
    }
    out
}

fn is_expression(kind: &str) -> bool {
    matches!(
        kind,
        "identifier"
            | "this"
            | "super"
            | "assignment_expression"
            | "binary_expression"
            | "instanceof_expression"
            | "ternary_expression"
            | "update_expression"
            | "unary_expression"
            | "cast_expression"
            | "parenthesized_expression"
            | "object_creation_expression"
            | "field_access"
            | "array_access"
            | "method_invocation"
            | "method_reference"
            | "lambda_expression"
            | "array_creation_expression"
    )
}
