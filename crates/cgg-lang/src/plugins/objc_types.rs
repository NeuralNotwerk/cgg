//! The members, methods and messages of an Objective-C file, with the types
//! its declarations write, for `cgg_resolve::objc_calls`.

use std::collections::HashMap;

use cgg_core::objc::{ObjcExpr, ObjcFacts, ObjcMember, ObjcMethod, ObjcSend, ObjcType};
use tree_sitter::{Node, Tree};

use super::objc_regions::Regions;

/// A receiver nested deeper than this is not read.
const MAX_CHAIN: usize = 32;

pub(super) fn collect(tree: &Tree, source: &[u8], regions: &Regions) -> ObjcFacts {
    let mut w = Walker {
        source,
        regions,
        out: ObjcFacts::default(),
        owner: String::new(),
        protocol: false,
        class_side: false,
        in_method: false,
        scopes: vec![HashMap::new()],
    };
    w.walk(tree.root_node());
    let mut globals: Vec<(String, ObjcType)> =
        w.scopes.swap_remove(0).into_iter().collect();
    globals.sort_by(|a, b| a.0.cmp(&b.0));
    w.out.globals = globals;
    // A class whose body the grammar could not read.
    for r in regions.list.iter().filter(|r| r.main) {
        if !w.out.implemented.iter().any(|(n, _)| *n == r.name) {
            w.out.implemented.push((r.name.clone(), String::new()));
        }
    }
    w.out
}

/// What an Objective-C header read as C or C++ declares: a header that is
/// not Objective-C alone (`#ifdef __OBJC__`, C++ beside an `@interface`).
pub(super) fn collect_header(source: &[u8]) -> ObjcFacts {
    let mut parser = tree_sitter::Parser::new();
    if parser
        .set_language(&tree_sitter_objc::LANGUAGE.into())
        .is_err()
    {
        return ObjcFacts::default();
    }
    let blanked = super::objc::blank_macros_before_items(source);
    let Some(tree) = parser.parse(blanked.as_deref().unwrap_or(source), None) else {
        return ObjcFacts::default();
    };
    let mut facts = collect(&tree, source, &Regions::read(source));
    facts.sends.clear();
    facts
}

struct Walker<'a> {
    source: &'a [u8],
    regions: &'a Regions,
    out: ObjcFacts,
    /// The class or protocol being read.
    owner: String,
    protocol: bool,
    class_side: bool,
    in_method: bool,
    /// The declared types of the names in scope, the file's own first.
    scopes: Vec<HashMap<String, ObjcType>>,
}

impl Walker<'_> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn children(&mut self, node: Node) {
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                self.walk(c.node());
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn scoped(&mut self, node: Node) {
        self.scopes.push(HashMap::new());
        self.children(node);
        self.scopes.pop();
    }

    fn declare(&mut self, name: String, ty: ObjcType) {
        if !name.is_empty()
            && let Some(s) = self.scopes.last_mut()
        {
            s.insert(name, ty);
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "class_interface" | "class_implementation" | "protocol_declaration" => {
                self.container(node);
            }
            "method_definition" | "method_declaration" => self.method(node),
            "function_definition" => {
                let owner = std::mem::take(&mut self.owner);
                let in_method = std::mem::replace(&mut self.in_method, false);
                self.scoped(node);
                self.owner = owner;
                self.in_method = in_method;
            }
            "compound_statement" | "block_literal" | "catch_clause" => self.scoped(node),
            "for_statement" => {
                self.scopes.push(HashMap::new());
                // `for (Store *s in stores)`.
                if let Some(ty) = node.child_by_field_name("type") {
                    let ty = self.type_of(ty);
                    let mut c = node.walk();
                    let named = node
                        .children(&mut c)
                        .take_while(|k| k.kind() != "in")
                        .filter(|k| k.kind().ends_with("declarator") || is_name(*k))
                        .last();
                    if let Some(d) = named {
                        self.declare(self.declared_name(d), ty);
                    }
                }
                self.children(node);
                self.scopes.pop();
            }
            "declaration" | "parameter_declaration" => self.declaration(node),
            "property_declaration" => self.property(node),
            "instance_variables" => self.members(node),
            "property_implementation" => {
                // `@synthesize a = _a, b;`
                let mut c = node.walk();
                let mut last = String::new();
                let mut assigned = false;
                let owner = self.owner.clone();
                for k in node.children(&mut c) {
                    match k.kind() {
                        "@dynamic" => return,
                        "=" => assigned = true,
                        "," => assigned = false,
                        "identifier" if assigned => {
                            let ivar = self.text(k).to_string();
                            self.out.synthesized.push((
                                owner.clone(),
                                ivar,
                                last.clone(),
                            ));
                        }
                        "identifier" => last = self.text(k).to_string(),
                        _ => {}
                    }
                }
            }
            "type_definition" => {
                let mut c = node.walk();
                let names: Vec<String> = node
                    .children_by_field_name("declarator", &mut c)
                    .map(|d| self.declared_name(d))
                    .filter(|n| !n.is_empty())
                    .collect();
                self.out.aliases.extend(names);
            }
            "preproc_def" => {
                if let Some(n) = node.child_by_field_name("name") {
                    let n = self.text(n).to_string();
                    self.out.aliases.push(n);
                }
            }
            "selector_expression" => {
                let selector: String = self
                    .text(node)
                    .trim_start_matches("@selector")
                    .chars()
                    .filter(|c| !matches!(c, '(' | ')') && !c.is_whitespace())
                    .collect();
                self.out
                    .selectors
                    .push((node.start_byte() as u32, selector));
            }
            "message_expression" => {
                let receiver = node
                    .child_by_field_name("receiver")
                    .map_or(ObjcExpr::Unknown, |r| self.expr(r, 0));
                self.out.sends.push(ObjcSend {
                    site_line: node.start_position().row as u32 + 1,
                    site_byte: node.start_byte() as u32,
                    selector: self.message_selector(node),
                    receiver,
                    class: self.owner.clone(),
                    class_side: self.class_side,
                });
                self.children(node);
            }
            _ => self.children(node),
        }
    }

    fn container(&mut self, node: Node) {
        let mut c = node.walk();
        let kids: Vec<Node> = node.children(&mut c).collect();
        let name = kids
            .iter()
            .find(|k| k.kind() == "identifier")
            .map(|k| self.text(*k).to_string())
            .unwrap_or_default();
        let category = kids.iter().any(|k| k.kind() == "(");
        if node.kind() == "class_implementation" && !category && !name.is_empty() {
            let superclass = node
                .child_by_field_name("superclass")
                .map(|s| self.text(s).to_string())
                .unwrap_or_default();
            self.out.implemented.push((name.clone(), superclass));
        }
        // `@interface Box<ObjectType> : NSObject`: names of types.
        if node.kind() == "class_interface" {
            let superclass = kids.iter().position(|k| k.kind() == ":" || k.kind() == "(");
            for (i, k) in kids.iter().enumerate() {
                if k.kind() == "parameterized_arguments"
                    && superclass.is_some_and(|s| i < s)
                {
                    let params = self
                        .text(*k)
                        .trim_matches(['<', '>'])
                        .split(',')
                        .filter_map(|p| p.split(':').next())
                        .filter_map(|p| p.split_whitespace().last())
                        .map(str::to_string)
                        .collect::<Vec<_>>();
                    self.out.aliases.extend(params);
                }
            }
        }
        let owner = std::mem::replace(&mut self.owner, name);
        let protocol =
            std::mem::replace(&mut self.protocol, node.kind() == "protocol_declaration");
        self.children(node);
        self.owner = owner;
        self.protocol = protocol;
    }

    fn method(&mut self, node: Node) {
        if self.owner.is_empty()
            && let Some(r) = self.regions.at(node.start_byte())
        {
            self.owner = r.name.clone();
            let was = std::mem::replace(&mut self.protocol, r.protocol);
            self.method(node);
            self.protocol = was;
            self.owner.clear();
            return;
        }
        let mut c = node.walk();
        let kids: Vec<Node> = node.children(&mut c).collect();
        let class_side = kids.first().is_some_and(|k| k.kind() == "+");
        let returns = kids
            .iter()
            .find(|k| k.kind() == "method_type")
            .map_or(ObjcType::Unknown, |t| self.type_of(*t));
        let (mut selector, mut word) = (String::new(), String::new());
        let mut params = Vec::new();
        for k in &kids {
            match k.kind() {
                "identifier" if word.is_empty() => word = self.text(*k).to_string(),
                "method_parameter" => {
                    selector.push_str(&word);
                    selector.push(':');
                    word.clear();
                    let mut pc = k.walk();
                    let parts: Vec<Node> = k.children(&mut pc).collect();
                    let ty = parts
                        .iter()
                        .find(|p| p.kind() == "method_type")
                        .map_or(ObjcType::Unknown, |t| self.type_of(*t));
                    if let Some(n) = parts.iter().rfind(|p| p.kind() == "identifier") {
                        params.push((self.text(*n).to_string(), ty));
                    }
                }
                _ => {}
            }
        }
        if selector.is_empty() {
            selector = word;
        }
        if !selector.is_empty() && !self.owner.is_empty() {
            self.out.methods.push(ObjcMethod {
                owner: self.owner.clone(),
                protocol: self.protocol,
                class_side,
                selector,
                returns,
                start_byte: node.start_byte() as u32,
            });
        }
        let was = std::mem::replace(&mut self.class_side, class_side);
        let in_method = std::mem::replace(&mut self.in_method, true);
        self.scopes.push(params.into_iter().collect());
        self.children(node);
        self.scopes.pop();
        self.class_side = was;
        self.in_method = in_method;
    }

    /// Whether a colon is half of an Objective-C++ `::`, which the grammar
    /// reads as a keyword's colon and a stray one.
    fn in_scope_operator(&self, colon: Node) -> bool {
        self.source[colon.end_byte()..].starts_with(b":")
            || self.source[..colon.start_byte()].ends_with(b":")
    }

    fn message_selector(&self, node: Node) -> String {
        let (mut out, mut word) = (String::new(), "");
        let mut c = node.walk();
        if !c.goto_first_child() {
            return out;
        }
        loop {
            let n = c.node();
            if c.field_name() == Some("method") {
                word = self.text(n);
            } else if n.kind() == ":" && !self.in_scope_operator(n) {
                out.push_str(word);
                out.push(':');
                word = "";
            }
            if !c.goto_next_sibling() {
                break;
            }
        }
        if out.is_empty() {
            out.push_str(word);
        }
        out
    }

    fn declaration(&mut self, node: Node) {
        // The initializers are read before their names are in scope.
        self.children(node);
        let Some(ty) = node.child_by_field_name("type") else {
            return;
        };
        // `SOME_MACRO` above `@class Store;` reads as a variable `Store`.
        let mut c = node.walk();
        if node
            .children(&mut c)
            .any(|k| k.is_error() && self.text(k).starts_with('@'))
        {
            return;
        }
        let base = self.type_of(ty);
        let mut c = node.walk();
        let declared: Vec<Node> =
            node.children_by_field_name("declarator", &mut c).collect();
        for d in declared {
            // `Store *make(void)`, `Store *(^make)(void)`, `Store *xs[2]`.
            let ty = if plain_declarator(d) {
                base.clone()
            } else {
                ObjcType::Unknown
            };
            self.declare(self.declared_name(d), ty);
        }
    }

    /// `(type, declared names)` of each `struct_declaration` below `node`.
    fn fields(&self, node: Node, out: &mut Vec<(ObjcType, Vec<String>)>) {
        let mut c = node.walk();
        for k in node.children(&mut c) {
            if k.kind() != "struct_declaration" {
                if k.kind() == "instance_variable" || k.kind().starts_with("preproc_") {
                    self.fields(k, out);
                }
                continue;
            }
            let ty = self.type_of(k);
            let mut kc = k.walk();
            for d in k.children(&mut kc) {
                if d.kind() != "struct_declarator" {
                    continue;
                }
                let inner = d.named_child(0).unwrap_or(d);
                let ty = if plain_declarator(inner) {
                    ty.clone()
                } else {
                    ObjcType::Unknown
                };
                out.push((ty, vec![self.declared_name(d)]));
            }
        }
    }

    fn members(&mut self, node: Node) {
        let mut found = Vec::new();
        self.fields(node, &mut found);
        self.push_members(found, None);
    }

    fn property(&mut self, node: Node) {
        let mut c = node.walk();
        let attributes = node
            .children(&mut c)
            .find(|k| k.kind() == "property_attributes_declaration")
            .map(|a| self.text(a).trim_matches(['(', ')']).to_string())
            .unwrap_or_default();
        let mut found = Vec::new();
        self.fields(node, &mut found);
        self.push_members(found, Some(&attributes));
    }

    fn push_members(
        &mut self,
        found: Vec<(ObjcType, Vec<String>)>,
        attributes: Option<&str>,
    ) {
        if self.owner.is_empty() {
            return;
        }
        let list = || attributes.unwrap_or("").split(',').map(str::trim);
        let getter = list()
            .find_map(|a| a.strip_prefix("getter"))
            .map(|g| g.trim_start_matches([' ', '=']).to_string())
            .unwrap_or_default();
        for (ty, names) in found {
            for name in names.into_iter().filter(|n| !n.is_empty()) {
                self.out.members.push(ObjcMember {
                    owner: self.owner.clone(),
                    name,
                    ty: ty.clone(),
                    property: attributes.is_some(),
                    class_side: list().any(|a| a == "class"),
                    getter: getter.clone(),
                });
            }
        }
    }

    /// The name a declarator declares.
    fn declared_name(&self, d: Node) -> String {
        let mut n = d;
        loop {
            if is_name(n) {
                return self.text(n).to_string();
            }
            let next = n.child_by_field_name("declarator").or_else(|| {
                let mut c = n.walk();
                n.named_children(&mut c)
                    .find(|k| k.kind().ends_with("declarator") || is_name(*k))
            });
            match next {
                Some(k) => n = k,
                None => return String::new(),
            }
        }
    }

    /// The type a node writes: a type specifier, or what holds one (a
    /// `method_type`, a `type_descriptor`, a `struct_declaration`).
    fn type_of(&self, node: Node) -> ObjcType {
        match node.kind() {
            "type_identifier" => match self.text(node) {
                "instancetype" => ObjcType::Instance,
                "id" | "Class" | "__auto_type" => ObjcType::Unknown,
                n => ObjcType::Named(n.to_string()),
            },
            "generic_specifier" => {
                let mut c = node.walk();
                let mut kids = node.named_children(&mut c);
                let head = kids.next().map_or(ObjcType::Unknown, |n| self.type_of(n));
                // `NSObject<P> *` adopts `P`; `NSArray<Store *> *` holds.
                let args: Vec<String> = kids
                    .map(|k| self.text(k).trim().to_string())
                    .filter(|a| a.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
                    .collect();
                match head {
                    ObjcType::Named(n) if !args.is_empty() => ObjcType::Adopts(n, args),
                    t => t,
                }
            }
            "typeof_specifier" => {
                let t = self.text(node);
                let of = t
                    .split_once('(')
                    .map_or("", |(_, r)| r.trim_end().trim_end_matches(')'))
                    .trim_start_matches(['&', '*', ' '])
                    .trim();
                if of == "self" {
                    return ObjcType::SelfType;
                }
                self.local(of).cloned().unwrap_or_default()
            }
            "typedefed_specifier" => {
                let mut c = node.walk();
                let protocols = node
                    .named_children(&mut c)
                    .find(|k| k.kind() == "protocol_reference_list")
                    .map(|l| self.protocols(l))
                    .unwrap_or_default();
                let head = self.text(node);
                if head.starts_with("instancetype") {
                    ObjcType::Instance
                } else if protocols.is_empty() || !head.starts_with("id") {
                    ObjcType::Unknown
                } else {
                    ObjcType::Adopts(String::new(), protocols)
                }
            }
            "method_type" => node
                .named_child(0)
                .map_or(ObjcType::Unknown, |n| self.type_of(n)),
            "type_name" | "type_descriptor" | "struct_declaration" => {
                let mut c = node.walk();
                let kids: Vec<Node> = node
                    .named_children(&mut c)
                    .take_while(|k| !k.kind().ends_with("declarator"))
                    .collect();
                // `Store *(^)(int)`: a block, not a `Store`.
                if node.kind() != "struct_declaration" && self.text(node).contains('^') {
                    return ObjcType::Unknown;
                }
                // `(nonnull Store *)`: the type is the last name.
                let Some(ty) = kids.iter().rfind(|k| {
                    matches!(
                        k.kind(),
                        "type_identifier"
                            | "generic_specifier"
                            | "typedefed_specifier"
                            | "typeof_specifier"
                    )
                }) else {
                    return ObjcType::Unknown;
                };
                let read = self.type_of(*ty);
                let adopted = kids
                    .iter()
                    .find(|k| k.kind() == "protocol_reference_list")
                    .map(|l| self.protocols(*l));
                match (read, adopted) {
                    (ObjcType::Named(n), Some(p)) => ObjcType::Adopts(n, p),
                    (t, _) => t,
                }
            }
            _ => ObjcType::Unknown,
        }
    }

    fn protocols(&self, list: Node) -> Vec<String> {
        let mut c = list.walk();
        list.named_children(&mut c)
            .map(|p| self.text(p).to_string())
            .collect()
    }

    fn local(&self, name: &str) -> Option<&ObjcType> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    fn expr(&self, node: Node, depth: usize) -> ObjcExpr {
        if depth > MAX_CHAIN {
            return ObjcExpr::Unknown;
        }
        match node.kind() {
            "identifier" => {
                let t = self.text(node);
                if let Some(ty) = self.local(t) {
                    return ObjcExpr::Typed(ty.clone());
                }
                match t {
                    "self" if self.in_method => ObjcExpr::SelfObject,
                    "super" if self.in_method => ObjcExpr::Super,
                    _ => ObjcExpr::Name(t.to_string()),
                }
            }
            // `[Box<Store *> new]`.
            "generic_specifier" => match self.type_of(node) {
                ObjcType::Named(n) | ObjcType::Adopts(n, _) => ObjcExpr::Name(n),
                _ => ObjcExpr::Unknown,
            },
            "parenthesized_expression" => node
                .named_child(0)
                .map_or(ObjcExpr::Unknown, |n| self.expr(n, depth + 1)),
            "cast_expression" => node
                .child_by_field_name("type")
                .map_or(ObjcExpr::Unknown, |t| ObjcExpr::Typed(self.type_of(t))),
            "message_expression" => {
                node.child_by_field_name("receiver")
                    .map_or(ObjcExpr::Unknown, |r| {
                        ObjcExpr::Send(
                            Box::new(self.expr(r, depth + 1)),
                            self.message_selector(node),
                        )
                    })
            }
            "field_expression" => {
                let (Some(a), Some(f)) = (
                    node.child_by_field_name("argument"),
                    node.child_by_field_name("field"),
                ) else {
                    return ObjcExpr::Unknown;
                };
                let arrow = node
                    .child_by_field_name("operator")
                    .is_some_and(|o| self.text(o) == "->");
                match self.expr(a, depth + 1) {
                    // `self->_store`: the instance variable.
                    ObjcExpr::SelfObject if arrow => {
                        ObjcExpr::Name(self.text(f).to_string())
                    }
                    _ if arrow => ObjcExpr::Unknown,
                    a => ObjcExpr::Dot(Box::new(a), self.text(f).to_string()),
                }
            }
            _ => ObjcExpr::Unknown,
        }
    }
}

fn is_name(n: Node) -> bool {
    matches!(
        n.kind(),
        "identifier" | "field_identifier" | "type_identifier"
    )
}

/// `x`, `*x`, `*x = …`: a declarator that adds nothing but a pointer.
fn plain_declarator(d: Node) -> bool {
    match d.kind() {
        "identifier" | "field_identifier" => true,
        "pointer_declarator" | "init_declarator" => d
            .child_by_field_name("declarator")
            .is_some_and(plain_declarator),
        _ => false,
    }
}
