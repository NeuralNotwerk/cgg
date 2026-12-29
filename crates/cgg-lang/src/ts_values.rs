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
    TS_NONE, TsClass, TsFacts, TsMember, TsObject, TsSite, TsTest, TsType, TsValue,
};
use tree_sitter::{Node, Tree};

/// Arguments recorded of one call.
const MAX_ARGS: usize = 8;
/// Elements recorded of one array literal.
const MAX_ELEMENTS: usize = 16;
/// Types recorded of one written union.
const MAX_UNION: usize = 16;
/// Objects around a literal in an argument.
const MAX_PATH: usize = 4;
/// Tests in force at once.
const MAX_TESTS: usize = 64;
/// Nesting read of one written type.
const TYPE_DEPTH: u32 = 8;

/// `None` for a file that calls no method on such a value and declares no
/// type.
pub(crate) fn collect(tree: &Tree, src: &[u8]) -> Option<TsFacts> {
    let grammar = crate::Grammar::new(&tree.language());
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
        inferred: None,
        tested: Vec::new(),
        root: tree.root_node(),
        grammar: &grammar,
        assigned: None,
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
    Param(u32, u32, u32),
    Tested(u32, Box<TsTest>, bool),
    Either(u32, u32),
    List(Vec<u32>),
}

impl Value<'_> {
    fn operands(&self, mut f: impl FnMut(u32)) {
        match self {
            Value::Null | Value::Of(_) | Value::Global(_) | Value::This(..) => {}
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
            Value::Tested(a, test, _) => {
                f(*a);
                if let TsTest::Passes(by) = **test {
                    f(by);
                }
            }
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
            Value::Param(a, i, n) => TsValue::Param(m(a), i, n),
            Value::Tested(a, mut test, holds) => {
                if let TsTest::Passes(by) = &mut *test {
                    *by = m(*by);
                }
                TsValue::Tested(m(a), test, holds)
            }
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

/// What leaving a scope restores: the lengths of the walker's lists.
#[derive(Clone, Copy)]
struct Mark {
    undo: usize,
    type_params: usize,
    tested: usize,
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
    /// The type of the function read last, where it is not written but one
    /// `return` says it.
    inferred: Option<TsType>,
    /// What the conditions around the node say of a name or a path
    /// (`this.x`), innermost last: its value there. [`TS_NONE`] is another
    /// variable of the name, and an empty path one that is assigned since.
    tested: Vec<(&'a str, u32)>,
    root: Node<'a>,
    grammar: &'a crate::Grammar,
    /// Every name and path the file assigns, by place; read when first
    /// asked for.
    assigned: Option<Vec<(u32, &'a str)>>,
    /// Functions, blocks and classes around the node.
    depth: u32,
}

impl<'a> Walker<'a> {
    fn finish(mut self) -> Option<TsFacts> {
        let mut used = vec![false; self.values.len()];
        for s in &self.out.sites {
            used[s.on as usize] = true;
        }
        for o in &self.out.objects {
            used[o.callee as usize] = true;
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
        for o in &mut self.out.objects {
            o.callee = at[o.callee as usize];
        }
        let names = |s: BTreeSet<&str>| s.into_iter().map(str::to_string).collect();
        self.out.type_names = names(self.type_names);
        self.out.type_params = names(self.params_named);
        let o = &self.out;
        let empty = o.sites.is_empty()
            && o.objects.is_empty()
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
        let tested = self.tested.iter().rev().find(|(p, _)| root_of(p) == name);
        if tested.is_some_and(|(_, v)| *v != TS_NONE) {
            self.tested.push((name, TS_NONE));
        }
        let was = self.locals.insert(name, v);
        self.undo.push((name, was));
    }

    fn leave(&mut self, mark: Mark) {
        while self.undo.len() > mark.undo {
            if let Some((name, was)) = self.undo.pop() {
                match was {
                    Some(v) => self.locals.insert(name, v),
                    None => self.locals.remove(name),
                };
            }
        }
        self.type_params.truncate(mark.type_params);
        self.tested.truncate(mark.tested);
        self.depth -= 1;
    }

    fn enter(&mut self) -> Mark {
        self.depth += 1;
        Mark {
            undo: self.undo.len(),
            type_params: self.type_params.len(),
            tested: self.tested.len(),
        }
    }

    fn children(&mut self, node: Node<'a>) {
        let mut c = node.walk();
        let kids: Vec<Node<'a>> = node.named_children(&mut c).collect();
        for k in kids {
            self.visit(k);
        }
    }

    fn field(&mut self, node: Node<'a>, name: &str) -> u32 {
        self.grammar
            .field(node, name)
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
            let k = match self.grammar.kind(k) {
                "export_statement" => match self.grammar.field(k, "declaration") {
                    Some(d) => d,
                    None => continue,
                },
                "ambient_declaration" => match k.named_child(0) {
                    Some(d) => d,
                    None => continue,
                },
                _ => k,
            };
            let name = self.grammar.field(k, "name").map(|n| self.text(n));
            match self.grammar.kind(k) {
                "lexical_declaration" | "variable_declaration" => {
                    let mut c = k.walk();
                    for d in k.named_children(&mut c) {
                        if top && let Some(name) = self.held_class(d) {
                            self.type_names.insert(name);
                        } else if let Some(p) = self.grammar.field(d, "name") {
                            self.bind_pattern(p, TS_NONE);
                        }
                    }
                }
                "function_declaration"
                | "generator_function_declaration"
                | "function_signature" => {
                    let Some(name) = name else { continue };
                    let ty = self.signature(k);
                    let written = self.grammar.field(k, "return_type").is_some();
                    if top {
                        self.type_names.insert(name);
                        if written
                            || !matches!(&ty, TsType::Function(_, p) if p.is_empty())
                        {
                            self.name_value(name, ty);
                        }
                    } else {
                        let v = self.push(Value::Of(ty));
                        self.bind(name, v);
                    }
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
            match self.grammar.kind(n) {
                "import_specifier" => {
                    let as_name = self
                        .grammar
                        .field(n, "alias")
                        .or_else(|| self.grammar.field(n, "name"));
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

    /// A function of the file's level, or an overload of one.
    fn name_value(&mut self, name: &str, ty: TsType) {
        if let Some((n, last)) = self.out.values_named.last_mut()
            && n == name
            && overloads(last, &ty)
        {
            return;
        }
        self.out.values_named.push((name.to_string(), ty));
    }

    /// A function or method by its written types.
    fn signature(&mut self, f: Node<'a>) -> TsType {
        let mark = self.type_params.len();
        self.push_type_params(f, Params::Open);
        let ty = self.function_type(f, 0);
        self.type_params.truncate(mark);
        ty
    }

    fn function_type(&self, f: Node<'a>, depth: u32) -> TsType {
        let given = self.parameters(f, depth);
        let ret = self.grammar.field(f, "return_type");
        let tests = |p: Node<'a>| -> Option<TsType> {
            // `x is A` of the first parameter; a test asks no other.
            let first = self
                .grammar
                .field(f, "parameters")
                .and_then(|l| l.named_child(0))
                .and_then(|p| self.grammar.field(p, "pattern"));
            let of = self.grammar.field(p, "name")?;
            (first.map(|n| self.text(n)) == Some(self.text(of))).then_some(())?;
            Some(self.ty(self.grammar.field(p, "type")?, depth + 1))
        };
        let ret = match ret {
            Some(p) if self.grammar.kind(p) == "type_predicate_annotation" => {
                match p.named_child(0).and_then(tests) {
                    Some(t) => return TsType::Guard(Box::new(t)),
                    None => TsType::Primitive,
                }
            }
            Some(p) if self.grammar.kind(p) == "type_predicate" => match tests(p) {
                Some(t) => return TsType::Guard(Box::new(t)),
                None => TsType::Primitive,
            },
            Some(t) => self.ty(t, depth),
            None => TsType::Unknown,
        };
        TsType::Function(Box::new(ret), given)
    }

    /// The written types of the parameters of `f`.
    fn parameters(&self, f: Node<'a>, depth: u32) -> Vec<TsType> {
        let mut out: Vec<TsType> = Vec::new();
        let Some(list) = self.grammar.field(f, "parameters") else {
            return out;
        };
        let mut c = list.walk();
        let mut at = 0;
        for p in list.named_children(&mut c) {
            if !matches!(
                self.grammar.kind(p),
                "required_parameter" | "optional_parameter"
            ) {
                continue;
            }
            match self
                .grammar
                .field(p, "pattern")
                .map(|n| self.grammar.kind(n))
            {
                Some("rest_pattern") | None => break,
                Some("this") => continue,
                _ => {}
            }
            let ty = self
                .grammar
                .field(p, "type")
                .map_or(TsType::Unknown, |t| self.ty(t, depth + 1));
            if ty != TsType::Unknown {
                out.resize(at, TsType::Unknown);
                out.push(ty);
            }
            at += 1;
        }
        out
    }

    /// Those `node` declares.
    fn push_type_params(&mut self, node: Node<'a>, used: Params) {
        let Some(list) = self.grammar.field(node, "type_parameters") else {
            return;
        };
        let mut c = list.walk();
        let params: Vec<Node<'a>> = list
            .named_children(&mut c)
            .filter(|k| self.grammar.kind(*k) == "type_parameter")
            .collect();
        for (i, p) in params.into_iter().enumerate() {
            let Some(name) = self.grammar.field(p, "name") else {
                continue;
            };
            let bound = self
                .grammar
                .field(p, "constraint")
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
        match self.grammar.kind(n) {
            "type_annotation" | "readonly_type" | "parenthesized_type"
            | "optional_type" | "constraint" => inner(first(n)),
            "type_identifier" | "nested_type_identifier" | "identifier" => {
                self.named(self.text(n), Vec::new())
            }
            "generic_type" => {
                let args = self.grammar.field(n, "type_arguments");
                let args = args.map_or_else(Vec::new, |a| self.types(a, depth));
                let name = self.grammar.field(n, "name").map_or("", |k| self.text(k));
                self.named(name, args)
            }
            "array_type" => match inner(first(n)) {
                TsType::Unknown => TsType::Array(Box::new(TsType::Unknown)),
                t => TsType::Array(Box::new(t)),
            },
            "tuple_type" => {
                let mut c = n.walk();
                let kids: Vec<Node<'a>> = n.named_children(&mut c).collect();
                if kids.iter().any(|k| self.grammar.kind(*k) == "rest_type") {
                    return TsType::Unknown;
                }
                let part = |k: Node<'a>| match self.grammar.kind(k) {
                    "required_parameter" | "optional_parameter" => {
                        inner(self.grammar.field(k, "type"))
                    }
                    _ => self.ty(k, depth + 1),
                };
                TsType::Tuple(kids.into_iter().map(part).collect())
            }
            "union_type" => {
                // `A | null | undefined`.
                let mut stack = vec![n];
                let mut parts: Vec<TsType> = Vec::new();
                while let Some(u) = stack.pop() {
                    let mut c = u.walk();
                    for k in u.named_children(&mut c) {
                        match self.grammar.kind(k) {
                            "union_type" => stack.push(k),
                            "literal_type"
                                if matches!(self.text(k), "null" | "undefined") => {}
                            "predefined_type" if self.text(k) == "void" => {}
                            "comment" => {}
                            _ => match self.ty(k, depth + 1) {
                                TsType::Unknown => return TsType::Unknown,
                                t if parts.contains(&t) => {}
                                t => parts.push(t),
                            },
                        }
                    }
                }
                let plain =
                    |t: &TsType| matches!(t, TsType::Literal(_) | TsType::Primitive);
                match parts.len() {
                    0 | 1 => parts.pop().unwrap_or_default(),
                    n if parts.iter().all(plain)
                        && (n > MAX_UNION || parts.contains(&TsType::Primitive)) =>
                    {
                        TsType::Primitive
                    }
                    n if n > MAX_UNION => TsType::Unknown,
                    _ => TsType::Union(parts),
                }
            }
            "intersection_type" => {
                let mut stack = vec![n];
                let mut parts: Vec<TsType> = Vec::new();
                while let Some(u) = stack.pop() {
                    let mut c = u.walk();
                    for k in u.named_children(&mut c) {
                        match self.grammar.kind(k) {
                            "intersection_type" => stack.push(k),
                            "comment" => {}
                            _ if parts.len() == MAX_UNION => return TsType::Unknown,
                            _ => parts.push(self.ty(k, depth + 1)),
                        }
                    }
                }
                TsType::Both(parts)
            }
            "predefined_type" => match self.text(n) {
                "string" | "number" | "boolean" | "symbol" => TsType::Primitive,
                _ => TsType::Unknown,
            },
            "template_literal_type" => TsType::Primitive,
            "literal_type" => match self.text(n) {
                "null" | "undefined" => TsType::Unknown,
                text => TsType::Literal(literal(text)),
            },
            // Its own type parameters are the call's to choose.
            "function_type" if self.grammar.field(n, "type_parameters").is_some() => {
                TsType::Function(Box::default(), Vec::new())
            }
            "function_type" => self.function_type(n, depth + 1),
            "object_type" => {
                let mut c = n.walk();
                let mut fields = Vec::new();
                for k in n.named_children(&mut c) {
                    match self.grammar.kind(k) {
                        "property_signature" => {
                            if let Some(name) = self.grammar.field(k, "name") {
                                let t = inner(self.grammar.field(k, "type"));
                                fields.push((self.text(name).to_string(), t));
                            }
                        }
                        // `{ [id: string]: A }` is a `Record<string, A>`.
                        "index_signature" => {
                            let t = inner(self.grammar.field(k, "type"));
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
            .filter(|k| !self.grammar.kind(*k).contains("comment"))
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
        let name = self
            .grammar
            .field(node, "name")
            .map_or(held, |n| self.text(n));
        let mark = self.enter();
        let (this, returns) = (self.this, std::mem::take(&mut self.returns));
        let tested = std::mem::take(&mut self.tested);
        self.push_type_params(node, Params::Given);
        let at = self.out.classes.len();
        self.out.classes.push(TsClass {
            name: name.to_string(),
            top: top && !name.is_empty(),
            members: Vec::new(),
            bases: self.bases(node),
            defaults: self.defaults(node),
            given: Vec::new(),
        });
        // `extends Mix(Base)` is read outside the class.
        let mut c = node.walk();
        let kids: Vec<Node<'a>> = node.named_children(&mut c).collect();
        for k in kids {
            if matches!(self.grammar.kind(k), "class_heritage" | "decorator") {
                self.visit(k);
            }
        }
        let own = self.push(Value::This(at as u32, false));
        let of_class = self.push(Value::This(at as u32, true));
        let Some(body) = self.grammar.field(node, "body") else {
            (self.this, self.returns) = (this, returns);
            self.tested = tested;
            self.leave(mark);
            return;
        };
        let mut c = body.walk();
        let members: Vec<Node<'a>> = body.named_children(&mut c).collect();
        let places: Vec<Option<usize>> =
            members.iter().map(|m| self.member(*m, at)).collect();
        for (m, place) in members.into_iter().zip(places) {
            let mut c = m.walk();
            let is_static = self.grammar.kind(m) == "class_static_block"
                || m.children(&mut c).any(|k| self.grammar.kind(k) == "static");
            self.this = if is_static { of_class } else { own };
            self.inferred = None;
            if self.grammar.kind(m) == "public_field_definition" {
                self.typed_value(m);
            } else {
                self.visit(m);
            }
            if let Some(place) = place
                && let Some(TsType::Function(ret, _)) = self.inferred.take()
            {
                let members = &mut self.out.classes[at].members;
                match &mut members[place].ty {
                    TsType::Function(r, _) if **r == TsType::Unknown => *r = ret,
                    t if self.grammar.kind(m) == "method_definition"
                        && *t == TsType::Unknown =>
                    {
                        *t = *ret;
                    }
                    _ => {}
                }
            }
        }
        (self.this, self.returns) = (this, returns);
        self.tested = tested;
        self.leave(mark);
    }

    /// The classes and interfaces `class` is written to extend or implement.
    fn bases(&self, class: Node<'a>) -> Vec<TsType> {
        let mut out = Vec::new();
        let mut stack = vec![class];
        while let Some(n) = stack.pop() {
            let mut c = n.walk();
            for k in n.named_children(&mut c) {
                let ty = match self.grammar.kind(k) {
                    "class_heritage" => {
                        stack.push(k);
                        continue;
                    }
                    "extends_clause" => match self.grammar.field(k, "value") {
                        Some(v)
                            if matches!(
                                self.grammar.kind(v),
                                "identifier" | "member_expression"
                            ) =>
                        {
                            let args = self.grammar.field(k, "type_arguments");
                            let args = args.map_or_else(Vec::new, |a| self.types(a, 0));
                            self.named(self.text(v), args)
                        }
                        // `extends Mix(Base)`: some base.
                        _ => TsType::Unknown,
                    },
                    "implements_clause" | "extends_type_clause" => {
                        out.extend(self.types(k, 0));
                        continue;
                    }
                    _ => continue,
                };
                out.push(ty);
            }
        }
        out
    }

    /// `class C<T = A>`.
    fn defaults(&self, class: Node<'a>) -> Vec<TsType> {
        let Some(list) = self.grammar.field(class, "type_parameters") else {
            return Vec::new();
        };
        let mut c = list.walk();
        let given = list
            .named_children(&mut c)
            .filter(|k| self.grammar.kind(*k) == "type_parameter")
            .map(|p| {
                self.grammar
                    .field(p, "value")
                    .and_then(|d| d.named_child(0))
                    .map_or(TsType::Unknown, |t| self.ty(t, 1))
            });
        let given: Vec<TsType> = given.collect();
        match given.iter().all(|t| *t == TsType::Unknown) {
            true => Vec::new(),
            false => given,
        }
    }

    /// Records the type of the member `m` declares, and says where.
    fn member(&mut self, m: Node<'a>, class: usize) -> Option<usize> {
        let mut c = m.walk();
        let marks: Vec<&str> = m.children(&mut c).map(|k| self.grammar.kind(k)).collect();
        let is_static = marks.contains(&"static");
        let name = self
            .grammar
            .field(m, "name")
            .filter(|n| self.grammar.kind(*n) != "computed_property_name")
            .map(|n| self.text(n).trim_matches(['"', '\'']).to_string());
        let ty = match self.grammar.kind(m) {
            "public_field_definition" | "property_signature" => {
                match self.grammar.field(m, "type") {
                    Some(t) => self.ty(t, 0),
                    None => {
                        self.grammar.field(m, "value").map_or(TsType::Unknown, |v| {
                            match self.grammar.kind(v) {
                                // `readonly kind = 'a'`.
                                "string" | "number" | "true" | "false"
                                    if marks.contains(&"readonly") =>
                                {
                                    TsType::Literal(literal(self.text(v)))
                                }
                                _ => self.value_type(v),
                            }
                        })
                    }
                }
            }
            "method_definition" | "method_signature" | "abstract_method_signature" => {
                if name.as_deref() == Some("constructor") {
                    self.parameter_properties(m, class);
                    return None;
                }
                if marks.contains(&"set") {
                    return None;
                }
                match self.signature(m) {
                    TsType::Function(ret, _) if marks.contains(&"get") => *ret,
                    ty => ty,
                }
            }
            _ => return None,
        };
        let name = name?;
        let members = &mut self.out.classes[class].members;
        if let Some(last) = members.last_mut()
            && last.name == name
            && last.is_static == is_static
            && overloads(&mut last.ty, &ty)
        {
            return None;
        }
        members.push(TsMember {
            name,
            ty,
            is_static,
        });
        Some(members.len() - 1)
    }

    /// `constructor(private xs: A[])` declares the field `xs`.
    fn parameter_properties(&mut self, constructor: Node<'a>, class: usize) {
        let Some(params) = self.grammar.field(constructor, "parameters") else {
            return;
        };
        self.out.classes[class].given = self.parameters(constructor, 0);
        let mut c = params.walk();
        for p in params.named_children(&mut c) {
            let mut kc = p.walk();
            let property = p.children(&mut kc).any(|k| {
                matches!(
                    self.grammar.kind(k),
                    "accessibility_modifier" | "readonly" | "override_modifier"
                )
            });
            let name = self
                .grammar
                .field(p, "pattern")
                .filter(|n| property && self.grammar.kind(*n) == "identifier");
            if let Some(name) = name {
                let ty = self
                    .grammar
                    .field(p, "type")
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
        match self.grammar.kind(v) {
            "new_expression" => {
                let args = self.grammar.field(v, "type_arguments");
                let args = args.map_or_else(inferred, |a| self.types(a, 0));
                match self.grammar.field(v, "constructor") {
                    Some(k)
                        if matches!(
                            self.grammar.kind(k),
                            "identifier" | "member_expression"
                        ) && !self.locals.contains_key(self.text(k)) =>
                    {
                        self.named(self.text(k), args)
                    }
                    _ => TsType::Unknown,
                }
            }
            "as_expression" => match (v.named_child(1), v.named_child(0)) {
                (Some(t), _) => self.ty(t, 0),
                // `'a' as const`
                (None, Some(k))
                    if matches!(
                        self.grammar.kind(k),
                        "string" | "number" | "true" | "false"
                    ) =>
                {
                    TsType::Literal(literal(self.text(k)))
                }
                _ => TsType::Unknown,
            },
            "arrow_function" | "function_expression"
                if self.grammar.field(v, "type_parameters").is_some() =>
            {
                TsType::Function(Box::default(), Vec::new())
            }
            "arrow_function" | "function_expression" => self.function_type(v, 0),
            "string" | "number" | "template_string" | "true" | "false" => {
                TsType::Primitive
            }
            _ => TsType::Unknown,
        }
    }

    // ---- functions ----

    /// `given`: the callee's value and the argument the function is.
    fn function(&mut self, node: Node<'a>, given: Option<(u32, u32)>) -> u32 {
        let outer = self.leave_tests(node);
        let mark = self.enter();
        let this = self.this;
        if !matches!(
            self.grammar.kind(node),
            "arrow_function" | "method_definition"
        ) {
            self.this = TS_NONE;
        }
        self.push_type_params(node, Params::Within);
        if let Some(name) = self
            .grammar
            .field(node, "name")
            .filter(|_| self.grammar.kind(node) == "function_expression")
        {
            self.bind(self.text(name), TS_NONE);
        }
        if let Some(p) = self.grammar.field(node, "parameter") {
            let v = self.given(given, 0);
            self.bind_pattern(p, v);
        }
        if let Some(params) = self.grammar.field(node, "parameters") {
            let mut c = params.walk();
            let params: Vec<Node<'a>> = params
                .named_children(&mut c)
                .filter(|p| {
                    matches!(
                        self.grammar.kind(*p),
                        "required_parameter" | "optional_parameter"
                    ) && self
                        .grammar
                        .field(*p, "pattern")
                        .is_none_or(|n| self.grammar.kind(n) != "this")
                })
                .collect();
            for (i, p) in params.into_iter().enumerate() {
                let Some(pattern) = self.grammar.field(p, "pattern") else {
                    continue;
                };
                let default = self.field(p, "value");
                let v = match self.grammar.field(p, "type") {
                    Some(t) => {
                        let ty = self.ty(t, 0);
                        self.of(ty)
                    }
                    // `(x = new A())` is no declaration the type propagation
                    // reads.
                    None if default != TS_NONE => match &self.values[default as usize] {
                        Value::New(ty, _) => {
                            let ty = ty.clone();
                            self.of(ty)
                        }
                        _ => default,
                    },
                    None => self.given(given, i as u32),
                };
                match pattern.named_child(0) {
                    // `...xs: A[]` is typed whole.
                    Some(name) if self.grammar.kind(pattern) == "rest_pattern" => {
                        let typed = self.grammar.field(p, "type").is_some();
                        self.bind_pattern(name, if typed { v } else { TS_NONE });
                    }
                    _ => self.bind_pattern(pattern, v),
                }
            }
        }
        let written = self.grammar.field(node, "return_type");
        self.returns.push(Returns::Nothing);
        let body = self.grammar.field(node, "body");
        let value = match body {
            Some(b) if self.grammar.kind(b) == "statement_block" => {
                self.declare(b, false);
                self.statements(b);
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
        let marks: Vec<&str> = node
            .children(&mut c)
            .map(|k| self.grammar.kind(k))
            .collect();
        let known = (returned != TS_NONE)
            .then(|| match &self.values[returned as usize] {
                Value::Of(ty) | Value::New(ty, _) => Some(ty.clone()),
                _ => None,
            })
            .flatten();
        let generic = self.grammar.field(node, "type_parameters").is_some();
        let (is_async, yields) = (marks.contains(&"async"), marks.contains(&"*"));
        let v = match written {
            Some(_) => {
                let ty = self.signature(node);
                self.push(Value::Of(ty))
            }
            None if yields => self.push(Value::Function(TS_NONE)),
            None if is_async => {
                let v = self.off(returned, Value::Promised(returned));
                self.push(Value::Function(v))
            }
            None => self.push(Value::Function(returned)),
        };
        self.this = this;
        self.leave(mark);
        self.enter_tests(outer, node);
        self.inferred = known
            .filter(|_| written.is_none() && !generic && !yields)
            .map(|ty| match is_async {
                true => TsType::Named("Promise".to_string(), vec![ty]),
                false => ty,
            })
            .map(|ty| TsType::Function(Box::new(ty), Vec::new()));
        v
    }

    /// The value of the variable or field `node`, a function given what its
    /// written type says.
    fn typed_value(&mut self, node: Node<'a>) -> u32 {
        let Some(v) = self.grammar.field(node, "value") else {
            return TS_NONE;
        };
        match self.grammar.field(node, "type") {
            Some(t)
                if matches!(
                    self.grammar.kind(v),
                    "arrow_function" | "function_expression"
                ) =>
            {
                let ty = self.ty(t, 0);
                let of = self.of(ty);
                self.function(v, Some((of, TS_NONE)))
            }
            _ => self.visit(v),
        }
    }

    fn given(&mut self, given: Option<(u32, u32)>, index: u32) -> u32 {
        match given {
            Some((callee, arg)) => self.off(callee, Value::Param(callee, arg, index)),
            None => TS_NONE,
        }
    }

    /// Binds the names of `pattern`, which is given the value `v`.
    fn bind_pattern(&mut self, pattern: Node<'a>, v: u32) {
        match self.grammar.kind(pattern) {
            "identifier" | "shorthand_property_identifier_pattern" => {
                self.bind(self.text(pattern), v);
            }
            "assignment_pattern" | "object_assignment_pattern" => {
                if let Some(left) = self.grammar.field(pattern, "left") {
                    if self.grammar.kind(left) == "shorthand_property_identifier_pattern"
                    {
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
                    match self.grammar.kind(k) {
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
                    match self.grammar.kind(k) {
                        "shorthand_property_identifier_pattern" => {
                            self.bind_property(k, v);
                        }
                        "object_assignment_pattern" => self.bind_pattern(k, v),
                        "pair_pattern" => {
                            let key = self.grammar.field(k, "key");
                            let of = match key {
                                Some(k)
                                    if self.grammar.kind(k) == "property_identifier" =>
                                {
                                    self.off(v, Value::Member(v, self.text(k)))
                                }
                                _ => TS_NONE,
                            };
                            if let Some(p) = self.grammar.field(k, "value") {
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
        match self.grammar.kind(node) {
            "comment"
            | "type_annotation"
            | "type_arguments"
            | "type_parameters"
            | "property_identifier"
            | "import_statement" => TS_NONE,
            "identifier" => {
                let name = self.text(node);
                if let Some(v) = self.of_tested(name).next().filter(|v| *v != TS_NONE) {
                    return v;
                }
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
                if !self.tested.is_empty()
                    && let Some(v) = self
                        .of_tested(self.text(node))
                        .next()
                        .filter(|v| *v != TS_NONE)
                {
                    return v;
                }
                let on = self.field(node, "object");
                let name = self.grammar.field(node, "property");
                let name = name.map_or("", |n| self.text(n));
                self.off(on, Value::Member(on, name))
            }
            "subscript_expression" => {
                let on = self.field(node, "object");
                self.field(node, "index");
                let index = self.grammar.field(node, "index");
                let at = index
                    .filter(|i| self.grammar.kind(*i) == "number")
                    .and_then(|i| self.text(i).parse().ok());
                match index {
                    Some(i) if self.grammar.kind(i) == "string" => {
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
                let first = node
                    .named_children(&mut c)
                    .find(|k| self.grammar.kind(*k) != "comment");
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
                let test = self.grammar.field(node, "condition");
                let a = self.where_test(test, true, |w| w.field(node, "consequence"));
                let b = self.where_test(test, false, |w| w.field(node, "alternative"));
                self.either(a, b)
            }
            "if_statement" => {
                self.field(node, "condition");
                let test = self.grammar.field(node, "condition");
                self.where_test(test, true, |w| w.field(node, "consequence"));
                self.where_test(test, false, |w| w.field(node, "alternative"));
                TS_NONE
            }
            "while_statement" => {
                self.enter_loop(node);
                self.field(node, "condition");
                let test = self.grammar.field(node, "condition");
                self.where_test(test, true, |w| w.field(node, "body"));
                TS_NONE
            }
            "do_statement" => {
                self.enter_loop(node);
                self.children(node);
                TS_NONE
            }
            "switch_statement" => {
                self.switch(node);
                TS_NONE
            }
            "binary_expression" => {
                let a = self.field(node, "left");
                let op = self
                    .grammar
                    .field(node, "operator")
                    .map(|o| self.grammar.kind(o));
                let left = self.grammar.field(node, "left");
                let b = match op {
                    Some("&&") => self.where_test(left, true, |w| w.field(node, "right")),
                    Some("||") => {
                        self.where_test(left, false, |w| w.field(node, "right"))
                    }
                    _ => self.field(node, "right"),
                };
                match op {
                    Some("??" | "||") => self.either(a, b),
                    Some("&&") => b,
                    _ => TS_NONE,
                }
            }
            "assignment_expression" | "augmented_assignment_expression" => {
                let left = self.grammar.field(node, "left");
                if let Some(l) = left.filter(|l| self.grammar.kind(*l) != "identifier") {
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
            | "method_definition" => self.function(node, None),
            "function_declaration" | "generator_function_declaration" => {
                self.inferred = None;
                let top = self.depth == 0;
                let v = self.function(node, None);
                if let Some(TsType::Function(ret, _)) = self.inferred.take()
                    && top
                    && let Some(name) = self.grammar.field(node, "name")
                {
                    let name = self.text(name);
                    let named = &mut self.out.values_named;
                    match named.iter_mut().rfind(|(n, _)| n == name) {
                        Some((_, TsType::Function(r, _))) if **r == TsType::Unknown => {
                            *r = ret;
                        }
                        Some(_) => {}
                        None => {
                            let ty = TsType::Function(ret, Vec::new());
                            named.push((name.to_string(), ty));
                        }
                    }
                }
                v
            }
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
            "statement_block" | "for_statement" | "internal_module" | "module" => {
                let mark = self.enter();
                self.declare(node, false);
                if self.grammar.kind(node) == "for_statement" {
                    self.enter_loop(node);
                }
                self.statements(node);
                self.leave(mark);
                TS_NONE
            }
            "catch_clause" => {
                let mark = self.enter();
                if let Some(p) = self.grammar.field(node, "parameter") {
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

    /// Reads the statements of a block: a test one of them leaves the block
    /// by holds, or does not, in those after it.
    fn statements(&mut self, block: Node<'a>) {
        let mut c = block.walk();
        let kids: Vec<Node<'a>> = block.named_children(&mut c).collect();
        for k in kids {
            self.visit(k);
            let mut test = Some(k);
            while let Some(k) = test
                .take()
                .filter(|k| self.grammar.kind(*k) == "if_statement")
            {
                let branch = |name| self.grammar.field(k, name);
                let Some(cond) = branch("condition") else {
                    break;
                };
                let other = branch("alternative").and_then(|e| e.named_child(0));
                let left = branch("consequence").is_some_and(leaves);
                if !left && !other.is_some_and(leaves) {
                    break;
                }
                let from = self.tested.len();
                self.test(cond, !left);
                self.forget_assigned(from, k);
                test = other.filter(|_| left);
            }
        }
    }

    // ---- tests ----

    /// The values the tests in force give `path`, innermost first.
    fn of_tested(&self, path: &str) -> impl Iterator<Item = u32> {
        let root = root_of(path);
        self.tested
            .iter()
            .rev()
            .filter(move |(p, v)| *p == path || *v == TS_NONE && *p == root)
            .map(|(_, v)| *v)
    }

    /// Reads what `f` does where `cond` is `holds`.
    fn where_test(
        &mut self,
        cond: Option<Node<'a>>,
        holds: bool,
        f: impl FnOnce(&mut Self) -> u32,
    ) -> u32 {
        let mark = self.tested.len();
        if let Some(c) = cond {
            self.test(c, holds);
            if self.tested.len() > mark && may_assign(self.text(c)) {
                self.forget_assigned(mark, c);
            }
        }
        let v = f(self);
        self.tested.truncate(mark);
        v
    }

    /// Puts what `cond` says of the names in it in force.
    fn test(&mut self, cond: Node<'a>, holds: bool) {
        match self.grammar.kind(cond) {
            "parenthesized_expression" => {
                if let Some(k) = cond.named_child(0) {
                    self.test(k, holds);
                }
            }
            "unary_expression" => {
                if let Some(k) = self.grammar.field(cond, "argument")
                    && self.text(cond).starts_with('!')
                {
                    self.test(k, !holds);
                }
            }
            "binary_expression" => {
                let part = |name| self.grammar.field(cond, name);
                let (Some(l), Some(op), Some(r)) =
                    (part("left"), part("operator"), part("right"))
                else {
                    return;
                };
                match self.grammar.kind(op) {
                    "&&" if holds => {
                        self.test(l, true);
                        self.test(r, true);
                    }
                    "||" if !holds => {
                        self.test(l, false);
                        self.test(r, false);
                    }
                    "instanceof"
                        if matches!(
                            self.grammar.kind(r),
                            "identifier" | "member_expression"
                        ) =>
                    {
                        let name = self.text(r);
                        if !self.locals.contains_key(root_of(name)) {
                            let ty = self.named(name, Vec::new());
                            self.say(l, TsTest::Is(ty), holds);
                        }
                    }
                    "===" | "==" => self.equals(l, r, holds),
                    "!==" | "!=" => self.equals(l, r, !holds),
                    _ => {}
                }
            }
            "call_expression" => {
                let args = self.grammar.field(cond, "arguments");
                let (Some(func), Some(arg)) = (
                    self.grammar.field(cond, "function"),
                    args.and_then(|a| a.named_child(0)),
                ) else {
                    return;
                };
                if !is_path(arg) || !is_path(func) {
                    return;
                }
                if self.text(func) == "Array.isArray" {
                    self.say(arg, TsTest::Array, holds);
                } else {
                    let by = self.visit(func);
                    if by != TS_NONE {
                        self.say(arg, TsTest::Passes(by), holds);
                    }
                }
            }
            "member_expression" => {
                if let Some((on, name)) = self.member_of(cond) {
                    self.say(on, TsTest::Truthy(name), holds);
                }
            }
            _ => {}
        }
    }

    /// `l === r`.
    fn equals(&mut self, l: Node<'a>, r: Node<'a>, holds: bool) {
        let said = |n: Node| {
            matches!(self.grammar.kind(n), "string" | "number" | "true" | "false")
                || is_path(n)
        };
        let (l, r) = match self.grammar.kind(l) {
            "string" | "number" | "true" | "false" => (r, l),
            _ => (l, r),
        };
        match self.grammar.kind(l) {
            "unary_expression" if self.grammar.kind(r) == "string" => {
                let on = self.grammar.field(l, "argument");
                if let Some(on) = on.filter(|_| self.text(l).starts_with("typeof")) {
                    let ty = self.text(r).trim_matches(['"', '\'']).to_string();
                    self.say(on, TsTest::Typeof(ty), holds);
                }
            }
            "member_expression" if said(r) => {
                if let Some((on, name)) = self.member_of(l) {
                    let to = match self.grammar.kind(r) {
                        "member_expression" => self.text(r).to_string(),
                        "identifier" | "this" => return,
                        _ => literal(self.text(r)),
                    };
                    self.say(on, TsTest::Member(name, to), holds);
                }
            }
            _ => {}
        }
    }

    /// The path and the member of `x.kind`, not of `this.kind`.
    fn member_of(&self, node: Node<'a>) -> Option<(Node<'a>, String)> {
        let on = self.grammar.field(node, "object")?;
        let name = self.grammar.field(node, "property")?;
        (self.grammar.kind(on) != "this").then(|| (on, self.text(name).to_string()))
    }

    fn say(&mut self, on: Node<'a>, test: TsTest, holds: bool) {
        if !is_path(on)
            || self.grammar.kind(on) == "this"
            || self.tested.len() >= MAX_TESTS
        {
            return;
        }
        let was = self.visit(on);
        // Only a class says what a value nothing is known of is.
        if was == TS_NONE && matches!(test, TsTest::Member(..) | TsTest::Truthy(_)) {
            return;
        }
        let v = self.push(Value::Tested(was, Box::new(test), holds));
        self.tested.push((self.text(on), v));
    }

    /// `path` is given another value.
    fn forget(&mut self, path: &str, from: usize) {
        for (p, v) in &mut self.tested[from..] {
            if *v != TS_NONE && is_under(p, path) {
                *p = "";
            }
        }
    }

    /// Whether the file assigns `path`, or what it is read off, within `span`.
    fn assigns(&mut self, path: &str, span: std::ops::Range<usize>) -> bool {
        let root = self.root;
        let src = self.src;
        let grammar = self.grammar;
        let all = self
            .assigned
            .get_or_insert_with(|| assignments(root, src, grammar));
        let from = all.partition_point(|(at, _)| (*at as usize) < span.start);
        all[from..]
            .iter()
            .take_while(|(at, _)| (*at as usize) < span.end)
            .any(|(_, p)| is_under(path, p))
    }

    /// Forgets the tests after the first `from` of what `within` assigns.
    fn forget_assigned(&mut self, from: usize, within: Node<'a>) {
        for i in from..self.tested.len() {
            let (path, v) = self.tested[i];
            if v != TS_NONE && !path.is_empty() && self.assigns(path, within.byte_range())
            {
                self.tested[i].0 = "";
            }
        }
    }

    /// A loop's body runs again after what it assigns.
    fn enter_loop(&mut self, node: Node<'a>) {
        self.forget_assigned(0, node);
    }

    /// The tests in force around the function `node`, which runs later: in it
    /// hold those of names that are assigned nowhere.
    fn leave_tests(&mut self, node: Node<'a>) -> Vec<(&'a str, u32)> {
        if self.tested.is_empty() {
            return Vec::new();
        }
        let outer = std::mem::take(&mut self.tested);
        if matches!(
            self.grammar.kind(node),
            "arrow_function" | "function_expression"
        ) {
            let file = self.root.byte_range();
            for (path, v) in &outer {
                let kept = *v == TS_NONE
                    || !path.is_empty()
                        && root_of(path) == *path
                        && !self.assigns(path, file.clone());
                if kept {
                    self.tested.push((*path, *v));
                }
            }
        }
        outer
    }

    fn enter_tests(&mut self, outer: Vec<(&'a str, u32)>, node: Node<'a>) {
        self.tested = outer;
        self.forget_assigned(0, node);
    }

    /// `switch (x.kind) { case 'a': … }`.
    fn switch(&mut self, node: Node<'a>) {
        self.field(node, "value");
        let on = self
            .grammar
            .field(node, "value")
            .and_then(|v| v.named_child(0));
        let Some(body) = self.grammar.field(node, "body") else {
            return;
        };
        let mark = self.enter();
        let mut c = body.walk();
        let cases: Vec<Node<'a>> = body.named_children(&mut c).collect();
        for k in &cases {
            self.declare(*k, false);
        }
        // Whether the code before the case runs on into it.
        let mut enters = false;
        for k in &cases {
            let from = self.tested.len();
            if let Some(on) = on.filter(|_| !enters) {
                match self.grammar.field(*k, "value") {
                    Some(v) => self.equals(on, v, true),
                    None => {
                        for v in
                            cases.iter().filter_map(|k| self.grammar.field(*k, "value"))
                        {
                            self.equals(on, v, false);
                        }
                    }
                }
            }
            let mut c = k.walk();
            let kids: Vec<Node<'a>> = k.named_children(&mut c).collect();
            let last = kids.iter().rfind(|k| self.grammar.kind(**k) != "comment");
            enters = !last.is_some_and(|l| leaves(*l));
            for s in kids {
                self.visit(s);
            }
            self.tested.truncate(from);
        }
        self.leave(mark);
    }

    /// `x = v`: a local without a written type may hold either from here on.
    fn reassign(&mut self, left: Node<'a>, v: u32) {
        if !self.tested.is_empty()
            && matches!(
                self.grammar.kind(left),
                "identifier"
                    | "member_expression"
                    | "shorthand_property_identifier_pattern"
            )
        {
            self.forget(self.text(left), 0);
        }
        match self.grammar.kind(left) {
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
                if let Some(k) = self.grammar.field(left, "value") {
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
            .filter(|k| self.grammar.kind(*k) != "comment")
            .collect();
        if let [only] = kids.as_slice()
            && self.grammar.kind(*only) == "spread_element"
        {
            let v = only.named_child(0).map_or(TS_NONE, |k| self.visit(k));
            return self.off(v, Value::Copy(v));
        }
        let plain = !kids.is_empty()
            && kids.len() <= MAX_ELEMENTS
            && kids
                .iter()
                .all(|k| self.grammar.kind(*k) != "spread_element");
        let parts: Vec<u32> = kids.into_iter().map(|k| self.visit(k)).collect();
        if plain && parts.iter().any(|v| *v != TS_NONE) {
            self.push(Value::List(parts))
        } else {
            TS_NONE
        }
    }

    fn call(&mut self, node: Node<'a>) -> u32 {
        let Some(func) = self.grammar.field(node, "function") else {
            self.children(node);
            return TS_NONE;
        };
        // `await f<A>()` is parsed as a call of `await f`.
        let awaited = self.grammar.kind(func) == "await_expression"
            && self.grammar.field(node, "type_arguments").is_some();
        let func = func.named_child(0).filter(|_| awaited).unwrap_or(func);
        let callee = self.visit(func);
        if callee != TS_NONE
            && self.grammar.kind(func) == "member_expression"
            && let Value::Member(on, name) = self.values[callee as usize]
            && self.followed(on)
        {
            self.out.sites.push(TsSite {
                site_byte: node.start_byte() as u32,
                name: name.to_string(),
                on,
            });
        }
        let Some(args) = self.grammar.field(node, "arguments") else {
            return TS_NONE;
        };
        let mut c = args.walk();
        let kids: Vec<Node<'a>> = args
            .named_children(&mut c)
            .filter(|k| self.grammar.kind(*k) != "comment")
            .collect();
        let mut given = Vec::new();
        for (i, a) in kids.into_iter().enumerate() {
            self.object(a, callee, false, i);
            let v = match self.grammar.kind(a) {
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
        )
    }

    /// Records the literals in `arg`, argument `at` of a call of `callee`.
    fn object(&mut self, arg: Node<'a>, callee: u32, constructed: bool, at: usize) {
        if callee == TS_NONE || !matches!(self.grammar.kind(arg), "object" | "array") {
            return;
        }
        let mut stack: Vec<(Node<'a>, Vec<String>)> = vec![(arg, Vec::new())];
        while let Some((n, path)) = stack.pop() {
            let mut members = Vec::new();
            let mut c = n.walk();
            for m in n.named_children(&mut c) {
                let (key, v) = match self.grammar.kind(m) {
                    "method_definition" => {
                        members.push(m.start_byte() as u32);
                        continue;
                    }
                    "pair" => match (self.grammar.field(m, "key"), m) {
                        (Some(k), m) => (
                            self.text(k).trim_matches(['"', '\'']),
                            self.grammar.field(m, "value"),
                        ),
                        _ => continue,
                    },
                    // An element.
                    _ => ("", Some(m)),
                };
                let Some(v) = v else {
                    continue;
                };
                match self.grammar.kind(v) {
                    "arrow_function" | "function_expression"
                        if self.grammar.kind(n) == "object" =>
                    {
                        members.push(v.start_byte() as u32);
                    }
                    "object" | "array" if path.len() < MAX_PATH => {
                        let mut path = path.clone();
                        path.push(key.to_string());
                        stack.push((v, path));
                    }
                    _ => {}
                }
            }
            if !members.is_empty() {
                self.out.objects.push(TsObject {
                    callee,
                    constructed,
                    arg: at as u32,
                    path,
                    members,
                });
            }
        }
    }

    fn new_expression(&mut self, node: Node<'a>) -> u32 {
        let mut first = TS_NONE;
        if let Some(args) = self.grammar.field(node, "arguments") {
            let mut c = args.walk();
            let kids: Vec<Node<'a>> = args.named_children(&mut c).collect();
            let class = self.grammar.field(node, "constructor");
            for (i, k) in kids.into_iter().enumerate() {
                if matches!(self.grammar.kind(k), "object" | "array")
                    && let Some(class) =
                        class.filter(|c| is_path(*c) && self.grammar.kind(*c) != "this")
                {
                    let class = self.visit(class);
                    self.object(k, class, true, i);
                }
                let v = self.visit(k);
                if i == 0 {
                    first = v;
                }
            }
        }
        let Some(class) = self.grammar.field(node, "constructor") else {
            return TS_NONE;
        };
        if !matches!(self.grammar.kind(class), "identifier" | "member_expression") {
            self.visit(class);
            return TS_NONE;
        }
        let name = self.text(class);
        let head = name.split('.').next().unwrap_or(name);
        if self.locals.contains_key(head) {
            return TS_NONE;
        }
        let args = self.grammar.field(node, "type_arguments");
        let args = args.map_or_else(inferred, |a| self.types(a, 0));
        match self.named(name, args) {
            TsType::Unknown => TS_NONE,
            ty => self.push(Value::New(ty, first)),
        }
    }

    fn alias(&mut self, node: Node<'a>) {
        if self.depth > 0 {
            return;
        }
        let Some(name) = self.grammar.field(node, "name") else {
            return;
        };
        let mark = self.type_params.len();
        self.push_type_params(node, Params::Given);
        let ty = self
            .grammar
            .field(node, "value")
            .map_or(TsType::Unknown, |t| self.ty(t, 0));
        self.type_params.truncate(mark);
        self.out.aliases.push((self.text(name).to_string(), ty));
    }

    /// The variable that holds a class: `const C = class { … }`.
    fn held_class(&self, declarator: Node<'a>) -> Option<&'a str> {
        let name = self.grammar.field(declarator, "name")?;
        let value = self.grammar.field(declarator, "value")?;
        (self.grammar.kind(name) == "identifier" && self.grammar.kind(value) == "class")
            .then(|| self.text(name))
    }

    fn variable(&mut self, node: Node<'a>) {
        if self.depth == 0
            && let Some(name) = self.held_class(node)
        {
            self.held = name;
            self.field(node, "value");
            return;
        }
        self.inferred = None;
        let value = self.typed_value(node);
        let inferred = self.inferred.take();
        let Some(pattern) = self.grammar.field(node, "name") else {
            return;
        };
        let v = match self.grammar.field(node, "type") {
            Some(t) => {
                let ty = self.ty(t, 0);
                if self.depth == 0 && self.grammar.kind(pattern) == "identifier" {
                    let named = (self.text(pattern).to_string(), ty.clone());
                    self.out.values_named.push(named);
                }
                self.of(ty)
            }
            None => {
                if self.depth == 0
                    && self.grammar.kind(pattern) == "identifier"
                    && let Some(v) = self.grammar.field(node, "value")
                {
                    let mut ty = self.value_type(v);
                    if let (TsType::Function(ret, _), Some(TsType::Function(r, _))) =
                        (&mut ty, inferred)
                        && matches!(
                            self.grammar.kind(v),
                            "arrow_function" | "function_expression"
                        )
                        && **ret == TsType::Unknown
                    {
                        *ret = r;
                    }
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
        self.enter_loop(node);
        let mut c = node.walk();
        let marks: Vec<&str> = node
            .children(&mut c)
            .map(|k| self.grammar.kind(k))
            .collect();
        let mut v = if marks.contains(&"of") {
            self.off(right, Value::Element(right))
        } else {
            self.of(TsType::Primitive)
        };
        if marks.contains(&"await") {
            v = self.off(v, Value::Await(v));
        }
        if let Some(left) = self.grammar.field(node, "left") {
            if self.grammar.field(node, "kind").is_some() {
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

/// The type arguments of a `new C()` that writes none: they are inferred.
fn inferred() -> Vec<TsType> {
    vec![TsType::Unknown]
}

/// A literal as [`TsType::Literal`] holds it.
fn literal(text: &str) -> String {
    match text.strip_prefix('"').and_then(|t| t.strip_suffix('"')) {
        Some(t) => format!("'{t}'"),
        None => text.to_string(),
    }
}

/// Whether `next` is an overload of the function `last` that gives the same;
/// what the two are given is then the call's to choose.
fn overloads(last: &mut TsType, next: &TsType) -> bool {
    match (last, next) {
        (TsType::Function(a, given), TsType::Function(b, other)) if a == b => {
            if given != other {
                given.clear();
            }
            true
        }
        _ => false,
    }
}

/// Whether `node` is a name or members read off one: `x`, `this.a.b`.
fn is_path(node: Node) -> bool {
    let mut n = node;
    while n.kind() == "member_expression" {
        match n.child_by_field_name("object") {
            Some(o) => n = o,
            None => return false,
        }
    }
    matches!(n.kind(), "identifier" | "this")
}

/// Whether `text` may hold an assignment.
fn may_assign(text: &str) -> bool {
    let b = text.as_bytes();
    (1..b.len()).any(|i| {
        b[i] == b'='
            && !matches!(b[i - 1], b'=' | b'!' | b'<' | b'>')
            && !matches!(b.get(i + 1), Some(b'=' | b'>'))
    })
}

fn root_of(path: &str) -> &str {
    path.split(['.', '?', '[', '!'])
        .next()
        .unwrap_or(path)
        .trim()
}

/// Whether `path` is `of` or read off it.
fn is_under(path: &str, of: &str) -> bool {
    path.strip_prefix(of)
        .is_some_and(|r| r.is_empty() || r.starts_with(['.', '?', '[', '!']))
}

/// Whether nothing after the statement `n` runs next.
fn leaves(n: Node) -> bool {
    let mut n = n;
    loop {
        match n.kind() {
            "return_statement" | "throw_statement" | "break_statement"
            | "continue_statement" => return true,
            "statement_block" => {
                let mut c = n.walk();
                match n
                    .named_children(&mut c)
                    .filter(|k| k.kind() != "comment")
                    .last()
                {
                    Some(last) => n = last,
                    None => return false,
                }
            }
            "if_statement" => {
                let other = n
                    .child_by_field_name("alternative")
                    .and_then(|e| e.named_child(0));
                let (Some(then), Some(other)) =
                    (n.child_by_field_name("consequence"), other)
                else {
                    return false;
                };
                if !leaves(then) {
                    return false;
                }
                n = other;
            }
            _ => return false,
        }
    }
}

/// What the file assigns, by place.
fn assignments<'a>(
    root: Node<'a>,
    src: &'a [u8],
    grammar: &crate::Grammar,
) -> Vec<(u32, &'a str)> {
    let mut out = Vec::new();
    let mut c = root.walk();
    loop {
        let n = c.node();
        let left = match grammar.kind(n) {
            "assignment_expression" | "augmented_assignment_expression" => {
                grammar.field(n, "left")
            }
            "for_in_statement" if grammar.field(n, "kind").is_none() => {
                grammar.field(n, "left")
            }
            _ => None,
        };
        let mut stack: Vec<Node> = left.into_iter().collect();
        while let Some(l) = stack.pop() {
            match grammar.kind(l) {
                "identifier"
                | "member_expression"
                | "shorthand_property_identifier_pattern" => {
                    let text = std::str::from_utf8(&src[l.byte_range()]).unwrap_or("");
                    out.push((n.start_byte() as u32, text));
                }
                _ => {
                    let mut c = l.walk();
                    stack.extend(l.named_children(&mut c));
                }
            }
        }
        if c.goto_first_child() {
            continue;
        }
        while !c.goto_next_sibling() {
            if !c.goto_parent() {
                out.sort_by_key(|(at, _)| *at);
                return out;
            }
        }
    }
}
