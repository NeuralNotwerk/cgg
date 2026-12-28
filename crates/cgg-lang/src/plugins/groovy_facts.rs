//! Reads a Groovy file's declarations, locals and call expressions into the
//! [`JavaFacts`] a Java file has, for `cgg_resolve::java_types`, which reads
//! the two languages' classes together.
//!
//! What only the running program knows is left without a type: a variable
//! declared with `def` and assigned more than once, a method that declares
//! no result. A script's own functions and statements belong to a class
//! without a name around the file.

use super::groovy::{
    MEMBER_ACCESSES, TYPE_DECLARATIONS, continues_a_command_chain, is_constructor,
    member_name,
};
use super::java_facts::{Reader, named_child, squeezed};
use cgg_core::DefRecord;
use cgg_core::java::{
    ANY_COUNT, JavaBinding, JavaClassKind, JavaExpr, JavaFacts, JavaField, JavaFunction,
    JavaImport, JavaLambda, JavaLocal, JavaSite, JavaTarget, JavaType, JavaTypeParam,
    NONE,
};
use std::collections::HashMap;
use tree_sitter::{Node, Tree};

/// `definitions` are the file's, with the members the compiler generates.
/// Also gives the variables without a written type that are given values of
/// more than one type, each by its name and where it is declared.
pub(super) fn read(
    tree: &Tree,
    source: &[u8],
    definitions: &[DefRecord],
) -> (JavaFacts, Vec<(String, u32)>) {
    let root = tree.root_node();
    let mut g = Groovy {
        r: Reader::new(root, source),
        assigned: HashMap::new(),
        untyped: HashMap::new(),
        blocks: vec![Block {
            around: NONE,
            start: 0,
            end: u32::MAX,
            statement: 0,
            joined: false,
            later: false,
        }],
        block: 0,
        statement: 0,
        whole: 0,
        body: 0,
    };
    g.r.out.groovy = true;
    let mut c = root.walk();
    let script = root.named_children(&mut c).any(|k| {
        !TYPE_DECLARATIONS.contains(&k.kind())
            && !k.kind().ends_with("comment")
            && !matches!(
                k.kind(),
                "package_declaration" | "import_declaration" | "shebang"
            )
    });
    if script {
        // Its base is not known: the binding may give it any member.
        let base = g.r.push_type(JavaType::default());
        g.r.enter(root, 0, JavaClassKind::Class, vec![base], true, (0, 0));
    }
    g.block(root);
    g.r.owners.clear();
    let reassigned = g.settle_assigned();
    g.r.generated(definitions);
    g.r.out.nested.sort_unstable();
    (g.r.out, reassigned)
}

/// The values one variable may be given before it is read as unknown.
const VALUES: usize = 256;

/// A scope, as the settling of assignments sees it.
struct Block {
    around: u32,
    start: u32,
    end: u32,
    /// Where the statement of the scope around that holds it starts.
    statement: u32,
    /// Runs once, as a part of the scope around: a function's body.
    joined: bool,
    /// Runs when it is called: a closure, a function.
    later: bool,
}

#[derive(Clone, Copy)]
struct Assignment {
    at: u32,
    end: u32,
    /// [`NONE`] for one that cannot be told.
    value: u32,
    block: u32,
    /// Where the statement that holds it starts.
    statement: u32,
    /// Whether it is the whole statement.
    whole: bool,
}

struct Groovy<'a> {
    r: Reader<'a>,
    /// Name → where it is assigned.
    assigned: HashMap<u32, Vec<Assignment>>,
    /// The locals declared without a type, with where the declaration starts.
    untyped: HashMap<u32, u32>,
    /// The scopes, by where they start.
    blocks: Vec<Block>,
    /// The scope and the statement being read.
    block: u32,
    statement: u32,
    /// The assignment that is a statement of its own.
    whole: usize,
    /// The block that is the body of what is being read.
    body: usize,
}

impl<'a> Groovy<'a> {
    fn children(&mut self, node: Node) {
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.visit(k);
        }
    }

    fn scoped(&mut self, node: Node, f: impl FnOnce(&mut Self)) {
        let end = node.end_byte() as u32;
        self.blocks.push(Block {
            around: self.block,
            start: node.start_byte() as u32,
            end,
            statement: self.statement,
            joined: self.body == node.id(),
            later: matches!(
                node.kind(),
                "closure"
                    | "lambda_expression"
                    | "method_declaration"
                    | "constructor_declaration"
                    | "compact_constructor_declaration"
                    | "static_initializer"
            ),
        });
        let around = (self.r.scope_end, self.block, self.statement);
        self.r.scope_end = end;
        self.block = self.blocks.len() as u32 - 1;
        self.statement = node.start_byte() as u32;
        f(self);
        (self.r.scope_end, self.block, self.statement) = around;
    }

    /// Notes that the statement `node` of a block is read next.
    fn begin_statement(&mut self, node: Node) {
        self.statement = node.start_byte() as u32;
        let e = match node.kind() {
            "expression_statement" => node.named_child(0),
            _ => Some(node),
        };
        if let Some(e) = e.filter(|e| e.kind() == "assignment_expression") {
            self.whole = e.id();
        }
    }

    /// A variable with no written type has the type of the value it holds
    /// where it is read. A statement `x = v` of the variable's own block
    /// gives it from there on; what another statement holds (an `if`, a
    /// loop) may give it from that statement on; and a closure may at any
    /// time.
    fn settle_assigned(&mut self) -> Vec<(String, u32)> {
        let mut reassigned = Vec::new();
        if self.assigned.is_empty() {
            return reassigned;
        }
        let mut locals: HashMap<u32, Vec<usize>> = HashMap::new();
        for (i, l) in self.r.out.locals.iter().enumerate() {
            if self.assigned.contains_key(&l.name) {
                locals.entry(l.name).or_default().push(i);
            }
        }
        let mut names: Vec<_> = std::mem::take(&mut self.assigned).into_iter().collect();
        names.sort_unstable_by_key(|(n, _)| *n);
        for (name, mut all) in names {
            // The value of an assignment is read before its name is noted.
            all.sort_unstable_by_key(|a| a.at);
            let Some(mut of) = locals.remove(&name) else {
                continue;
            };
            let span = |i: usize| {
                let l = &self.r.out.locals[i];
                (l.start_byte, l.end_byte)
            };
            of.sort_by_key(|i| (span(*i).0, std::cmp::Reverse(span(*i).1)));
            // Each belongs to the innermost variable of the name.
            let mut given: Vec<Vec<Assignment>> = vec![Vec::new(); of.len()];
            let mut open: Vec<usize> = Vec::new();
            let mut next = 0;
            for a in all {
                while next < of.len() && span(of[next]).0 <= a.at {
                    open.push(next);
                    next += 1;
                }
                while open.last().is_some_and(|k| span(of[*k]).1 <= a.at) {
                    open.pop();
                }
                if let Some(k) = open.last() {
                    given[*k].push(a);
                }
            }
            for (i, mut given) in of.into_iter().zip(given) {
                // `x = null` changes no type.
                given.retain(|a| !self.is_null(a.value));
                let l = self.r.out.locals[i];
                if given.is_empty() || matches!(l.of, JavaBinding::Type(_)) {
                    continue;
                }
                if let Some(decl) = self.untyped.get(&(i as u32))
                    && !self.of_one_class(l.of, &given)
                {
                    let name = self.r.out.names[name as usize].clone();
                    reassigned.push((name, *decl));
                }
                self.settle_local(i, given);
            }
        }
        reassigned
    }

    /// Whether every value is written as one of the same class.
    fn of_one_class(&self, first: JavaBinding, given: &[Assignment]) -> bool {
        let class = |e: u32| match self.r.out.exprs.get(e as usize).map(|e| e.1) {
            Some(JavaExpr::New { ty, .. } | JavaExpr::Value(ty)) => {
                Some(&self.r.out.types[ty as usize])
            }
            _ => None,
        };
        let JavaBinding::Value(first) = first else {
            return false;
        };
        class(first).is_some() && given.iter().all(|a| class(a.value) == class(first))
    }

    fn is_null(&self, e: u32) -> bool {
        let e = self.r.out.exprs.get(e as usize);
        e.is_some_and(|e| matches!(e.1, JavaExpr::Null))
    }

    fn settle_local(&mut self, i: usize, mut given: Vec<Assignment>) {
        let l = self.r.out.locals[i];
        if given.len() > VALUES {
            self.r.out.locals[i].of = JavaBinding::Unknown;
            return;
        }
        let mut any_time = false;
        for a in &mut given {
            let mut b = &self.blocks[a.block as usize];
            while b.start > l.start_byte && b.around != NONE {
                any_time |= b.later;
                if !b.joined {
                    a.whole = false;
                    a.statement = b.statement;
                }
                b = &self.blocks[b.around as usize];
            }
            // In the head of the loop that declares the variable.
            any_time |= !a.whole && a.statement <= l.start_byte;
        }
        let last = given.last().map_or(0, |a| a.at);
        let closures = match any_time {
            true => None,
            false => self.closures(l.start_byte, last.min(l.end_byte)),
        };
        let Some(closures) = closures else {
            let first = match l.of {
                JavaBinding::Value(e) => e,
                JavaBinding::Element(e) => {
                    self.synthetic(l.start_byte, JavaExpr::Each(e))
                }
                _ => NONE,
            };
            let values = given.iter().map(|a| a.value);
            let of = std::iter::once(first).chain(values).collect();
            self.r.out.locals[i].of = self.any_of(l.start_byte, of);
            return;
        };
        let held = |g: &mut Self, at: u32| {
            g.synthetic(at.saturating_sub(1), JavaExpr::Name(l.name))
        };
        let mut from = 0;
        while from < given.len() {
            let a = given[from];
            let mut to = from + 1;
            let (start_byte, of) = if a.whole {
                (a.end, self.any_of(a.at, vec![a.value]))
            } else {
                while to < given.len() && given[to].statement == a.statement {
                    to += 1;
                }
                let mut of = vec![held(self, a.statement)];
                of.extend(given[from..to].iter().map(|a| a.value));
                (a.statement, self.any_of(a.at, of))
            };
            self.r.out.locals.push(JavaLocal {
                of,
                start_byte,
                ..l
            });
            from = to;
        }
        // One read in a closure may be given its value after the closure.
        for (start_byte, end_byte) in closures {
            let mut of = vec![held(self, start_byte)];
            let later = given.partition_point(|a| a.at < start_byte);
            of.extend(given[later..].iter().map(|a| a.value));
            let of = self.any_of(start_byte, of);
            self.r.out.locals.push(JavaLocal {
                of,
                start_byte,
                end_byte,
                ..l
            });
        }
    }

    /// The outermost closures that start between two bytes; `None` where
    /// they are many.
    fn closures(&self, from: u32, to: u32) -> Option<Vec<(u32, u32)>> {
        let mut out: Vec<(u32, u32)> = Vec::new();
        let first = self.blocks.partition_point(|b| b.start <= from);
        for (n, b) in self.blocks[first..].iter().enumerate() {
            if b.start >= to {
                break;
            }
            if out.len() == 64 || n == 4096 {
                return None;
            }
            if b.later && out.last().is_none_or(|l| l.1 <= b.start) {
                out.push((b.start, b.end));
            }
        }
        Some(out)
    }

    fn synthetic(&mut self, at: u32, e: JavaExpr) -> u32 {
        self.r.out.exprs.push((at, e));
        self.r.out.exprs.len() as u32 - 1
    }

    fn any_of(&mut self, at: u32, mut of: Vec<u32>) -> JavaBinding {
        for e in &mut of {
            if *e == NONE {
                *e = self.synthetic(at, JavaExpr::Unknown);
            }
        }
        if let [one] = of.as_slice() {
            return JavaBinding::Value(*one);
        }
        let (from, count) = self.args_of(of);
        JavaBinding::AnyOf(from, count)
    }

    fn assign(&mut self, node: Node, name: Node, value: u32) {
        if name.kind() == "identifier" {
            let n = self.r.sym(name);
            let a = Assignment {
                at: name.start_byte() as u32,
                end: node.end_byte() as u32,
                value,
                block: self.block,
                statement: self.statement,
                whole: self.whole == node.id(),
            };
            self.assigned.entry(n).or_default().push(a);
        }
    }

    fn visit(&mut self, node: Node) {
        match node.kind() {
            "package_declaration" => {
                if let Some(n) = node.child_by_field_name("name") {
                    self.r.out.package = squeezed(self.r.text(n));
                }
            }
            "import_declaration" => self.import(node),
            k if TYPE_DECLARATIONS.contains(&k) => self.class(node),
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration" => self.function(node),
            "static_initializer" => {
                self.r.bodies.push(super::java_facts::Body {
                    result: JavaTarget::Unknown,
                    returns: Vec::new(),
                });
                self.scoped(node, |g| g.children(node));
                self.r.bodies.pop();
            }
            "block" => self.scoped(node, |g| {
                let mut c = node.walk();
                for k in node.named_children(&mut c) {
                    g.begin_statement(k);
                    g.visit(k);
                }
            }),
            "for_statement" | "catch_clause" | "try_statement" => {
                self.scoped(node, |g| {
                    if node.kind() == "catch_clause" {
                        g.body = node.child_by_field_name("body").map_or(0, |b| b.id());
                    }
                    g.children(node);
                });
            }
            "for_in_statement" => self.scoped(node, |g| g.for_in(node)),
            "resource" | "local_variable_declaration" => self.local(node),
            "field_declaration" => self.field(node),
            "enum_constant" => {
                if let (Some(owner), Some(n)) = (
                    self.r.owners.last().copied(),
                    node.child_by_field_name("name"),
                ) {
                    let name = self.r.sym(n);
                    self.r.out.fields.push(JavaField {
                        owner,
                        name,
                        ty: NONE,
                    });
                }
                if let Some(args) = node.child_by_field_name("arguments") {
                    self.children(args);
                }
            }
            "formal_parameter" => {
                let (ty, _) = self.param(node);
                self.bind_param(node, ty);
            }
            "catch_formal_parameter" => {
                let t = node.child_by_field_name("type");
                let of = match t.filter(|t| t.kind() != "multi_type") {
                    Some(t) => {
                        let ty = self.ty(t);
                        JavaBinding::Type(self.r.push_type(ty))
                    }
                    None => JavaBinding::Unknown,
                };
                self.r.bind(node.child_by_field_name("name"), of);
            }
            "multi_assignment_declaration" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.expr(v);
                }
                let mut c = node.walk();
                for d in node.named_children(&mut c) {
                    if matches!(d.kind(), "variable_declarator" | "rest_declarator") {
                        let of = self.declared(d.child_by_field_name("type"));
                        self.r.bind(
                            d.child_by_field_name("name"),
                            of.unwrap_or(JavaBinding::Unknown),
                        );
                    }
                }
            }
            "multi_assignment_expression" => {
                let mut c = node.walk();
                for n in node.children_by_field_name("name", &mut c) {
                    self.assign(node, n, NONE);
                }
                if let Some(v) = node.child_by_field_name("value") {
                    self.expr(v);
                }
            }
            "return_statement" => {
                let mut c = node.walk();
                let value = node
                    .named_children(&mut c)
                    .find(|k| !k.kind().ends_with("comment"));
                let e = match value {
                    Some(v) => self.expr(v),
                    None => self.r.push(node, JavaExpr::Null),
                };
                self.returns(e);
            }
            "annotation" | "line_comment" | "block_comment" | "groovydoc_comment"
            | "type_identifier" | "generic_type" | "qualified_type" | "array_type"
            | "type_parameters" | "string_fragment" | "shebang" => {}
            _ if is_expression(node.kind()) => {
                self.expr(node);
            }
            _ => self.children(node),
        }
    }

    fn returns(&mut self, e: u32) {
        if let Some(b) = self.r.bodies.last_mut() {
            b.returns.push(e);
            let target = b.result;
            self.r.give(e, target);
        }
    }

    fn import(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let path = squeezed(self.r.text(name));
        let mut c = node.walk();
        let (mut star, mut is_static) = (false, false);
        for k in node.children(&mut c) {
            star |= k.kind() == ".*";
            is_static |= k.kind() == "static";
        }
        let alias = node.child_by_field_name("alias");
        let alias = alias.map(|a| self.r.text(a).to_string());
        self.r.out.imports.push(JavaImport {
            path,
            star,
            is_static,
            alias,
        });
    }

    fn class(&mut self, node: Node) {
        let Some(n) = node.child_by_field_name("name") else {
            return self.children(node);
        };
        let name = self.r.sym(n);
        let mut bases = Vec::new();
        let mut extends = false;
        let mut open = false;
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            match k.kind() {
                "superclass" | "super_interfaces" | "extends_interfaces" => {
                    extends |= k.kind() == "superclass";
                    let mut b = k.walk();
                    for t in k.named_children(&mut b) {
                        if t.kind() != "annotation" && !t.kind().ends_with("comment") {
                            let ty = self.ty(t);
                            bases.push(self.r.push_type(ty));
                        }
                    }
                }
                // Members come from elsewhere, or go to another type.
                "annotation" => match self.annotated(k) {
                    "Category" => {
                        self.r.out.lent.push(name);
                        open = true;
                    }
                    "SelfType"
                    | "Mixin"
                    | "InheritConstructors"
                    | "Newify"
                    | "Builder" => open = true,
                    _ => {}
                },
                _ => {}
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            let mut b = body.walk();
            open |= body.named_children(&mut b).any(|f| {
                let mut a = f.walk();
                f.kind() == "field_declaration"
                    && f.named_children(&mut a).any(|a| {
                        a.kind() == "annotation" && self.annotated(a) == "Delegate"
                    })
            });
        }
        if open || node.kind() == "trait_declaration" {
            bases.push(self.r.push_type(JavaType::default()));
        }
        let params = self.type_params(node, node.child_by_field_name("type_parameters"));
        let kind = match node.kind() {
            "enum_declaration" => JavaClassKind::Enum,
            "interface_declaration" | "annotation_type_declaration" => {
                JavaClassKind::Interface
            }
            _ => JavaClassKind::Class,
        };
        // A class written in a script is in the script's package.
        let outer = std::mem::take(&mut self.r.owners);
        let script = |o: &u32| self.r.out.classes[*o as usize].name == 0;
        self.r.owners = match outer.as_slice() {
            [one] if script(one) => Vec::new(),
            all => all.to_vec(),
        };
        let owner = self.r.enter(node, name, kind, bases, extends, params);
        if let Some(list) = node.child_by_field_name("components") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if let Some(n) = p.child_by_field_name("name") {
                    let ty = self.type_field(p, "type");
                    let name = self.r.sym(n);
                    self.r.out.fields.push(JavaField { owner, name, ty });
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            self.class_body(body);
        }
        self.r.owners = outer;
    }

    fn annotated(&self, a: Node) -> &'a str {
        let n = a.child_by_field_name("name").map_or("", |n| self.r.text(n));
        n.rsplit('.').next().unwrap_or(n)
    }

    fn class_body(&mut self, body: Node) {
        self.r.bodies.push(super::java_facts::Body {
            result: JavaTarget::Unknown,
            returns: Vec::new(),
        });
        self.scoped(body, |g| g.children(body));
        self.r.bodies.pop();
    }

    fn type_params(&mut self, node: Node, list: Option<Node>) -> (u32, u32) {
        let from = self.r.out.params.len() as u32;
        if let Some(list) = list {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let Some(n) = p.child_by_field_name("name") else {
                    continue;
                };
                let mut b = p.walk();
                let bound = p
                    .named_children(&mut b)
                    .find(|k| k.id() != n.id() && !k.kind().ends_with("comment"));
                let bound = match bound {
                    Some(b) => {
                        let ty = self.ty(b);
                        self.r.push_type(ty)
                    }
                    None => NONE,
                };
                let name = self.r.sym(n);
                self.r.out.params.push(JavaTypeParam {
                    name,
                    bound,
                    start_byte: node.start_byte() as u32,
                    end_byte: node.end_byte() as u32,
                });
            }
        }
        (from, self.r.out.params.len() as u32 - from)
    }

    /// The type of a parameter, and whether it takes any number of
    /// arguments (`T... xs`).
    fn param(&mut self, p: Node) -> (JavaType, bool) {
        match p.child_by_field_name("type") {
            Some(t) if t.kind() == "varargs_type" => {
                let mut ty = t.named_child(0).map(|t| self.ty(t)).unwrap_or_default();
                ty.dims = ty.dims.saturating_add(1);
                (ty, true)
            }
            Some(t) => {
                let ty = self.ty(t);
                let array = ty.dims > 0;
                (ty, array)
            }
            None => (JavaType::default(), false),
        }
    }

    fn bind_param(&mut self, p: Node, ty: JavaType) {
        if let Some(v) = p.child_by_field_name("default") {
            self.expr(v);
        }
        let of = match ty.name {
            0 => JavaBinding::Unknown,
            _ => JavaBinding::Type(self.r.push_type(ty)),
        };
        self.r.bind(p.child_by_field_name("name"), of);
    }

    fn function(&mut self, node: Node) {
        let (Some(n), Some(owner)) = (
            node.child_by_field_name("name"),
            self.r.owners.last().copied(),
        ) else {
            return self.children(node);
        };
        let mut params: Vec<(u32, bool)> = Vec::new();
        let mut varargs = false;
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if p.kind() == "formal_parameter" {
                    let (ty, last) = self.param(p);
                    varargs = last;
                    let ty = self.r.push_type(ty);
                    params.push((ty, p.child_by_field_name("default").is_some()));
                }
            }
        }
        self.type_params(node, named_child(node, &["method_type_parameters"]));
        let returns = self.type_field(node, "return_type");
        let (name, _) = member_name(n, self.r.source);
        let name = self.r.intern_owned(name);
        let constructor = is_constructor(node, self.r.source);
        let has = |kw: &str| {
            let mut c = node.walk();
            node.children(&mut c)
                .any(|k| !k.is_named() && k.kind() == kw)
        };
        let (is_static, native) = (has("static"), has("native"));
        // `f(a, b = 1, c = 2)` is `f(a)`, `f(a, b)` and `f(a, b, c)`.
        let optional = params.iter().filter(|p| p.1).count();
        for given in (0..=optional).rev().take(16) {
            let mut left = given;
            let mut taken = Vec::new();
            for (ty, default) in &params {
                if *default {
                    if left == 0 {
                        continue;
                    }
                    left -= 1;
                }
                taken.push(*ty);
            }
            self.r.out.functions.push(JavaFunction {
                start_byte: node.start_byte() as u32,
                owner,
                name,
                constructor,
                is_static,
                declared_only: node.child_by_field_name("body").is_none() && !native,
                varargs: varargs && given == optional,
                params: taken,
                returns,
            });
        }
        self.r.bodies.push(super::java_facts::Body {
            result: JavaTarget::Type(returns),
            returns: Vec::new(),
        });
        self.scoped(node, |g| {
            for f in ["parameters", "body", "default"] {
                if let Some(k) = node.child_by_field_name(f) {
                    g.body = k.id();
                    g.visit(k);
                }
            }
        });
        self.r.bodies.pop();
    }

    fn type_field(&mut self, node: Node, field: &str) -> u32 {
        let ty = node.child_by_field_name(field).map(|t| self.ty(t));
        self.r.push_type(ty.unwrap_or_default())
    }

    fn ty(&mut self, t: Node) -> JavaType {
        match t.kind() {
            "array_type" => {
                let mut of = t.named_child(0).map(|e| self.ty(e)).unwrap_or_default();
                let mut c = t.walk();
                let dims = t.children(&mut c).filter(|k| k.kind() == "[").count();
                of.dims = of.dims.saturating_add(dims.clamp(1, 200) as u8);
                of
            }
            "generic_type" => {
                let mut out = t
                    .child_by_field_name("base")
                    .map(|b| self.ty(b))
                    .unwrap_or_default();
                if let Some(list) = t.child_by_field_name("arguments") {
                    let mut c = list.walk();
                    for a in list.named_children(&mut c) {
                        if !a.kind().ends_with("comment") {
                            let a = self.ty(a);
                            out.args.push(a);
                        }
                    }
                }
                out
            }
            "wildcard" => t.named_child(0).map(|t| self.ty(t)).unwrap_or_default(),
            _ => {
                let s = self.r.text(t);
                let name = match s {
                    "def" | "var" | "void" | "final" => 0,
                    _ if s.bytes().any(|b| b.is_ascii_whitespace()) => {
                        self.r.intern_owned(squeezed(s))
                    }
                    _ => self.r.intern(s),
                };
                JavaType {
                    name,
                    ..Default::default()
                }
            }
        }
    }

    /// The type a declaration writes; `None` for `def`.
    fn declared(&mut self, t: Option<Node>) -> Option<JavaBinding> {
        let ty = self.ty(t?);
        (ty.name != 0).then(|| JavaBinding::Type(self.r.push_type(ty)))
    }

    fn for_in(&mut self, node: Node) {
        let value = node.child_by_field_name("value").map(|v| self.expr(v));
        let of = match (self.declared(node.child_by_field_name("type")), value) {
            (Some(t), _) => t,
            (None, Some(v)) => JavaBinding::Element(v),
            (None, None) => JavaBinding::Unknown,
        };
        self.r.bind(node.child_by_field_name("variable"), of);
        if let Some(b) = node.child_by_field_name("body") {
            self.body = b.id();
            self.visit(b);
        }
    }

    /// `Foo a = x, b`, `def a = x`; a resource of `try (…)`.
    fn local(&mut self, node: Node) {
        let broken = crate::locals::groovy_declaration_has_error(node);
        let ty = self.declared(node.child_by_field_name("type"));
        let mut all = Vec::new();
        if node.child_by_field_name("name").is_some() {
            all.push(node);
        }
        let mut c = node.walk();
        all.extend(
            node.named_children(&mut c)
                .filter(|d| d.kind() == "variable_declarator"),
        );
        for d in all {
            let value = d.child_by_field_name("value").map(|v| self.expr(v));
            if let (Some(JavaBinding::Type(t)), Some(e)) = (ty, value) {
                self.r.give(e, JavaTarget::Type(t));
            }
            let of = match (ty, value) {
                _ if broken => JavaBinding::Unknown,
                (Some(t), _) => t,
                (None, Some(v)) => JavaBinding::Value(v),
                (None, None) => JavaBinding::Value(self.r.push(d, JavaExpr::Null)),
            };
            let first = self.r.out.locals.len() as u32;
            self.r.bind(d.child_by_field_name("name"), of);
            if ty.is_none() && self.r.out.locals.len() as u32 > first {
                self.untyped.insert(first, node.start_byte() as u32);
            }
        }
    }

    fn field(&mut self, node: Node) {
        let broken = crate::locals::groovy_declaration_has_error(node);
        let written = self.declared(node.child_by_field_name("type"));
        let mut c = node.walk();
        let is_final = node.children(&mut c).any(|k| k.kind() == "final");
        let mut c = node.walk();
        for d in node.named_children(&mut c) {
            if d.kind() != "variable_declarator" {
                continue;
            }
            let value = d.child_by_field_name("value").map(|v| self.expr(v));
            let mut ty = match written {
                Some(JavaBinding::Type(t)) if !broken => t,
                _ => self.r.push_type(JavaType::default()),
            };
            // `final log = new Log()` holds nothing else.
            if written.is_none()
                && is_final
                && !broken
                && let Some(v) = value
                && let JavaExpr::New { ty: t, .. } | JavaExpr::Value(t) =
                    self.r.out.exprs[v as usize].1
            {
                ty = t;
            }
            if let Some(v) = value {
                self.r.give(v, JavaTarget::Type(ty));
            }
            if let (Some(owner), Some(n)) =
                (self.r.owners.last().copied(), d.child_by_field_name("name"))
            {
                let name = self.r.sym(n);
                self.r.out.fields.push(JavaField { owner, name, ty });
            }
        }
    }

    fn unknown(&mut self, node: Node) -> u32 {
        self.children(node);
        self.r.push(node, JavaExpr::Unknown)
    }

    fn value(&mut self, node: Node, name: &'static str) -> u32 {
        self.children(node);
        self.r.value(node, name)
    }

    /// Reads an expression, and every call in it.
    fn expr(&mut self, node: Node) -> u32 {
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "identifier" => match self.r.text(node) {
                "this" => self.r.push(node, JavaExpr::This(0)),
                "super" => self.r.push(node, JavaExpr::Super),
                _ => {
                    let name = self.r.sym(node);
                    self.r.push(node, JavaExpr::Name(name))
                }
            },
            "parenthesized_expression" => {
                let mut c = node.walk();
                let inner = node
                    .named_children(&mut c)
                    .find(|k| !k.kind().ends_with("comment"));
                match inner {
                    Some(e) => self.expr(e),
                    None => self.unknown(node),
                }
            }
            k if MEMBER_ACCESSES.contains(&k)
                || k.ends_with("direct_field_access_expression") =>
            {
                self.member(node)
            }
            "method_invocation" => {
                let args = field("arguments");
                self.call(node, field("function"), args, field("closure"))
            }
            "command_chain" => self.call(node, field("receiver"), None, None),
            "object_creation_expression" => self.construction(node),
            "subscript_expression" | "safe_subscript_expression" => {
                let on = field("object").map(|a| self.expr(a));
                let mut c = node.walk();
                let mut one = 0;
                for i in node.children_by_field_name("index", &mut c) {
                    // `xs[1..3]`, `xs[1, 2]` and `xs[[1, 2]]` are lists.
                    one += match i.kind() {
                        "number_literal" | "string_literal" => 1,
                        _ => 2,
                    };
                    self.expr(i);
                }
                let e = on.filter(|_| one == 1);
                self.r
                    .push(node, e.map_or(JavaExpr::Unknown, JavaExpr::Index))
            }
            "cast_expression" | "parenthesized_type_cast" => {
                let ty = self.type_field(node, "type");
                if let Some(v) = field("value") {
                    let e = self.expr(v);
                    self.r.give(e, JavaTarget::Type(ty));
                }
                self.r.push(node, JavaExpr::Value(ty))
            }
            "array_creation_expression" => {
                let mut ty = field("type").map(|t| self.ty(t)).unwrap_or_default();
                let mut c = node.walk();
                for k in node.children_by_field_name("dimensions", &mut c) {
                    let dims = self.r.text(k).bytes().filter(|b| *b == b'[').count();
                    ty.dims = ty.dims.saturating_add(dims.clamp(1, 200) as u8);
                    self.children(k);
                }
                if let Some(v) = field("value") {
                    self.children(v);
                }
                let ty = self.r.push_type(ty);
                self.r.push(node, JavaExpr::Value(ty))
            }
            "ternary_expression" | "elvis_expression" => {
                if let Some(c) = field("condition") {
                    self.expr(c);
                }
                let (a, b) = match node.kind() {
                    "ternary_expression" => (field("consequence"), field("alternative")),
                    _ => (field("value"), field("default")),
                };
                let (Some(a), Some(b)) = (a, b) else {
                    return self.unknown(node);
                };
                let (a, b) = (self.expr(a), self.expr(b));
                self.r.push(node, JavaExpr::Either(a, b))
            }
            "binary_expression" => self.binary(node),
            "power_expression" => self.unknown(node),
            "instanceof_expression"
            | "membership_expression"
            | "identity_expression"
            | "regex_match_expression"
            | "logical_implication_expression" => self.value(node, "boolean"),
            "spaceship_expression" => self.value(node, "int"),
            "boolean_literal" => self.r.value(node, "boolean"),
            "string_literal" => self.value(node, "String"),
            "null_literal" => self.r.push(node, JavaExpr::Null),
            "number_literal" => {
                let s = self.r.text(node).trim_end_matches(char::is_alphabetic);
                let suffix = &self.r.text(node)[s.len()..];
                let hex = s.starts_with("0x") || s.starts_with("0b");
                let ty = match suffix {
                    _ if hex => "int",
                    "l" | "L" => "long",
                    "g" | "G" => return self.r.push(node, JavaExpr::Unknown),
                    "f" | "F" => "float",
                    "d" | "D" => "double",
                    "" if !s.contains(['.', 'e', 'E']) => "int",
                    _ => "java.math.BigDecimal",
                };
                self.r.value(node, ty)
            }
            "range_expression" => {
                self.children(node);
                let args = vec![JavaType {
                    name: self.r.intern("Integer"),
                    ..Default::default()
                }];
                let name = self.r.intern("java.util.List");
                let ty = self.r.push_type(JavaType {
                    name,
                    args,
                    dims: 0,
                });
                self.r.push(node, JavaExpr::Value(ty))
            }
            "list_literal" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|k| !k.kind().ends_with("comment"))
                    .collect();
                let mut of: Vec<u32> = kids.iter().map(|k| self.expr(*k)).collect();
                if kids.iter().any(|k| k.kind() == "spread_arguments") {
                    of = vec![self.r.push(node, JavaExpr::Unknown)];
                }
                let (args, count) = self.args_of(of);
                self.r.push(node, JavaExpr::List { args, count })
            }
            "map_literal" => {
                let mut c = node.walk();
                let mut of = Vec::new();
                for k in node.named_children(&mut c) {
                    if k.kind() != "map_entry" {
                        self.children(k);
                        let e = self.r.push(k, JavaExpr::Unknown);
                        of.extend([e, e]);
                        continue;
                    }
                    let key = match k.child_by_field_name("key") {
                        Some(n) if n.kind() == "identifier" => self.r.value(n, "String"),
                        Some(n) => self.expr(n),
                        None => self.r.push(k, JavaExpr::Unknown),
                    };
                    let value = match k.child_by_field_name("value") {
                        Some(n) => self.expr(n),
                        None => self.r.push(k, JavaExpr::Unknown),
                    };
                    of.extend([key, value]);
                }
                let (args, count) = self.args_of(of);
                self.r.push(node, JavaExpr::Map { args, count })
            }
            "assignment_expression" => {
                let (Some(l), Some(r)) = (field("left"), field("right")) else {
                    return self.unknown(node);
                };
                if l.kind() != "identifier" {
                    self.expr(l);
                }
                let e = self.expr(r);
                let plain = field("operator").is_some_and(|o| self.r.text(o) == "=");
                self.assign(node, l, if plain { e } else { NONE });
                if plain {
                    e
                } else {
                    self.r.push(node, JavaExpr::Unknown)
                }
            }
            "closure" => self.closure(node),
            "lambda_expression" => self.lambda(node),
            "method_pointer_expression" | "method_reference_expression" => {
                let on = field("object").or(field("target"));
                let name = field("method").or(field("name"));
                let (Some(on), Some(name)) = (on, name) else {
                    return self.unknown(node);
                };
                let on = self.expr(on);
                let name = match name.kind() {
                    "new" => 0,
                    _ => {
                        let (s, _) = member_name(name, self.r.source);
                        self.r.intern_owned(s)
                    }
                };
                self.r.push(node, JavaExpr::MethodRef(on, name))
            }
            _ => self.unknown(node),
        }
    }

    fn args_of(&mut self, of: Vec<u32>) -> (u32, u16) {
        let count = of.len().min(usize::from(ANY_COUNT) - 1);
        let from = self.r.out.args.len() as u32;
        self.r.out.args.extend(&of[..count]);
        (from, count as u16)
    }

    /// `a + b`; the operands of a long chain nest to the left.
    fn binary(&mut self, node: Node) -> u32 {
        let mut chain = vec![node];
        while let Some(l) = chain
            .last()
            .and_then(|n| n.child_by_field_name("left"))
            .filter(|l| l.kind() == "binary_expression")
        {
            chain.push(l);
        }
        let mut left = None;
        for n in chain.into_iter().rev() {
            let l = left.or_else(|| Some(self.expr(n.child_by_field_name("left")?)));
            let r = n.child_by_field_name("right").map(|r| self.expr(r));
            let op = n
                .child_by_field_name("operator")
                .map_or("", |o| self.r.text(o));
            left = Some(match (op, l, r) {
                ("==" | "!=" | "<" | ">" | "<=" | ">=" | "&&" | "||", ..) => {
                    self.r.value(n, "boolean")
                }
                ("+", Some(a), Some(b)) => self.r.push(n, JavaExpr::Sum(a, b)),
                _ => self.r.push(n, JavaExpr::Unknown),
            });
        }
        left.unwrap_or_else(|| self.r.push(node, JavaExpr::Unknown))
    }

    /// `on.name` in any of its forms, `T.this` among them.
    fn member(&mut self, node: Node) -> u32 {
        let name = node
            .child_by_field_name("field")
            .or_else(|| node.child_by_field_name("property"));
        let (Some(on), Some(f)) = (node.child_by_field_name("object"), name) else {
            return self.unknown(node);
        };
        if self.r.text(f) == "this" {
            let name = self.r.sym(on);
            return self.r.push(node, JavaExpr::This(name));
        }
        if f.kind() != "identifier" || self.r.text(f) == "super" {
            self.children(f);
            self.expr(on);
            return self.r.push(node, JavaExpr::Unknown);
        }
        let e = self.expr(on);
        let name = self.r.sym(f);
        if node.kind().starts_with("spread") {
            let each = self.r.push(on, JavaExpr::Each(e));
            let one = self.r.push(node, JavaExpr::Member(each, name));
            let (args, count) = self.args_of(vec![one]);
            return self.r.push(node, JavaExpr::List { args, count });
        }
        self.r.push(node, JavaExpr::Member(e, name))
    }

    /// `f(a) { … }`, `on.f(a)`, `on.f a`: `callee` is the name with what it
    /// is called on; a command's arguments are its own children.
    fn call(
        &mut self,
        node: Node,
        callee: Option<Node>,
        list: Option<Node>,
        closure: Option<Node>,
    ) -> u32 {
        let e = self.r.push(node, JavaExpr::Unknown);
        let command = node.kind() == "command_chain";
        let mut on = NONE;
        let mut name = None;
        let mut each = false;
        match callee {
            Some(c) if c.kind() == "identifier" => {
                // `module('a') tries('1')` calls `tries` on what comes before.
                if !matches!(self.r.text(c), "this" | "super")
                    && !continues_a_command_chain(node, self.r.source)
                {
                    name = Some((self.r.sym(c), node.start_byte()));
                }
            }
            Some(c) if MEMBER_ACCESSES.contains(&c.kind()) => {
                let f = c
                    .child_by_field_name("field")
                    .or_else(|| c.child_by_field_name("property"));
                if let Some(o) = c.child_by_field_name("object") {
                    on = self.expr(o);
                    each = c.kind().starts_with("spread");
                    if each {
                        on = self.r.push(o, JavaExpr::Each(on));
                    }
                }
                if let Some(f) = f.filter(|_| on != NONE) {
                    let (s, quoted) = member_name(f, self.r.source);
                    if quoted {
                        self.children(f);
                    }
                    if !s.contains('$') {
                        name = Some((self.r.intern_owned(s), f.start_byte()));
                    }
                }
            }
            Some(c) => {
                self.expr(c);
            }
            None => {}
        }
        if let Some((_, at)) = name {
            self.r.out.sites.push(JavaSite {
                site_byte: at as u32,
                expr: e,
            });
        }
        let mut of = Vec::new();
        if command {
            let mut c = node.walk();
            of.extend(node.children_by_field_name("argument", &mut c));
        } else if let Some(list) = list {
            let mut c = list.walk();
            of.extend(
                list.named_children(&mut c)
                    .filter(|a| !a.kind().ends_with("comment")),
            );
        }
        of.extend(closure);
        let (args, count) = self.args(node, e, &of);
        let Some((name, _)) = name else { return e };
        self.lend(args, count, on, name);
        self.r.out.exprs[e as usize].1 = JavaExpr::Call {
            on,
            name,
            args,
            count,
        };
        if each {
            let (args, count) = self.args_of(vec![e]);
            return self.r.push(node, JavaExpr::List { args, count });
        }
        e
    }

    /// Notes the closure of `on.with { … }`, and the classes `use(C) { … }`
    /// and `T.mixin(C)` give the methods of.
    fn lend(&mut self, args: u32, count: u16, on: u32, name: u32) {
        let method = self.r.out.name(name);
        let delegates = on != NONE && matches!(method, "with" | "tap");
        let lends = on == NONE && method == "use" || on != NONE && method == "mixin";
        if !delegates && !lends {
            return;
        }
        let given = self.r.out.args_of(args, count).to_vec();
        for a in given {
            match self.r.out.exprs[a as usize].1 {
                JavaExpr::Lambda(l) if delegates => {
                    self.r.out.lambdas[l as usize].delegate = on;
                }
                JavaExpr::Name(n) | JavaExpr::Member(_, n) if lends => {
                    self.r.out.lent.push(n);
                }
                JavaExpr::List { args, count } if lends => {
                    for a in self.r.out.args_of(args, count).to_vec() {
                        if let JavaExpr::Name(n) = self.r.out.exprs[a as usize].1 {
                            self.r.out.lent.push(n);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// The arguments of the call or construction `call`. Named ones are one
    /// map, given first.
    fn args(&mut self, node: Node, call: u32, of: &[Node]) -> (u32, u16) {
        let mut given = Vec::new();
        let named = of
            .iter()
            .any(|a| matches!(a.kind(), "named_argument" | "spread_map_entry"));
        if named {
            given.push(self.r.value(node, "java.util.Map"));
        }
        let mut spread = node.has_error();
        for a in of {
            match a.kind() {
                "named_argument" | "spread_map_entry" => {
                    if let Some(v) = a.child_by_field_name("value") {
                        self.expr(v);
                    }
                }
                "spread_arguments" => {
                    self.children(*a);
                    spread = true;
                }
                _ => {
                    let e = self.expr(*a);
                    let place = given.len().min(9999) as u16;
                    self.r.give(e, JavaTarget::Argument(call, place));
                    given.push(e);
                }
            }
        }
        let (args, count) = self.args_of(given);
        (args, if spread { ANY_COUNT } else { count })
    }

    fn construction(&mut self, node: Node) -> u32 {
        let e = self.r.push(node, JavaExpr::Unknown);
        let Some(t) = node.child_by_field_name("type") else {
            self.children(node);
            return e;
        };
        let ty = self.ty(t);
        let ty = self.r.push_type(ty);
        let mut of = Vec::new();
        if let Some(list) = node.child_by_field_name("arguments") {
            let mut c = list.walk();
            of.extend(
                list.named_children(&mut c)
                    .filter(|a| !a.kind().ends_with("comment")),
            );
        }
        let (args, count) = self.args(node, e, &of);
        if let Some(body) = node.child_by_field_name("body") {
            let class = JavaClassKind::Class;
            let at = self.r.enter(body, 0, class, vec![ty], false, (0, 0));
            self.class_body(body);
            self.r.owners.pop();
            self.r.out.exprs[e as usize].1 = JavaExpr::Anonymous(at);
        } else {
            self.r.out.exprs[e as usize].1 = JavaExpr::New { ty, args, count };
        }
        e
    }

    fn begin(&mut self, node: Node, count: u16) -> (u32, u32) {
        let at = self.r.out.lambdas.len() as u32;
        self.r.out.lambdas.push(JavaLambda {
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            delegate: NONE,
            count,
            target: JavaTarget::Unknown,
            returns: Vec::new(),
        });
        (at, self.r.push(node, JavaExpr::Lambda(at)))
    }

    /// The parameters of a closure or a lambda, in order.
    fn closure_params(&mut self, at: u32, list: Node) {
        let mut c = list.walk();
        let kinds = ["closure_parameter", "formal_parameter"];
        let params = list.named_children(&mut c);
        for (i, p) in params.filter(|p| kinds.contains(&p.kind())).enumerate() {
            let (ty, _) = self.param(p);
            if ty.name != 0 {
                self.bind_param(p, ty);
                continue;
            }
            if let Some(v) = p.child_by_field_name("default") {
                self.expr(v);
            }
            let of = JavaBinding::Param(at, i.min(999) as u16);
            self.r.bind(p.child_by_field_name("name"), of);
        }
    }

    fn closure(&mut self, node: Node) -> u32 {
        let list = named_child(node, &["closure_parameters"]);
        let count = list.map_or(1, |l| l.named_child_count().min(999) as u16);
        let (at, e) = self.begin(node, count);
        self.r.bodies.push(super::java_facts::Body {
            result: JavaTarget::Unknown,
            returns: Vec::new(),
        });
        self.scoped(node, |g| {
            match list {
                Some(l) => g.closure_params(at, l),
                None => {
                    let name = g.r.intern("it");
                    g.r.out.locals.push(JavaLocal {
                        name,
                        of: JavaBinding::Param(at, 0),
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                    });
                }
            }
            g.block(node);
        });
        if let Some(b) = self.r.bodies.pop() {
            self.r.out.lambdas[at as usize].returns = b.returns;
        }
        e
    }

    /// Reads statements, the last of which is what a closure returns.
    fn block(&mut self, node: Node) {
        let mut c = node.walk();
        let kids: Vec<Node> = node
            .named_children(&mut c)
            .filter(|k| {
                k.kind() != "closure_parameters" && !k.kind().ends_with("comment")
            })
            .collect();
        let Some((last, rest)) = kids.split_last() else {
            return;
        };
        for k in rest {
            self.begin_statement(*k);
            self.visit(*k);
        }
        self.begin_statement(*last);
        let value = match last.kind() {
            "expression_statement" => last.named_child(0),
            k if is_expression(k) => Some(*last),
            _ => None,
        };
        match value {
            Some(v) => {
                let e = self.expr(v);
                self.returns(e);
            }
            None => {
                self.visit(*last);
                if last.kind() != "return_statement" {
                    let e = self.r.push(*last, JavaExpr::Unknown);
                    self.returns(e);
                }
            }
        }
    }

    fn lambda(&mut self, node: Node) -> u32 {
        let list = node.child_by_field_name("parameters");
        let count = list.map_or(0, |p| match p.kind() {
            "identifier" => 1,
            _ => p.named_child_count().min(999) as u16,
        });
        let (at, e) = self.begin(node, count);
        self.r.bodies.push(super::java_facts::Body {
            result: JavaTarget::Unknown,
            returns: Vec::new(),
        });
        self.scoped(node, |g| {
            match list {
                Some(p) if p.kind() == "identifier" => {
                    g.r.bind(Some(p), JavaBinding::Param(at, 0));
                }
                Some(p) => g.closure_params(at, p),
                None => {}
            }
            match node.child_by_field_name("body") {
                Some(b) if b.kind() == "block" => g.block(b),
                Some(b) => {
                    let e = g.expr(b);
                    g.returns(e);
                }
                None => {}
            }
        });
        if let Some(b) = self.r.bodies.pop() {
            self.r.out.lambdas[at as usize].returns = b.returns;
        }
        e
    }
}

fn is_expression(kind: &str) -> bool {
    kind.ends_with("_expression")
        && !matches!(kind, "switch_expression" | "multi_assignment_expression")
        || kind.ends_with("_literal")
        || matches!(
            kind,
            "identifier"
                | "method_invocation"
                | "command_chain"
                | "closure"
                | "parenthesized_type_cast"
        )
}
