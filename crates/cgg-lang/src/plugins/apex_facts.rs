//! Reads an Apex file's declarations, locals and call expressions into
//! [`ApexFacts`], for `cgg_resolve::apex_types`.

use cgg_core::apex::{
    ApexClass, ApexClassKind, ApexExpr, ApexFacts, ApexField, ApexFunction, ApexLocal,
    ApexSite, ApexType,
};
use cgg_core::{AccessorUse, PropertyAccessor, PropertyUses};
use std::collections::BTreeSet;
use tree_sitter::{Node, Tree};

pub(super) fn read(tree: &Tree, source: &[u8]) -> ApexFacts {
    let root = tree.root_node();
    let mut r = Reader {
        source,
        out: ApexFacts {
            broken: root.has_error(),
            ..Default::default()
        },
        owners: Vec::new(),
        scope_end: root.end_byte() as u32,
    };
    r.visit(root);
    r.out
}

struct Reader<'a> {
    source: &'a [u8],
    out: ApexFacts,
    /// The classes around the node, innermost last.
    owners: Vec<u32>,
    /// Where the innermost block, loop or function ends.
    scope_end: u32,
}

impl<'a> Reader<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn lower(&self, n: Node) -> String {
        self.text(n).to_ascii_lowercase()
    }

    fn children(&mut self, node: Node) {
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.visit(k);
        }
    }

    /// Visits `node`'s children in a scope that ends with it.
    fn scoped(&mut self, node: Node) {
        let outer = std::mem::replace(&mut self.scope_end, node.end_byte() as u32);
        self.children(node);
        self.scope_end = outer;
    }

    fn visit(&mut self, node: Node) {
        match node.kind() {
            "class_declaration" | "interface_declaration" | "enum_declaration" => {
                self.class(node);
            }
            "method_declaration" | "constructor_declaration" => {
                self.function(node);
                self.scoped(node);
            }
            "block"
            | "constructor_body"
            | "for_statement"
            | "enhanced_for_statement"
            | "catch_clause"
            | "switch_rule" => {
                if node.kind() == "enhanced_for_statement" {
                    self.bind(node, node);
                }
                self.scoped(node);
            }
            "formal_parameter" => self.bind(node, node),
            "when_sobject_type" => self.bind_case(node),
            "local_variable_declaration" => {
                let mut c = node.walk();
                for d in node.children_by_field_name("declarator", &mut c) {
                    self.bind(node, d);
                }
                self.children(node);
            }
            "field_declaration" | "constant_declaration" => self.field(node),
            "enum_constant" => {
                if let (Some(owner), Some(n)) =
                    (self.owners.last(), node.child_by_field_name("name"))
                {
                    let ty = ApexType {
                        name: self.out.classes[*owner as usize].path.clone(),
                        args: Vec::new(),
                    };
                    let (owner, name) = (*owner, self.lower(n));
                    self.out.fields.push(ApexField { owner, name, ty });
                }
            }
            "annotation" | "comment" | "line_comment" | "block_comment" => {}
            "explicit_constructor_invocation" => self.delegation(node),
            _ if is_expression(node.kind()) => {
                self.expr(node);
            }
            _ => self.children(node),
        }
    }

    fn class(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return self.children(node);
        };
        let name = self.text(name);
        let path = match self.owners.last() {
            Some(o) => format!("{}.{name}", self.out.classes[*o as usize].path),
            None => name.to_string(),
        };
        let mut bases = Vec::new();
        let mut extends = false;
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if matches!(k.kind(), "superclass" | "interfaces" | "extends_interfaces") {
                extends |= k.kind() == "superclass";
                self.types_in(k, &mut bases);
            }
        }
        self.owners.push(self.out.classes.len() as u32);
        self.out.classes.push(ApexClass {
            path,
            kind: match node.kind() {
                "class_declaration" => ApexClassKind::Class,
                "interface_declaration" => ApexClassKind::Interface,
                _ => ApexClassKind::Enum,
            },
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            bases,
            extends,
        });
        self.children(node);
        self.owners.pop();
    }

    fn types_in(&self, node: Node, out: &mut Vec<ApexType>) {
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if k.kind() == "type_list" {
                self.types_in(k, out);
            } else if !k.kind().contains("comment") {
                out.push(self.ty(k));
            }
        }
    }

    fn function(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name") else {
            return;
        };
        let mut params = Vec::new();
        if let Some(list) = node.child_by_field_name("parameters") {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                if p.kind() == "formal_parameter" {
                    params.push(self.type_of(p));
                }
            }
        }
        self.out.functions.push(ApexFunction {
            start_byte: node.start_byte() as u32,
            owner: self.owners.last().copied(),
            name: self.text(name).to_string(),
            constructor: node.kind() == "constructor_declaration",
            is_static: super::java::has_modifier(node, "static"),
            params,
            returns: self.type_of(node),
        });
    }

    fn field(&mut self, node: Node) {
        let ty = self.type_of(node);
        let mut c = node.walk();
        for d in node.children_by_field_name("declarator", &mut c) {
            if let (Some(owner), Some(n)) =
                (self.owners.last(), d.child_by_field_name("name"))
            {
                self.out.fields.push(ApexField {
                    owner: *owner,
                    name: self.lower(n),
                    ty: ty.clone(),
                });
            }
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            if k.kind() != "accessor_list" {
                self.visit(k);
                continue;
            }
            let mut a = k.walk();
            for accessor in k.named_children(&mut a) {
                if accessor
                    .child_by_field_name("accessor")
                    .is_some_and(|w| self.lower(w) == "set")
                {
                    self.out.locals.push(ApexLocal {
                        name: "value".into(),
                        ty: ty.clone(),
                        start_byte: accessor.start_byte() as u32,
                        end_byte: accessor.end_byte() as u32,
                    });
                }
                self.scoped(accessor);
            }
        }
    }

    /// The type `node` writes; none for a constructor.
    fn type_of(&self, node: Node) -> ApexType {
        node.child_by_field_name("type")
            .map(|t| self.ty(t))
            .unwrap_or_default()
    }

    /// The variable `named` declares, of the type `typed` writes.
    fn bind(&mut self, typed: Node, named: Node) {
        if let Some(n) = named.child_by_field_name("name") {
            let ty = self.type_of(typed);
            self.bind_as(n, ty);
        }
    }

    /// `when T x`: a type and a name, without fields.
    fn bind_case(&mut self, node: Node) {
        let last = node.named_child_count().saturating_sub(1);
        if let (Some(t), Some(n)) = (node.named_child(0), node.named_child(last as u32))
            && t.id() != n.id()
        {
            let ty = self.ty(t);
            self.bind_as(n, ty);
        }
    }

    fn bind_as(&mut self, name: Node, ty: ApexType) {
        let start = name.start_byte() as u32;
        self.out.locals.push(ApexLocal {
            name: self.lower(name),
            ty,
            start_byte: start,
            end_byte: self.scope_end,
        });
    }

    fn ty(&self, t: Node) -> ApexType {
        match t.kind() {
            "void_type" => ApexType::default(),
            "array_type" => {
                let of = t.child_by_field_name("element").map(|e| self.ty(e));
                list_of(of.unwrap_or_default())
            }
            "annotated_type" => {
                let last = t.named_child_count().checked_sub(1);
                last.and_then(|i| t.named_child(i as u32))
                    .map_or_else(ApexType::default, |t| self.ty(t))
            }
            "generic_type" => {
                let mut c = t.walk();
                let mut out = ApexType::default();
                for k in t.named_children(&mut c) {
                    if k.kind() == "type_arguments" {
                        self.types_in(k, &mut out.args);
                    } else if out.name.is_empty() {
                        out.name = self.ty(k).name;
                    }
                }
                out
            }
            _ => ApexType {
                name: self
                    .text(t)
                    .chars()
                    .filter(|c| !c.is_whitespace())
                    .collect(),
                args: Vec::new(),
            },
        }
    }

    fn delegation(&mut self, node: Node) {
        let args = node.child_by_field_name("arguments");
        // The reference is recorded where the class is known.
        let Some(r) = super::java::constructor_delegation(node, self.source) else {
            return self.children(node);
        };
        let e = self.site(node, &r.name);
        let args = self.args(args);
        self.out.exprs[e as usize].1 = ApexExpr::Construct {
            of_base: r.receiver_hint == "super",
            args,
        };
    }

    fn push(&mut self, node: Node, e: ApexExpr) -> u32 {
        self.out.exprs.push((node.start_byte() as u32, e));
        self.out.exprs.len() as u32 - 1
    }

    /// A call's expression, recorded before those inside it, as the
    /// references are.
    fn site(&mut self, node: Node, name: &str) -> u32 {
        let e = self.push(node, ApexExpr::Unknown);
        self.out.sites.push(ApexSite {
            site_byte: node.start_byte() as u32,
            name: name.to_ascii_lowercase(),
            expr: e,
        });
        e
    }

    fn args(&mut self, list: Option<Node>) -> Vec<u32> {
        let mut out = Vec::new();
        if let Some(list) = list {
            let mut c = list.walk();
            for a in list.named_children(&mut c) {
                if !a.kind().contains("comment") {
                    out.push(self.expr(a));
                }
            }
        }
        out
    }

    fn unknown(&mut self, node: Node) -> u32 {
        self.children(node);
        self.push(node, ApexExpr::Unknown)
    }

    fn value(&mut self, node: Node, name: &str) -> u32 {
        self.children(node);
        self.push(node, ApexExpr::Value(plain(name)))
    }

    /// Reads an expression, and every call in it.
    fn expr(&mut self, node: Node) -> u32 {
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "identifier" => {
                let name = self.lower(node);
                self.push(node, ApexExpr::Name(name))
            }
            "this" => self.push(node, ApexExpr::This),
            "super" => self.push(node, ApexExpr::Super),
            "parenthesized_expression" => match operand(node) {
                Some(e) => self.expr(e),
                None => self.unknown(node),
            },
            "field_access" => {
                let (Some(on), Some(f)) = (field("object"), field("field")) else {
                    return self.unknown(node);
                };
                let on = self.expr(on);
                let name = self.lower(f);
                self.push(node, ApexExpr::Member(on, name))
            }
            "method_invocation" => {
                let Some(n) = field("name") else {
                    return self.unknown(node);
                };
                let name = self.lower(n);
                let e = self.site(node, &name);
                let on = field("object").map(|o| self.expr(o));
                let args = self.args(field("arguments"));
                self.out.exprs[e as usize].1 = ApexExpr::Call { on, name, args };
                e
            }
            "object_creation_expression" => {
                let Some(t) = field("type") else {
                    return self.unknown(node);
                };
                let e = self.site(node, self.text(t));
                let args = self.args(field("arguments"));
                self.out.exprs[e as usize].1 = ApexExpr::New(self.ty(t), args);
                let mut c = node.walk();
                if let Some(body) =
                    node.children(&mut c).find(|k| k.kind() == "class_body")
                {
                    self.children(body);
                }
                e
            }
            "array_access" => {
                let on = field("array").map(|a| self.expr(a));
                if let Some(i) = field("index") {
                    self.expr(i);
                }
                match on {
                    Some(on) => self.push(node, ApexExpr::Index(on)),
                    None => self.push(node, ApexExpr::Unknown),
                }
            }
            "cast_expression" => {
                if let Some(v) = field("value") {
                    self.expr(v);
                }
                let ty = self.type_of(node);
                self.push(node, ApexExpr::Value(ty))
            }
            // `new X[]{…}`, `new List<X>{…}`, `new Set<X>{…}`.
            "array_creation_expression" | "map_creation_expression" => {
                self.children(node);
                let ty = self.type_of(node);
                let ty = if field("dimensions").is_some() {
                    list_of(ty)
                } else {
                    ty
                };
                self.push(node, ApexExpr::Value(ty))
            }
            "ternary_expression" => {
                if let Some(c) = field("condition") {
                    self.expr(c);
                }
                match (field("consequence"), field("alternative")) {
                    (Some(a), Some(b)) => {
                        let (a, b) = (self.expr(a), self.expr(b));
                        self.push(node, ApexExpr::Either(a, b))
                    }
                    _ => self.unknown(node),
                }
            }
            "binary_expression" => {
                let (Some(l), Some(r)) = (field("left"), field("right")) else {
                    return self.unknown(node);
                };
                let op = field("operator").map_or("", |o| self.text(o));
                let (a, b) = (self.expr(l), self.expr(r));
                let e = match op {
                    "+" | "-" | "*" | "/" => ApexExpr::Arithmetic(a, b),
                    "??" => ApexExpr::Either(a, b),
                    "&" | "|" | "^" | "<<" | ">>" | ">>>" => ApexExpr::Unknown,
                    _ => ApexExpr::Value(plain("Boolean")),
                };
                self.push(node, e)
            }
            "instanceof_expression" => self.value(node, "Boolean"),
            "assignment_expression" => {
                let left = field("left").map(|l| self.expr(l));
                if let Some(r) = field("right") {
                    self.expr(r);
                }
                left.unwrap_or_else(|| self.push(node, ApexExpr::Unknown))
            }
            "unary_expression" | "update_expression" => {
                let not = field("operator").is_some_and(|o| self.text(o) == "!");
                match field("operand") {
                    Some(_) if not => self.value(node, "Boolean"),
                    Some(o) => self.expr(o),
                    None => self.unknown(node),
                }
            }
            "int" => {
                let long = self.text(node).ends_with(['l', 'L']);
                self.value(node, if long { "Long" } else { "Integer" })
            }
            "decimal_floating_point_literal" => {
                let double = self.text(node).ends_with(['d', 'D']);
                self.value(node, if double { "Double" } else { "Decimal" })
            }
            "boolean" => self.value(node, "Boolean"),
            "string_literal" | "multi_line_string_literal" => self.value(node, "String"),
            "null_literal" => self.push(node, ApexExpr::Null),
            "class_literal" => self.push(node, ApexExpr::Value(plain("Type"))),
            "query_expression" => {
                self.children(node);
                let of = queried(node).map(|n| self.text(n)).unwrap_or_default();
                self.push(node, ApexExpr::Query(plain(of)))
            }
            _ => self.unknown(node),
        }
    }
}

/// The object a SOQL query selects from.
fn queried(query: Node) -> Option<Node> {
    let body = query.named_child(0)?;
    let from = body.child_by_field_name("from_clause")?;
    let mut at = from.named_child(0)?;
    while at.kind() != "identifier" {
        at = at.named_child(0)?;
    }
    Some(at)
}

fn operand(node: Node) -> Option<Node> {
    let mut c = node.walk();
    node.named_children(&mut c)
        .find(|k| !k.kind().contains("comment"))
}

fn plain(name: &str) -> ApexType {
    ApexType {
        name: name.to_string(),
        args: Vec::new(),
    }
}

fn list_of(of: ApexType) -> ApexType {
    ApexType {
        name: "List".to_string(),
        args: vec![of],
    }
}

fn is_expression(kind: &str) -> bool {
    matches!(
        kind,
        "assignment_expression"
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
            | "array_creation_expression"
            | "map_creation_expression"
            | "query_expression"
    )
}

/// The property names the file reads and assigns, in lower case, and what
/// its accessors belong to (`--dead-code` only). A property with an
/// annotation (`@AuraEnabled`) is read by what the annotation is for.
pub(super) fn property_uses(tree: &Tree, source: &[u8]) -> PropertyUses {
    let mut u = Uses {
        source,
        accessors: Vec::new(),
        read: BTreeSet::new(),
        written: BTreeSet::new(),
    };
    u.visit(tree.root_node());
    PropertyUses {
        accessors: u.accessors,
        read: u.read.into_iter().collect(),
        written: u.written.into_iter().collect(),
    }
}

struct Uses<'a> {
    source: &'a [u8],
    accessors: Vec<PropertyAccessor>,
    read: BTreeSet<String>,
    written: BTreeSet<String>,
}

impl Uses<'_> {
    fn lower(&self, n: Node) -> String {
        n.utf8_text(self.source).unwrap_or("").to_ascii_lowercase()
    }

    fn visit(&mut self, node: Node) {
        match node.kind() {
            "identifier" => {
                let name = self.lower(node);
                self.read.insert(name);
                return;
            }
            // A page built in code binds a property by its name.
            "string_literal" => {
                let text = self.lower(node);
                let name = text.trim_matches('\'');
                if !name.is_empty()
                    && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    self.read.insert(name.to_string());
                    self.written.insert(name.to_string());
                }
                return;
            }
            "assignment_expression" | "update_expression" => {
                let to = node
                    .child_by_field_name("left")
                    .or_else(|| node.child_by_field_name("operand"));
                if let Some(to) = to {
                    let named = to.child_by_field_name("field").unwrap_or(to);
                    let name = self.lower(named);
                    self.written.insert(name.clone());
                    let plain = node
                        .child_by_field_name("operator")
                        .is_some_and(|o| self.lower(o) == "=");
                    if plain {
                        if let Some(on) = to.child_by_field_name("object") {
                            self.visit(on);
                        } else if to.kind() != "identifier" {
                            self.visit(to);
                        }
                        if let Some(v) = node.child_by_field_name("right") {
                            self.visit(v);
                        }
                        return;
                    }
                }
            }
            // The declared name itself is no use of it.
            "variable_declarator" => {
                if let Some(v) = node.child_by_field_name("value") {
                    self.visit(v);
                }
                return;
            }
            "field_declaration" => self.property(node),
            _ => {}
        }
        let mut c = node.walk();
        for k in node.named_children(&mut c) {
            self.visit(k);
        }
    }

    fn property(&mut self, node: Node) {
        let Some(name) = node
            .child_by_field_name("declarator")
            .and_then(|d| d.child_by_field_name("name"))
        else {
            return;
        };
        let name = self.lower(name);
        let mut c = node.walk();
        let list = node
            .named_children(&mut c)
            .find(|k| k.kind() == "accessor_list");
        let Some(list) = list else { return };
        let mut c = list.walk();
        for a in list.named_children(&mut c) {
            let (Some(kind), Some(_)) = (
                a.child_by_field_name("accessor"),
                a.child_by_field_name("body"),
            ) else {
                continue;
            };
            let runs_on = if self.lower(kind) == "get" {
                AccessorUse::Read
            } else {
                AccessorUse::Write
            };
            self.accessors.push(PropertyAccessor {
                start_byte: a.start_byte() as u32,
                property: name.clone(),
                runs_on,
            });
        }
        let mut c = node.walk();
        let modifiers = node
            .named_children(&mut c)
            .find(|k| k.kind() == "modifiers");
        let served = super::java::has_modifier(node, "webservice")
            || modifiers.is_some_and(|m| {
                let mut c = m.walk();
                m.named_children(&mut c).any(|k| k.kind() == "annotation")
            });
        if served {
            self.read.insert(name.clone());
            self.written.insert(name);
        }
    }
}
