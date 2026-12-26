//! What a Fortran file declares ([`cgg_core::FortranFacts`]), recorded as
//! the plugin walks the tree: its scopes, the names in them, its derived
//! types, and every place a name may stand for a procedure.

use cgg_core::{
    FortranArg, FortranBinding, FortranEntity, FortranFacts, FortranIndex, FortranScope,
    FortranScopeKind, FortranSeg, FortranSite, FortranSiteKind, FortranType,
    FortranTypeRef, FortranUse, FortranValue, FortranVar,
};
use tree_sitter::Node;

pub(super) struct Names<'a> {
    source: &'a [u8],
    pub(super) facts: FortranFacts,
    pub(super) cur: u32,
    /// Inside a derived type's definition.
    in_type: bool,
    /// Record names written as values, which only `--reference-edges` and
    /// `--dead-code` read ([`crate::ExtractCtx::reference_sites`]).
    values: bool,
    /// The left side of the assignment being read, by node id.
    stored: usize,
}

fn children<'t>(n: Node<'t>) -> Vec<Node<'t>> {
    let mut c = n.walk();
    n.named_children(&mut c).collect()
}

fn child_of_kind<'t>(n: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(n).into_iter().find(|k| k.kind() == kind)
}

/// The operator as generic interfaces spell it: `.eq.` is `==`.
fn operator_name(op: &str) -> String {
    let op = op.trim().to_ascii_lowercase();
    match op.as_str() {
        ".eq." => "==",
        ".ne." => "/=",
        ".lt." => "<",
        ".le." => "<=",
        ".gt." => ">",
        ".ge." => ">=",
        o => o,
    }
    .to_string()
}

/// `operator(+)` or `assignment(=)`, without the blanks it may be written
/// with.
fn generic_name(text: &str) -> String {
    let t: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    match t
        .strip_prefix("operator(")
        .and_then(|o| o.strip_suffix(')'))
    {
        Some(op) => format!("operator({})", operator_name(op)),
        None => t,
    }
}

impl<'a> Names<'a> {
    pub(super) fn new(source: &'a [u8], values: bool) -> Self {
        Names {
            source,
            facts: FortranFacts {
                scopes: vec![FortranScope::default()],
                ..Default::default()
            },
            cur: 0,
            in_type: false,
            values,
            stored: 0,
        }
    }

    fn text(&self, n: Node) -> String {
        n.utf8_text(self.source)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase()
    }

    fn scope(&mut self) -> &mut FortranScope {
        &mut self.facts.scopes[self.cur as usize]
    }

    fn add(&mut self, scope: u32, name: String, what: FortranEntity) {
        if name.is_empty() {
            return;
        }
        let slot = self.facts.scopes[scope as usize]
            .names
            .entry(name)
            .or_default();
        if !slot.contains(&what) {
            slot.push(what);
        }
    }

    /// Opens a scope of `node` in the current one, and returns the current
    /// one, to be handed to [`Self::leave`].
    fn enter(&mut self, mut scope: FortranScope, node: Node) -> u32 {
        scope.parent = self.cur;
        scope.broken = node.has_error();
        self.facts.scopes.push(scope);
        std::mem::replace(&mut self.cur, self.facts.scopes.len() as u32 - 1)
    }

    pub(super) fn leave(&mut self, outer: u32) {
        self.cur = outer;
    }

    pub(super) fn enter_module(&mut self, node: Node, name: &str) -> u32 {
        self.enter(
            FortranScope {
                kind: FortranScopeKind::Module,
                name: name.to_ascii_lowercase(),
                ..Default::default()
            },
            node,
        )
    }

    /// Back to the file's scope, after a module that is no node of the tree.
    pub(super) fn leave_module(&mut self) {
        self.cur = 0;
    }

    pub(super) fn enter_submodule(&mut self, node: Node) -> u32 {
        let statement = child_of_kind(node, "submodule_statement");
        let name = statement
            .and_then(|s| child_of_kind(s, "name"))
            .map_or(String::new(), |n| self.text(n));
        // `submodule (m) s` or `submodule (m:parent) s`.
        let ancestor = statement
            .and_then(|s| s.utf8_text(self.source).ok())
            .and_then(|t| t.split_once('('))
            .and_then(|(_, t)| t.split_once(')'))
            .map(|(inside, _)| {
                let mut parts = inside.split(':').map(|p| p.trim().to_ascii_lowercase());
                (parts.next().unwrap_or_default(), parts.next())
            });
        self.enter(
            FortranScope {
                kind: FortranScopeKind::Submodule,
                name,
                ancestor,
                ..Default::default()
            },
            node,
        )
    }

    /// The scope of a program unit, a procedure or an interface body, and
    /// its name in the scope around it.
    pub(super) fn enter_procedure(&mut self, node: Node) -> u32 {
        let outer = self.cur;
        let header_kind = match node.kind() {
            "subroutine" => "subroutine_statement",
            "function" => "function_statement",
            "module_procedure" => "module_procedure_statement",
            _ => "program_statement",
        };
        let header = child_of_kind(node, header_kind);
        let name = header
            .and_then(|h| child_of_kind(h, "name"))
            .map_or(String::new(), |n| self.text(n));
        // The interface around it, if any, and the generic name that gives.
        let interface = node.parent().and_then(|p| {
            std::iter::successors(Some(p), |n| n.parent())
                .take_while(|n| {
                    !matches!(
                        n.kind(),
                        "function" | "subroutine" | "program" | "module" | "submodule"
                    )
                })
                .find(|n| n.kind() == "interface")
        });
        let is_function = node.kind() == "function";
        let mut scope = FortranScope {
            kind: match (node.kind(), interface) {
                (_, Some(_)) => FortranScopeKind::InterfaceBody,
                ("module_procedure", _) => FortranScopeKind::ModuleProcedure,
                ("program", _) => FortranScopeKind::Program,
                _ => FortranScopeKind::Procedure,
            },
            name: name.clone(),
            def: Some(node.start_byte() as u32),
            is_function,
            ..Default::default()
        };
        let mut own: Vec<(String, FortranVar)> = Vec::new();
        if let Some(h) = header {
            scope.open_dummies = h.has_error();
            for k in children(h) {
                match k.kind() {
                    "procedure_qualifier" => match self.text(k).as_str() {
                        "module" => scope.separate = true,
                        "elemental" => scope.elemental = true,
                        _ => {}
                    },
                    "parameters" => {
                        for p in children(k) {
                            if p.kind() == "identifier" {
                                let p = self.text(p);
                                own.push((
                                    p.clone(),
                                    FortranVar {
                                        rank: Some(0),
                                        data: true,
                                        ..Default::default()
                                    },
                                ));
                                scope.dummies.push(p);
                            } else {
                                scope.open_dummies = true;
                            }
                        }
                    }
                    "function_result" => {
                        if let Some(r) = child_of_kind(k, "identifier") {
                            scope.result = self.text(r);
                        }
                    }
                    _ => {}
                }
            }
            if is_function {
                if scope.result.is_empty() {
                    scope.result = name.clone();
                }
                own.push((
                    scope.result.clone(),
                    FortranVar {
                        ty: h.child_by_field_name("type").and_then(|t| self.type_ref(t)),
                        rank: Some(0),
                        data: true,
                        ..Default::default()
                    },
                ));
            }
        }
        let kind = scope.kind;
        let generic = interface
            .and_then(|i| child_of_kind(i, "interface_statement"))
            .and_then(|s| self.interface_name(s));
        if generic.is_some()
            && let Some(n) = header.and_then(|h| child_of_kind(h, "name"))
        {
            // Read as the interface's: the body is a definition of its own.
            self.named(n, interface.unwrap_or(node));
        }
        self.enter(scope, node);
        let me = self.cur;
        for (n, v) in own {
            self.add(me, n, FortranEntity::Var(v));
        }
        match kind {
            FortranScopeKind::Program => {}
            FortranScopeKind::InterfaceBody => {
                if let Some(g) = generic {
                    self.add_generic(outer, g, vec![name.clone()]);
                }
                self.add(outer, name, FortranEntity::Interface(me));
            }
            _ => self.add(outer, name, FortranEntity::Procedure(me)),
        }
        outer
    }

    /// The generic name an `interface` statement gives.
    fn interface_name(&self, statement: Node) -> Option<String> {
        children(statement)
            .into_iter()
            .find_map(|k| match k.kind() {
                "name" | "operator" | "assignment" | "defined_io_procedure" => {
                    Some(generic_name(k.utf8_text(self.source).ok()?))
                }
                _ => None,
            })
    }

    fn add_generic(&mut self, scope: u32, name: String, of: Vec<String>) {
        let slot = self.facts.scopes[scope as usize]
            .names
            .entry(name)
            .or_default();
        for e in slot.iter_mut() {
            if let FortranEntity::Generic(names) = e {
                names.extend(of);
                return;
            }
        }
        slot.push(FortranEntity::Generic(of));
    }

    /// `interface g`, with the procedures it names.
    pub(super) fn interface(&mut self, node: Node) {
        let Some(name) = child_of_kind(node, "interface_statement")
            .and_then(|s| self.interface_name(s))
        else {
            return;
        };
        self.add_generic(self.cur, name.clone(), Vec::new());
        let mut stack = children(node);
        while let Some(k) = stack.pop() {
            match k.kind() {
                "procedure_statement" => {
                    for m in children(k) {
                        if m.kind() == "method_name" {
                            let of = self.text(m);
                            self.add_generic(self.cur, name.clone(), vec![of]);
                            self.named(m, m);
                        }
                    }
                }
                "function" | "subroutine" => {}
                _ => stack.extend(children(k)),
            }
        }
    }

    /// A procedure a declaration names.
    fn named(&mut self, name: Node, at: Node) {
        if !self.values {
            return;
        }
        let path = vec![FortranSeg {
            name: self.text(name),
            ..Default::default()
        }];
        self.site(FortranSiteKind::Named, at, path, Vec::new());
    }

    fn site(
        &mut self,
        kind: FortranSiteKind,
        node: Node,
        path: Vec<FortranSeg>,
        args: Vec<FortranArg>,
    ) {
        self.facts.sites.push(FortranSite {
            kind,
            scope: self.cur,
            byte: node.start_byte() as u32,
            line: node.start_position().row as u32 + 1,
            path,
            args,
        });
    }

    /// A construct with names of its own, if `node` opens one.
    pub(super) fn enter_block(&mut self, node: Node) -> Option<u32> {
        let scope = FortranScope {
            kind: FortranScopeKind::Block,
            ..Default::default()
        };
        match node.kind() {
            "block_construct" => Some(self.enter(scope, node)),
            "associate_statement" => {
                let list = child_of_kind(node, "association_list");
                let names: Vec<(String, Vec<FortranSeg>)> = list
                    .map(children)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|a| {
                        let name = self.text(a.child_by_field_name("name")?);
                        let of = a
                            .child_by_field_name("selector")
                            .and_then(|s| self.designator(s))
                            .unwrap_or_default();
                        Some((name, of))
                    })
                    .collect();
                let outer = self.enter(scope, node);
                for (n, stands_for) in names {
                    self.declare(n, stands_for, None);
                }
                Some(outer)
            }
            // A guard of `select type (x)` or `select type (y => x%z)`.
            "type_statement" => {
                let selector = std::iter::successors(node.parent(), |n| n.parent())
                    .take(4)
                    .find(|n| n.kind() == "select_type_statement")
                    .and_then(|s| child_of_kind(s, "selector"))
                    .and_then(|s| s.named_child(0))?;
                let (name, of) = if selector.kind() == "pointer_association_statement" {
                    let of = selector.named_child(1);
                    (selector.named_child(0)?, of)
                } else {
                    (selector, Some(selector))
                };
                if name.kind() != "identifier" {
                    return None;
                }
                let name = self.text(name);
                let of = of.and_then(|s| self.designator(s)).unwrap_or_default();
                let class = node
                    .utf8_text(self.source)
                    .unwrap_or("")
                    .trim_start()
                    .get(..5)
                    .is_some_and(|w| w.eq_ignore_ascii_case("class"));
                let ty = node.child_by_field_name("type").and_then(|t| {
                    if t.kind() == "identifier" {
                        Some(FortranTypeRef {
                            base: "type".into(),
                            name: self.text(t),
                            class,
                        })
                    } else {
                        self.type_ref(t)
                    }
                });
                let outer = self.enter(scope, node);
                self.declare(name, of, ty);
                Some(outer)
            }
            _ => None,
        }
    }

    fn declare(
        &mut self,
        name: String,
        stands_for: Vec<FortranSeg>,
        ty: Option<FortranTypeRef>,
    ) {
        self.add(
            self.cur,
            name,
            FortranEntity::Var(FortranVar {
                ty,
                data: true,
                stands_for,
                ..Default::default()
            }),
        );
    }

    pub(super) fn use_statement(&mut self, node: Node) {
        let mut u = FortranUse {
            // `use, intrinsic :: m`.
            intrinsic: self.text(node).split_once("::").is_some_and(|(head, _)| {
                head.split(',').skip(1).any(|w| w.trim() == "intrinsic")
            }),
            ..Default::default()
        };
        fn rename(names: &Names, item: Node) -> Option<(String, String)> {
            Some((
                names.text(child_of_kind(item, "local_name")?),
                names.text(child_of_kind(item, "identifier")?),
            ))
        }
        for k in children(node) {
            match k.kind() {
                "module_name" | "name" => u.module = self.text(k),
                "use_alias" => u.renames.extend(rename(self, k)),
                "included_items" => {
                    let only = u.only.get_or_insert_with(Vec::new);
                    for item in children(k) {
                        match item.kind() {
                            "use_alias" => u.renames.extend(rename(self, item)),
                            "identifier"
                            | "operator"
                            | "assignment"
                            | "defined_io_procedure" => only.push(generic_name(
                                item.utf8_text(self.source).unwrap_or(""),
                            )),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if !u.module.is_empty() {
            self.scope().uses.push(u);
        }
    }

    pub(super) fn access(&mut self, node: Node) {
        if self.in_type {
            return;
        }
        let names: Vec<String> = children(node)
            .into_iter()
            .filter(|k| !k.kind().contains("comment"))
            .map(|k| generic_name(k.utf8_text(self.source).unwrap_or("")))
            .collect();
        let public = node.kind() == "public_statement";
        let scope = self.scope();
        match (public, names.is_empty()) {
            (true, _) => scope.public_names.extend(names),
            (false, true) => scope.private = true,
            (false, false) => scope.private_names.extend(names),
        }
    }

    pub(super) fn implicit(&mut self) {
        self.scope().implicit = true;
    }

    pub(super) fn includes(&mut self) {
        self.scope().includes = true;
    }

    /// The type a declaration writes.
    fn type_ref(&self, t: Node) -> Option<FortranTypeRef> {
        match t.kind() {
            "intrinsic_type" => {
                let text = self.text(t);
                let word: String = text
                    .chars()
                    .take_while(|c| c.is_ascii_alphabetic())
                    .collect();
                Some(FortranTypeRef {
                    base: if word.starts_with("double") {
                        if text.ends_with("complex") {
                            "complex"
                        } else {
                            "real"
                        }
                        .to_string()
                    } else {
                        word
                    },
                    ..Default::default()
                })
            }
            "derived_type" => {
                let class = self.text(t).starts_with("class");
                match t.child_by_field_name("name") {
                    // `type(integer)`.
                    Some(n)
                        if matches!(
                            self.text(n).as_str(),
                            "integer" | "real" | "logical" | "complex" | "character"
                        ) =>
                    {
                        Some(FortranTypeRef {
                            base: self.text(n),
                            ..Default::default()
                        })
                    }
                    Some(n) => Some(FortranTypeRef {
                        base: "type".into(),
                        name: self.text(n),
                        class,
                    }),
                    None if child_of_kind(t, "unlimited_polymorphic").is_some() => {
                        Some(FortranTypeRef {
                            base: "*".into(),
                            class,
                            ..Default::default()
                        })
                    }
                    None => {
                        child_of_kind(t, "intrinsic_type").and_then(|i| self.type_ref(i))
                    }
                }
            }
            _ => None,
        }
    }

    /// How many dimensions a `size` or a `dimension(…)` gives.
    fn rank_of(&self, size: Node) -> Option<u8> {
        if size.has_error() {
            return None;
        }
        let mut c = size.walk();
        let commas = size.children(&mut c).filter(|k| k.kind() == ",").count();
        // `dimension(..)`.
        if size.utf8_text(self.source).unwrap_or("").contains("..") {
            return None;
        }
        u8::try_from(commas + 1).ok()
    }

    /// The names of a type declaration, `external`, `dimension`, … .
    pub(super) fn variables(&mut self, node: Node) {
        if self.in_type {
            return;
        }
        let attributes = || {
            let ty = node.child_by_field_name("type");
            children(node)
                .into_iter()
                .chain(ty.into_iter().flat_map(children))
        };
        let access = attributes()
            .filter(|a| matches!(a.kind(), "type_qualifier" | "procedure_attribute"))
            .map(|a| self.text(a))
            .find(|a| a == "public" || a == "private");
        for (name, var, external) in self.declared(node) {
            if let Some(a) = &access {
                self.publish(&name, a);
            }
            self.add_variable(name, var, external);
        }
    }

    fn add_variable(&mut self, name: String, var: FortranVar, external: bool) {
        let scope = &mut self.facts.scopes[self.cur as usize];
        let slot = scope.names.entry(name).or_default();
        for e in slot.iter_mut() {
            match e {
                FortranEntity::Var(v) => {
                    // `external f` for a dummy argument leaves it one.
                    if external && !v.data {
                        *e = FortranEntity::External;
                        return;
                    }
                    if var.ty.is_some() {
                        v.ty = var.ty;
                    }
                    if var.rank != Some(0) {
                        v.rank = var.rank;
                    }
                    v.data |= var.data;
                    v.optional |= var.optional;
                    return;
                }
                // `external f` and `real f`, in either order.
                FortranEntity::External if !var.data => return,
                _ => {}
            }
        }
        slot.push(if external {
            FortranEntity::External
        } else {
            FortranEntity::Var(var)
        });
    }

    /// Each name a declaration declares, and whether it says that the name
    /// is an external procedure.
    fn declared(&self, node: Node) -> Vec<(String, FortranVar, bool)> {
        let mut base = FortranVar {
            rank: Some(0),
            ..Default::default()
        };
        let mut external = false;
        let ty = node.child_by_field_name("type");
        if let Some(t) = ty {
            base.ty = self.type_ref(t);
            if t.kind() == "procedure" {
                external = true;
                for a in children(t) {
                    if a.kind() == "procedure_attribute" {
                        match self.text(a).as_str() {
                            "pointer" => (external, base.data) = (false, true),
                            "optional" => base.optional = true,
                            _ => {}
                        }
                    }
                }
            }
        }
        let mut parameter = false;
        for q in children(node) {
            if q.kind() != "type_qualifier" {
                continue;
            }
            let text = self.text(q);
            match text.split('(').next().unwrap_or("").trim() {
                "dimension" => {
                    base.data = true;
                    base.rank = child_of_kind(q, "argument_list")
                        .or_else(|| child_of_kind(q, "size"))
                        .and_then(|a| self.rank_of(a));
                    if ty.is_none() && children(q).is_empty() {
                        // `dimension a(10)`: each name says.
                        base.rank = Some(0);
                    }
                }
                "allocatable" | "pointer" | "target" => base.data = true,
                "optional" => base.optional = true,
                "external" => external = true,
                // `intrinsic sin`: no name of the tree's.
                "intrinsic" => return Vec::new(),
                "parameter" => parameter = true,
                "intent" | "value" => base.data = true,
                _ => {}
            }
        }
        base.data |= parameter;
        let mut out = Vec::new();
        // A macro among the attributes (`real ALLOCABLE_, dimension(n) :: a, b`)
        // is an error before the names. With no comma before the macro the
        // `::` is part of the error, and what stands before it are attributes
        // the grammar took for names.
        let mut names_from = node.start_byte();
        for e in children(node) {
            match e.kind() {
                "::" => break,
                "ERROR" => {}
                _ => continue,
            }
            let text = self.text(e);
            let first = text.split_once("::").map(|(_, first)| first.trim());
            if first.is_some() {
                names_from = e.start_byte();
                for a in children(node) {
                    if a.start_byte() < names_from
                        && a.kind() == "sized_declarator"
                        && self.text(a).starts_with("dimension")
                    {
                        base.data = true;
                        base.rank =
                            child_of_kind(a, "size").and_then(|z| self.rank_of(z));
                    }
                }
            }
            if base.rank == Some(0) {
                // The macro may be what gives the dimensions.
                base.rank = None;
            }
            let Some(first) = first else { continue };
            let end = first
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(first.len());
            if end > 0 {
                let mut var = base.clone();
                if first[end..].trim_start().starts_with('(') {
                    (var.data, var.rank) = (true, None);
                }
                out.push((first[..end].to_string(), var, external));
            }
            break;
        }
        let mut c = node.walk();
        for d in node.children_by_field_name("declarator", &mut c) {
            if d.start_byte() < names_from {
                continue;
            }
            let mut var = base.clone();
            let mut d = d;
            while matches!(d.kind(), "init_declarator" | "pointer_init_declarator") {
                var.data = true;
                match d.child_by_field_name("left") {
                    Some(l) => d = l,
                    None => break,
                }
            }
            let name = match d.kind() {
                "sized_declarator" => {
                    if let Some(size) = child_of_kind(d, "size") {
                        var.data = true;
                        var.rank = self.rank_of(size);
                    }
                    d.named_child(0).filter(|n| n.kind() == "identifier")
                }
                "coarray_declarator" => {
                    var.data = true;
                    var.rank = None;
                    d.named_child(0).filter(|n| n.kind() == "identifier")
                }
                "identifier" => Some(d),
                _ => None,
            };
            if let Some(n) = name {
                out.push((self.text(n), var, external));
            }
        }
        out
    }

    pub(super) fn common(&mut self, node: Node) {
        for g in children(node) {
            if g.kind() != "variable_group" {
                continue;
            }
            for v in children(g) {
                let (name, rank) = match v.kind() {
                    "identifier" => (v, Some(0)),
                    "sized_declarator" => match v.named_child(0) {
                        Some(n) => {
                            (n, child_of_kind(v, "size").and_then(|s| self.rank_of(s)))
                        }
                        None => continue,
                    },
                    _ => continue,
                };
                let name = self.text(name);
                let var = FortranVar {
                    rank,
                    data: true,
                    ..Default::default()
                };
                self.add_variable(name, var, false);
            }
        }
    }

    pub(super) fn entry(&mut self, node: Node) {
        let Some(name) = node.child_by_field_name("name").map(|n| self.text(n)) else {
            return;
        };
        for p in node
            .child_by_field_name("parameters")
            .map(children)
            .unwrap_or_default()
        {
            if p.kind() == "identifier" {
                let var = FortranVar {
                    rank: Some(0),
                    data: true,
                    ..Default::default()
                };
                let p = self.text(p);
                self.add_variable(p, var, false);
            }
        }
        let (me, outer) = (self.cur, self.scope().parent);
        if self.scope().kind == FortranScopeKind::Procedure {
            self.add(outer, name, FortranEntity::Entry(me));
        }
    }

    /// `real, public :: x` and `type, private :: t`.
    fn publish(&mut self, name: &str, access: &str) {
        let scope = self.scope();
        let list = match access {
            "public" => &mut scope.public_names,
            _ => &mut scope.private_names,
        };
        list.push(name.to_string());
    }

    /// Records the derived type `node` defines. Its children are then read
    /// with [`Self::in_type`] set.
    pub(super) fn derived_type(&mut self, node: Node) {
        let Some(statement) = child_of_kind(node, "derived_type_statement") else {
            return;
        };
        let Some(name) = child_of_kind(statement, "type_name").map(|n| self.text(n))
        else {
            return;
        };
        let mut ty = FortranType {
            name: name.clone(),
            scope: self.cur,
            extends: child_of_kind(statement, "base_type_specifier")
                .and_then(|b| b.named_child(0))
                .map(|b| self.text(b)),
            ..Default::default()
        };
        let mut stack = children(node);
        stack.reverse();
        while let Some(k) = stack.pop() {
            match k.kind() {
                "variable_declaration" => {
                    let pointer_to_procedure = k
                        .child_by_field_name("type")
                        .is_some_and(|t| t.kind() == "procedure");
                    for (n, mut v, _) in self.declared(k) {
                        v.data = true;
                        if pointer_to_procedure {
                            v.ty = None;
                        }
                        ty.components.insert(n, v);
                    }
                }
                "procedure_statement" => self.binding(k, &mut ty),
                "generic_statement" => {
                    for l in children(k) {
                        if l.kind() != "binding_list" {
                            continue;
                        }
                        let mut names = children(l).into_iter();
                        let Some(g) = names.next() else { continue };
                        let g = generic_name(g.utf8_text(self.source).unwrap_or(""));
                        let of = names
                            .filter(|n| n.kind() == "method_name")
                            .map(|n| self.text(n))
                            .collect::<Vec<_>>();
                        ty.generics.entry(g).or_default().extend(of);
                    }
                }
                "final_statement" => {
                    for m in children(k) {
                        if m.kind() == "method_name" {
                            self.named(m, m);
                        }
                    }
                }
                _ => {
                    let mut inner = children(k);
                    inner.reverse();
                    stack.extend(inner);
                }
            }
        }
        self.facts.types.push(ty);
        let index = self.facts.types.len() as u32 - 1;
        if let Some(a) =
            child_of_kind(statement, "access_specifier").map(|a| self.text(a))
        {
            self.publish(&name, &a);
        }
        self.add(self.cur, name, FortranEntity::Type(index));
    }

    /// `procedure[(iface)][, attrs] :: a, b => c`.
    fn binding(&mut self, node: Node, ty: &mut FortranType) {
        let mut base = FortranBinding::default();
        let mut interface = None;
        for k in children(node) {
            match k.kind() {
                "procedure_interface" => interface = Some(k),
                "procedure_attribute" => {
                    let text = self.text(k);
                    match text.split('(').next().unwrap_or("").trim() {
                        "deferred" => base.deferred = true,
                        "nopass" => base.nopass = true,
                        "pass" => {
                            base.pass =
                                child_of_kind(k, "identifier").map(|i| self.text(i))
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        for d in children(node) {
            let (name, target) = match d.kind() {
                "method_name" => (d, d),
                "binding" => match (d.named_child(0), child_of_kind(d, "method_name")) {
                    (Some(n), Some(t)) => (n, t),
                    _ => continue,
                },
                _ => continue,
            };
            let target = match (base.deferred, interface) {
                (true, Some(i)) => i,
                _ => target,
            };
            let binding = FortranBinding {
                target: self.text(target),
                ..base.clone()
            };
            let name = self.text(name);
            ty.bindings.insert(name, binding);
            if !base.deferred {
                self.named(target, target);
            }
        }
    }

    pub(super) fn set_in_type(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.in_type, on)
    }

    /// `a%b(i)%c`, or `None` for anything else.
    fn designator(&self, n: Node) -> Option<Vec<FortranSeg>> {
        match n.kind() {
            "identifier" => Some(vec![FortranSeg {
                name: self.text(n),
                ..Default::default()
            }]),
            "call_expression" => {
                let mut path = self.designator(n.named_child(0)?)?;
                let last = path.last_mut()?;
                last.index = match (last.index, child_of_kind(n, "argument_list")) {
                    (FortranIndex::None, Some(a)) => self.subscripts(a),
                    _ => FortranIndex::Other,
                };
                Some(path)
            }
            "derived_type_member_expression" => {
                let mut path = self.designator(n.named_child(0)?)?;
                path.push(FortranSeg {
                    name: self.text(child_of_kind(n, "type_member")?),
                    ..Default::default()
                });
                Some(path)
            }
            _ => None,
        }
    }

    /// A subscript counts as a scalar if it is a literal, or a name a scope
    /// around declares without dimensions.
    fn subscripts(&self, args: Node) -> FortranIndex {
        let mut ranges = 0;
        for a in children(args) {
            if a.kind() == "extent_specifier" {
                ranges += 1;
            } else if !self.is_scalar(a, 0) {
                return FortranIndex::Other;
            }
        }
        match ranges {
            0 => FortranIndex::Scalars,
            n => FortranIndex::Section(n),
        }
    }

    fn is_scalar(&self, n: Node, depth: u8) -> bool {
        match n.kind() {
            "number_literal" => true,
            "identifier" => self.rank_here(&self.text(n)) == Some(0),
            "math_expression" | "parenthesized_expression" | "unary_expression"
                if depth < 4 =>
            {
                children(n)
                    .into_iter()
                    .all(|k| self.is_scalar(k, depth + 1))
            }
            _ => false,
        }
    }

    /// The rank of the variable `name` as the scopes read so far say.
    fn rank_here(&self, name: &str) -> Option<u8> {
        self.here(name)?.rank
    }

    fn here(&self, name: &str) -> Option<&FortranVar> {
        let mut at = self.cur;
        loop {
            let s = &self.facts.scopes[at as usize];
            if let Some(found) = s.names.get(name) {
                return found.iter().find_map(|e| match e {
                    FortranEntity::Var(v) => Some(v),
                    _ => None,
                });
            }
            if at == 0 {
                return None;
            }
            at = s.parent;
        }
    }

    fn value(&self, n: Node) -> FortranValue {
        self.value_in(n, 0)
    }

    fn value_in(&self, n: Node, depth: u8) -> FortranValue {
        if depth > 12 {
            return FortranValue::Unknown;
        }
        let literal = |t: &str| FortranValue::Literal(t.to_string());
        match n.kind() {
            "number_literal" => {
                let t = self.text(n);
                let digits = t.split('_').next().unwrap_or("");
                literal(if digits.contains(['.', 'e', 'd']) {
                    "real"
                } else {
                    "integer"
                })
            }
            "string_literal" => literal("character"),
            "boolean_literal" => literal("logical"),
            "complex_literal" => literal("complex"),
            "relational_expression"
            | "logical_expression"
            | "math_expression"
            | "unary_expression"
            | "concatenation_expression" => self.operation(n, depth),
            "parenthesized_expression" => n
                .named_child(0)
                .map_or(FortranValue::Unknown, |k| self.value_in(k, depth + 1)),
            "array_literal" => match n.named_child(0) {
                // `[character(len=8) :: "a", "b"]` names its type first.
                Some(first)
                    if !matches!(first.kind(), "intrinsic_type" | "derived_type") =>
                {
                    FortranValue::Array(Box::new(self.value_in(first, depth + 1)))
                }
                _ => FortranValue::Unknown,
            },
            "call_expression" => match self.intrinsic(n, depth) {
                Some(v) => v,
                None => self.named_value(n),
            },
            _ => self.named_value(n),
        }
    }

    fn named_value(&self, n: Node) -> FortranValue {
        self.designator(n)
            .map_or(FortranValue::Unknown, FortranValue::Name)
    }

    fn operation(&self, n: Node, depth: u8) -> FortranValue {
        let operator = match n.child_by_field_name("operator") {
            Some(o) if o.kind() != "user_defined_operator" => {
                operator_name(o.utf8_text(self.source).unwrap_or(""))
            }
            _ => return FortranValue::Unknown,
        };
        let operands = ["left", "right", "argument"]
            .into_iter()
            .filter_map(|f| n.child_by_field_name(f))
            .map(|k| self.value_in(k, depth + 1))
            .collect();
        FortranValue::Operation(format!("operator({operator})"), operands)
    }

    /// `real(k)`, `sum(z, mask=l)`; `None` for any other name, and for a
    /// section of an array called like an intrinsic.
    fn intrinsic(&self, n: Node, depth: u8) -> Option<FortranValue> {
        let name = n.named_child(0).filter(|k| k.kind() == "identifier")?;
        cgg_core::fortran::intrinsic_result(&self.text(name))?;
        let mut args = Vec::new();
        for a in children(child_of_kind(n, "argument_list")?) {
            match a.kind() {
                "extent_specifier" | "assumed_shape" => return None,
                "keyword_argument" => args.push(FortranArg {
                    keyword: a.child_by_field_name("name").map(|k| self.text(k)),
                    value: a
                        .child_by_field_name("value")
                        .map_or(FortranValue::Unknown, |v| self.value_in(v, depth + 1)),
                }),
                k if k.contains("comment") => {}
                _ => args.push(FortranArg {
                    keyword: None,
                    value: self.value_in(a, depth + 1),
                }),
            }
        }
        Some(FortranValue::Intrinsic(self.designator(n)?, args))
    }

    /// The actual arguments, or `None` when a range among them shows that
    /// the list selects a section (`s(1:3)`).
    fn arguments(&mut self, list: Option<Node>) -> Option<Vec<FortranArg>> {
        let mut out = Vec::new();
        for a in list.map(children).unwrap_or_default() {
            if a.kind().contains("comment") {
                continue;
            }
            if matches!(a.kind(), "extent_specifier" | "assumed_shape") {
                return None;
            }
            let (keyword, value) = if a.kind() == "keyword_argument" {
                (
                    a.child_by_field_name("name").map(|n| self.text(n)),
                    a.child_by_field_name("value"),
                )
            } else {
                (None, Some(a))
            };
            if let Some(v) = value.filter(|v| {
                matches!(v.kind(), "identifier" | "derived_type_member_expression")
            }) {
                self.value_site(v);
            }
            out.push(FortranArg {
                keyword,
                value: value.map_or(FortranValue::Unknown, |v| self.value(v)),
            });
        }
        Some(out)
    }

    fn value_site(&mut self, v: Node) {
        if !self.values || v.kind() != "identifier" {
            return;
        }
        let name = self.text(v);
        // A variable of the scopes around is no procedure's name.
        if self.here(&name).is_some() {
            return;
        }
        let path = vec![FortranSeg {
            name,
            ..Default::default()
        }];
        self.site(FortranSiteKind::Value, v, path, Vec::new());
    }

    /// A call statement or `name(…)`. False when it is certainly no call: a
    /// section or substring (`s(1:3)`), an element stored to (`a(i) = 1`).
    pub(super) fn call(&mut self, node: Node) -> bool {
        let Some(args) = self.arguments(child_of_kind(node, "argument_list")) else {
            return false;
        };
        let Some(path) = node.named_child(0).and_then(|n| self.designator(n)) else {
            return true;
        };
        let kind = if node.kind() == "subroutine_call" {
            FortranSiteKind::Call
        } else {
            // `a(i) = 1` stores an element.
            if self.stored == node.id() {
                if let [one] = path.as_slice() {
                    let name = one.name.clone();
                    self.scope().elements.push(name);
                }
                return false;
            }
            FortranSiteKind::Reference
        };
        self.site(kind, node, path, args);
        true
    }

    /// `p => f`: `f` is a value.
    pub(super) fn pointer_assignment(&mut self, node: Node) {
        let count = node.named_child_count();
        if !self.values || count < 2 {
            return;
        }
        let target = node.named_child(count as u32 - 1);
        if let Some(t) = target.filter(|t| {
            // `associate (p => f)` is an association, read with its block.
            t.kind() == "identifier"
                && node.parent().is_none_or(|p| p.kind() != "selector")
        }) {
            self.value_site(t);
        }
    }

    /// An operator or an assignment a generic interface may define. One of
    /// the language's own is recorded where an operand is declared, in this
    /// file, with a derived type.
    pub(super) fn operator(&mut self, node: Node) {
        let assignment = node.kind() == "assignment_statement";
        let (left, right) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right")
                .or_else(|| node.child_by_field_name("argument")),
        );
        if assignment {
            self.stored = left.map_or(0, |l| l.id());
        }
        let defined = node
            .child_by_field_name("operator")
            .is_some_and(|o| o.kind() == "user_defined_operator");
        if !defined {
            let derived = |n: Option<Node>| {
                n.is_some_and(|n| {
                    let head = std::iter::successors(Some(n), |k| k.named_child(0))
                        .take(8)
                        .find(|k| k.kind() == "identifier");
                    head.is_some_and(|h| {
                        self.here(&self.text(h)).is_some_and(|v| {
                            v.ty.as_ref().is_some_and(|t| t.base == "type")
                                || !v.stands_for.is_empty()
                        })
                    })
                })
            };
            if !(derived(left) || !assignment && derived(right)) {
                return;
            }
        }
        let written = if assignment {
            "=".to_string()
        } else {
            let mut c = node.walk();
            let op = node.child_by_field_name("operator").or_else(|| {
                node.children(&mut c)
                    .find(|k| !k.is_named() && !matches!(k.kind(), "(" | ")" | "&"))
            });
            match op {
                Some(o) => operator_name(o.utf8_text(self.source).unwrap_or("")),
                None => return,
            }
        };
        let args = [left, right]
            .into_iter()
            .flatten()
            .map(|n| FortranArg {
                keyword: None,
                value: self.value(n),
            })
            .collect();
        let name = if assignment {
            "assignment(=)".to_string()
        } else {
            format!("operator({written})")
        };
        let path = vec![FortranSeg {
            name,
            ..Default::default()
        }];
        // Two operators of one expression start at one byte; the operand
        // on the right tells them apart.
        let at = if assignment {
            node
        } else {
            right.unwrap_or(node)
        };
        self.site(FortranSiteKind::Operator, at, path, args);
    }
}
