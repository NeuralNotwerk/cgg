//! VHDL plugin — design units, processes, subprograms and what they
//! instantiate and call.
//!
//! Definitions are named by the region they are declared in: an entity
//! `top`, its architecture `top.rtl`, a process `top.rtl.p1` (an unlabelled
//! one `top.rtl.process_at_<line>`), a subprogram `top.rtl.inc`,
//! `my_pkg.tick` or, in a protected type, `my_pkg.t_queue.push`.
//!
//! Sites are component, entity and configuration instantiations, procedure
//! calls, and every `name(…)` that may be a function call: the grammar
//! cannot tell one from an array element, so those are recorded
//! `paren_less` (a site that binds nothing is no call) and
//! `cgg_resolve::vhdl` keeps the ones that name a function of the tree.
//! A name alone (`zero`) may be a call too; those are most often signals
//! and constants, so they are no sites but [`VhdlFacts::bare`]. What the
//! linker needs to know of the declarations and of the arguments' types
//! is in [`cgg_core::VhdlFacts`].

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, VhdlAlias, VhdlArg,
    VhdlBare, VhdlCall, VhdlExpr, VhdlFacts, VhdlObject, VhdlParam, VhdlPart, VhdlSite,
    VhdlSubprogram, VhdlText, VhdlType, VhdlTypeDef, VhdlUse, ids::FileId,
};
use rustc_hash::{FxHashMap, FxHashSet};
use std::path::Path;
use tree_sitter::{Node, Tree};

#[derive(Debug)]
pub struct VhdlPlugin;

impl LanguagePlugin for VhdlPlugin {
    fn id(&self) -> &'static str {
        "vhdl"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".vhd", ".vhdl"]
    }
    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_vhdl::LANGUAGE.into()
    }

    fn extract(
        &self,
        _ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "vhdl");
        let mut w = VhdlWalker {
            source,
            facts: &mut facts,
            unit: VhdlFacts::default(),
            scope: Vec::new(),
            region: String::new(),
            declared: FxHashMap::default(),
            block: 0,
            choice: false,
            package_declaration: false,
            package_body: false,
            context: String::new(),
            unclaimed: (0, 0),
        };
        w.walk(tree.root_node());
        facts.vhdl = Some(Box::new(w.unit));
        facts
    }
}

struct VhdlWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    unit: VhdlFacts,
    /// The regions around the node, outermost first, as written.
    scope: Vec<String>,
    /// The same, joined and in lower case.
    region: String,
    /// The objects and types each region has declared so far.
    declared: FxHashMap<String, FxHashSet<String>>,
    /// The innermost block, generate statement or loop: see
    /// [`VhdlFacts::blocks`].
    block: u32,
    /// In a choice or a sensitivity list, where no function is called.
    choice: bool,
    /// In a package declaration, not a body.
    package_declaration: bool,
    package_body: bool,
    /// The context declaration being walked.
    context: String,
    /// The first use clause and context reference whose design unit is
    /// still to come.
    unclaimed: (usize, usize),
}

/// How a `name` node is used where it stands.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Use {
    /// In an expression: `f(x)` may be a call.
    Value,
    /// An assignment target, a formal, a type: only what its indices and
    /// arguments hold can be a call.
    Other,
}

/// Procedures the standard packages declare. The other names the grammar
/// knows (`log`) are functions of theirs, which no statement calls.
const STANDARD_PROCEDURES: &[&str] = &[
    "binary_read",
    "binary_write",
    "bread",
    "break_number",
    "bwrite",
    "deallocate",
    "dir_close",
    "dir_open",
    "file_close",
    "file_open",
    "file_rewind",
    "file_seek",
    "file_truncate",
    "finish",
    "flush",
    "hex_read",
    "hex_write",
    "hread",
    "hwrite",
    "octal_read",
    "octal_write",
    "oread",
    "owrite",
    "read",
    "readline",
    "sread",
    "stop",
    "string_read",
    "string_write",
    "swrite",
    "tee",
    "uniform",
    "write",
    "writeline",
];

/// How deep an argument is read for its type.
const MAX_EXPR_DEPTH: usize = 12;

/// How many elements of an aggregate are read.
const MAX_ELEMENTS: usize = 16;

/// The class of the characters of a string literal.
fn text_class(chars: impl Iterator<Item = char>) -> VhdlText {
    chars
        .map(|c| match c {
            '0' | '1' => VhdlText::Bits,
            'U' | 'X' | 'Z' | 'W' | 'L' | 'H' | '-' => VhdlText::Logic,
            _ => VhdlText::Any,
        })
        .max()
        .unwrap_or(VhdlText::Bits)
}

/// The nodes that declare a named object, with the names in an
/// `identifier_list`.
const OBJECT_DECLARATIONS: &[&str] = &[
    "signal_declaration",
    "constant_declaration",
    "variable_declaration",
    "file_declaration",
];

impl<'a> VhdlWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
    }

    fn lower(&self, n: Node) -> String {
        self.text(n).trim().to_ascii_lowercase()
    }

    fn enter(&mut self, name: String) {
        if !self.region.is_empty() {
            self.region.push('.');
        }
        self.region.push_str(&name.to_ascii_lowercase());
        self.scope.push(name);
    }

    fn leave(&mut self) {
        if let Some(name) = self.scope.pop() {
            let left = self.region.len() - name.len();
            self.region.truncate(left.saturating_sub(1));
        }
    }

    /// Whether an object or a type declared above is what `name` means
    /// here.
    fn hidden(&self, name: &str) -> bool {
        std::iter::successors(Some(self.region.as_str()), |r| {
            r.rsplit_once('.').map(|(p, _)| p)
        })
        .any(|r| self.declared.get(r).is_some_and(|d| d.contains(name)))
    }

    /// Walk the children of a block, a generate statement, a loop or a
    /// subprogram.
    fn block(&mut self, node: Node) {
        let around = self.block;
        self.unit
            .blocks
            .push((node.start_byte() as u32, node.end_byte() as u32));
        self.block = self.unit.blocks.len() as u32;
        self.walk_children(node);
        self.block = around;
    }

    fn qn(&self, simple: &str) -> String {
        if self.scope.is_empty() {
            simple.into()
        } else {
            format!("{}.{simple}", self.scope.join("."))
        }
    }

    fn child_kind<'n>(&self, node: Node<'n>, kind: &str) -> Option<Node<'n>> {
        let mut c = node.walk();
        node.children(&mut c).find(|c| c.kind() == kind)
    }

    /// The segments of a `name` before any index, argument list or
    /// attribute, as written: `work.my_pkg.tick`.
    fn path(&self, name: Node) -> Vec<String> {
        let mut out = Vec::new();
        let mut c = name.walk();
        for n in name.named_children(&mut c) {
            match n.kind() {
                "selection" => {
                    if let Some(id) = n.named_child(0) {
                        out.push(self.text(id).to_string());
                    }
                }
                "parenthesis_group" | "attribute" | "signature" => break,
                _ => out.push(self.text(n).to_string()),
            }
        }
        out
    }

    /// The last segment of the name, in lower case.
    fn last(&self, name: Node) -> String {
        self.path(name)
            .pop()
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default()
    }

    /// The context clauses above a design unit are those of `scope`.
    fn claim(&mut self, scope: &str) {
        let (uses, contexts) = self.unclaimed;
        let above = self.unit.uses[uses..].iter_mut();
        for u in above.chain(&mut self.unit.contexts[contexts..]) {
            if u.scope.is_empty() {
                u.scope = scope.to_string();
            }
        }
        self.unclaimed = (self.unit.uses.len(), self.unit.contexts.len());
    }

    /// The same for a unit that is no region and calls nothing.
    fn claim_unnamed(&mut self) {
        if self.region.is_empty() {
            self.unclaimed = (self.unit.uses.len(), self.unit.contexts.len());
        }
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "entity_declaration" => {
                if let Some(name) = self.field_text(node, "entity") {
                    self.define(node, &name, DefVariant::FreeFunction, "entity");
                    if !self.has_ports(node)
                        && let Some(d) = self.facts.definitions.last_mut()
                    {
                        d.attributes.push(cgg_core::HDL_TESTBENCH_ATTR.into());
                    }
                    self.inside(name, node);
                    return;
                }
            }
            "architecture_definition" => {
                let entity = node
                    .child_by_field_name("entity")
                    .and_then(|n| self.path(n).pop());
                if let (Some(name), Some(entity)) =
                    (self.field_text(node, "architecture"), entity)
                {
                    self.enter(entity);
                    self.define(
                        node,
                        &name,
                        DefVariant::FreeFunction,
                        cgg_core::VHDL_ARCHITECTURE_ATTR,
                    );
                    self.inside(name, node);
                    self.leave();
                    return;
                }
            }
            "package_declaration" | "package_definition" => {
                if let Some(name) = self.field_text(node, "package") {
                    let package = name.to_ascii_lowercase();
                    if node.kind() == "package_declaration" && !node.has_error() {
                        // What its body adds is private, also when it
                        // declares no subprogram at all.
                        self.unit.exports.push((package.clone(), String::new()));
                    }
                    self.unit.package_spans.push((
                        node.start_byte() as u32,
                        node.end_byte() as u32,
                        package.clone(),
                    ));
                    self.unit.packages.push(package);
                    let around = (self.package_declaration, self.package_body);
                    self.package_declaration = node.kind() == "package_declaration";
                    self.package_body = !self.package_declaration;
                    self.inside(name, node);
                    (self.package_declaration, self.package_body) = around;
                    return;
                }
            }
            "package_instantiation_declaration" | "interface_package_declaration" => {
                if let (Some(name), Some(of)) = (
                    self.field_text(node, "package"),
                    self.child_kind(node, "name"),
                ) {
                    let of = self.last(of);
                    self.unit.instances.push((name.to_ascii_lowercase(), of));
                }
                self.claim_unnamed();
                return;
            }
            "configuration_declaration" => {
                if let (Some(name), Some(of)) = (
                    self.field_text(node, "configuration").or_else(|| {
                        self.child_kind(node, "identifier")
                            .map(|n| self.text(n).to_string())
                    }),
                    node.child_by_field_name("entity")
                        .or_else(|| self.child_kind(node, "name")),
                ) {
                    let of = self.last(of);
                    self.unit
                        .configurations
                        .push((name.to_ascii_lowercase(), of));
                }
                self.bindings(node);
                self.claim_unnamed();
                return;
            }
            "configuration_specification" => {
                self.bindings(node);
                return;
            }
            "process_statement" => {
                let name = self.label(node).unwrap_or_else(|| {
                    format!("process_at_{}", node.start_position().row + 1)
                });
                self.define(
                    node,
                    &name,
                    DefVariant::FreeFunction,
                    cgg_core::VHDL_PROCESS_ATTR,
                );
                self.inside(name, node);
                return;
            }
            "subprogram_definition" => {
                if self.subprogram(node) {
                    return;
                }
                // The parameters of an operator are its own.
                if let Some(op) = self.operator(node) {
                    self.inside(op, node);
                    return;
                }
            }
            // A declaration without a body: what a package makes visible.
            "subprogram_declaration" => {
                if let Some((name, _)) = self.specification(node) {
                    let entry = (self.region.clone(), name.to_ascii_lowercase());
                    self.unit.exports.push(entry);
                }
                return;
            }
            // A subprogram the instance supplies.
            "interface_subprogram_declaration" => {
                let spec = self
                    .child_kind(node, "interface_function_specification")
                    .or_else(|| {
                        self.child_kind(node, "interface_procedure_specification")
                    });
                if let Some(name) = spec.and_then(|s| self.child_kind(s, "identifier")) {
                    let name = self.lower(name);
                    self.object(name, String::new(), None);
                }
                return;
            }
            "subprogram_instantiation_declaration" => {
                if let (Some(name), Some(target)) = (
                    self.child_kind(node, "identifier"),
                    self.child_kind(node, "name"),
                ) {
                    self.alias(name, target);
                }
                return;
            }
            "attribute_specification" => self.foreign(node),
            "block_statement"
            | "sequential_block_statement"
            | "for_generate_statement"
            | "generate_body"
            | "case_generate_body"
            | "loop_statement" => {
                self.block(node);
                return;
            }
            "parameter_specification" => {
                if let Some(id) = self.child_kind(node, "identifier") {
                    let mut over = node.named_child(1);
                    if let Some(r) = over.filter(|r| r.kind() == "simple_range") {
                        over = r.named_child(0);
                    }
                    let source = over.map(|n| self.expr(n, 0));
                    // The range is read before the parameter is declared.
                    self.walk_children(node);
                    let name = self.lower(id);
                    self.object(name, String::new(), source);
                }
                return;
            }
            // What a choice or a sensitivity list names is no function.
            "when_element" | "sensitivity_list" => {
                let around = std::mem::replace(&mut self.choice, true);
                self.walk_children(node);
                self.choice = around;
                return;
            }
            "element_association" => {
                let around = self.choice;
                let last = node.named_child_count().saturating_sub(1);
                let mut c = node.walk();
                for (i, n) in node.named_children(&mut c).enumerate() {
                    self.choice = around || i < last;
                    self.walk(n);
                }
                self.choice = around;
                return;
            }
            "select_target" => {
                let mut c = node.walk();
                for n in node.named_children(&mut c) {
                    match n.kind() {
                        "name" => self.name(n, Use::Other),
                        _ => self.walk(n),
                    }
                }
                return;
            }
            // Its ports are another entity's.
            "component_declaration" => return,
            "type_declaration" | "subtype_declaration" => {
                if let Some(name) = self.field_text(node, "type") {
                    self.object(name.to_ascii_lowercase(), String::new(), None);
                    let def = self.type_def(node);
                    self.unit.types.push(VhdlType {
                        region: self.region.clone(),
                        name: name.to_ascii_lowercase(),
                        def,
                    });
                    if self.child_kind(node, "protected_type_body").is_some() {
                        self.inside(name, node);
                        return;
                    }
                }
                // Its methods are reached through an object, not by name.
                if self
                    .child_kind(node, "protected_type_declaration")
                    .is_some()
                {
                    return;
                }
            }
            "alias_declaration" => {
                // One with a signature names a subprogram.
                let target = self.child_kind(node, "name");
                let subprogram =
                    target.is_some_and(|n| self.child_kind(n, "signature").is_some());
                if let Some(id) = self.child_kind(node, "identifier") {
                    match target {
                        Some(t) if subprogram => self.alias(id, t),
                        _ => {
                            let ty = self.subtype(node);
                            let source =
                                target.filter(|_| ty.is_empty()).map(|t| self.expr(t, 0));
                            let name = self.lower(id);
                            self.object(name, ty, source);
                        }
                    }
                }
                if let Some(n) = target {
                    self.name(n, Use::Other);
                }
                return;
            }
            "interface_type_declaration" => {
                if let Some(id) = self.child_kind(node, "identifier") {
                    let name = self.lower(id);
                    self.unit.types.push(VhdlType {
                        region: self.region.clone(),
                        name: name.clone(),
                        def: VhdlTypeDef::Open,
                    });
                    self.object(name, String::new(), None);
                }
                return;
            }
            k if OBJECT_DECLARATIONS.contains(&k)
                || k.starts_with("interface_") && k.ends_with("declaration") =>
            {
                self.objects(node);
            }
            "component_instantiation_statement" => {
                self.instantiation(node);
                for kind in ["generic_map_aspect", "port_map_aspect"] {
                    if let Some(map) = self.child_kind(node, kind) {
                        self.walk_children(map);
                    }
                }
                return;
            }
            "concurrent_procedure_call_statement" | "procedure_call_statement" => {
                if let Some(name) = self.child_kind(node, "name") {
                    self.procedure_call(node, name);
                }
                return;
            }
            "subtype_indication" => {
                if let Some(r) = self.child_kind(node, "resolution_indication") {
                    let ty = self.type_path(node);
                    self.resolution(r, &ty, 0);
                }
                let mut c = node.walk();
                for n in node.named_children(&mut c) {
                    if n.kind() == "name" {
                        self.name(n, Use::Other);
                    } else {
                        self.walk(n);
                    }
                }
                return;
            }
            // `formal => actual`, `target <= value`: the first name.
            k if k == "association_element" || k.contains("assignment") => {
                let mut c = node.walk();
                let kids: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|n| n.kind() != "label_declaration")
                    .collect();
                for (i, n) in kids.iter().enumerate() {
                    if i == 0 && kids.len() > 1 && n.kind() == "name" {
                        self.name(*n, Use::Other);
                    } else {
                        self.walk(*n);
                    }
                }
                return;
            }
            "name" => {
                self.name(node, Use::Value);
                return;
            }
            // A name of the standard packages outside any `name` node; the
            // tree may have a function of it (`ack`).
            "library_constant_character"
            | "library_constant_debug"
            | "library_constant_env"
            | "library_constant_standard"
                if !self.choice =>
            {
                let name = self.lower(node);
                if !self.hidden(&name) {
                    self.bare(node, vec![VhdlPart::Id(name)]);
                }
                return;
            }
            "library_clause" => {
                if let Some(list) = self.child_kind(node, "logical_name_list") {
                    let names: Vec<String> = self
                        .text(list)
                        .split(',')
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty())
                        .collect();
                    for nm in names {
                        self.import(node, "library", nm);
                    }
                }
                return;
            }
            "context_declaration" => {
                if let Some(id) = self.child_kind(node, "identifier") {
                    self.context = self.lower(id);
                    self.walk_children(node);
                    self.context.clear();
                }
                return;
            }
            "use_clause" | "context_reference" => {
                if let Some(list) = self.child_kind(node, "selected_name_list") {
                    let names: Vec<String> = self
                        .text(list)
                        .split(',')
                        .map(|s| s.split_whitespace().collect::<String>())
                        .filter(|s| !s.is_empty())
                        .collect();
                    for path in names {
                        self.visible(node.kind() == "use_clause", &path);
                        if node.kind() == "use_clause" {
                            self.import(node, "use", path);
                        }
                    }
                }
                return;
            }
            _ => {}
        }
        self.walk_children(node);
    }

    /// Whether an entity declares ports.
    fn has_ports(&self, entity: Node) -> bool {
        self.child_kind(entity, "entity_head")
            .is_some_and(|h| self.child_kind(h, "port_clause").is_some())
    }

    fn walk_children(&mut self, node: Node) {
        let value = !NAMES_NO_VALUE.contains(&node.kind());
        let mut c = node.walk();
        if c.goto_first_child() {
            loop {
                let n = c.node();
                if !value && n.kind() == "name" {
                    self.name(n, Use::Other);
                } else {
                    self.walk(n);
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
    }

    fn inside(&mut self, name: String, node: Node) {
        self.enter(name);
        if self.unclaimed != (self.unit.uses.len(), self.unit.contexts.len()) {
            let scope = self.region.clone();
            self.claim(&scope);
        }
        self.walk_children(node);
        self.leave();
    }

    fn field_text(&self, node: Node, field: &str) -> Option<String> {
        let t = self.text(node.child_by_field_name(field)?).trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn label(&self, node: Node) -> Option<String> {
        let l = self.child_kind(node, "label_declaration")?;
        let t = self.text(self.child_kind(l, "label")?).trim();
        (!t.is_empty()).then(|| t.to_string())
    }

    fn import(&mut self, node: Node, kind: &str, path: String) {
        self.facts.imports.push(ImportRecord {
            scope: None,
            kind: kind.into(),
            path,
            alias: String::new(),
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
        });
    }

    /// `use lib.pkg.all`, `use lib.pkg.name`, `context lib.ctx`.
    fn visible(&mut self, used: bool, path: &str) {
        let path = path.to_ascii_lowercase();
        let segs: Vec<&str> = path.split('.').collect();
        let clause = |library: &str, package: &str, name: &str| VhdlUse {
            context: self.context.clone(),
            scope: self.region.clone(),
            library: library.to_string(),
            package: package.to_string(),
            name: (name != "all").then(|| name.to_string()),
        };
        match segs.as_slice() {
            [library, name] if !used => {
                let c = clause(library, name, "all");
                self.unit.contexts.push(c);
            }
            [library, package, name] if used => {
                let u = clause(library, package, name);
                self.unit.uses.push(u);
            }
            // `use p.all;` of a package instantiated here.
            [package, name] if used => {
                let u = clause("work", package, name);
                self.unit.uses.push(u);
            }
            _ => {}
        }
    }

    fn object(&mut self, name: String, ty: String, source: Option<VhdlExpr>) {
        if let Some(d) = self.declared.get_mut(&self.region) {
            d.insert(name.clone());
        } else {
            let first = FxHashSet::from_iter([name.clone()]);
            self.declared.insert(self.region.clone(), first);
        }
        self.unit.objects.push(VhdlObject {
            region: self.region.clone(),
            name,
            ty,
            source: source.filter(|e| *e != VhdlExpr::Unknown).map(Box::new),
            inside: self.block,
            private: self.package_body,
        });
    }

    /// The names an object, port, generic or parameter declaration makes.
    fn objects(&mut self, node: Node) {
        let ty = self.subtype(node);
        let mut c = node.walk();
        let names: Vec<String> = node
            .named_children(&mut c)
            .flat_map(|n| match n.kind() {
                "identifier_list" => {
                    let mut c = n.walk();
                    n.named_children(&mut c).map(|i| self.lower(i)).collect()
                }
                "identifier" => vec![self.lower(n)],
                _ => Vec::new(),
            })
            .collect();
        for n in names {
            self.object(n, ty.clone(), None);
        }
    }

    /// The path of the type a declaration gives, empty when it gives none.
    fn subtype(&self, node: Node) -> String {
        self.child_kind(node, "subtype_indication")
            .or_else(|| {
                self.child_kind(node, "simple_mode_indication")
                    .and_then(|m| self.child_kind(m, "subtype_indication"))
            })
            .map(|s| self.type_path(s))
            .unwrap_or_default()
    }

    /// The path of the type a `subtype_indication` names.
    fn type_path(&self, node: Node) -> String {
        self.child_kind(node, "name")
            .map(|n| self.type_name(n))
            .unwrap_or_default()
    }

    /// The path of a type mark. `x'subtype` names no type.
    fn type_name(&self, name: Node) -> String {
        if self.child_kind(name, "attribute").is_some() {
            return String::new();
        }
        self.path(name).join(".").to_ascii_lowercase()
    }

    fn type_def(&self, node: Node) -> VhdlTypeDef {
        if node.kind() == "subtype_declaration" {
            return VhdlTypeDef::Subtype(self.subtype(node));
        }
        let mut c = node.walk();
        for n in node.named_children(&mut c) {
            match n.kind() {
                "array_type_definition" => {
                    let mut indices = Vec::new();
                    if let Some(l) =
                        self.child_kind(n, "array_index_incomplete_type_list")
                    {
                        let mut c = l.walk();
                        indices.extend(l.named_children(&mut c).map(|i| self.index(i)));
                    }
                    return VhdlTypeDef::Array(self.subtype(n), indices);
                }
                "record_type_definition" => {
                    let mut fields = Vec::new();
                    let mut c = n.walk();
                    for e in n
                        .named_children(&mut c)
                        .filter(|e| e.kind() == "element_declaration")
                    {
                        let ty = self.subtype(e);
                        if let Some(ids) = self.child_kind(e, "identifier_list") {
                            let mut c = ids.walk();
                            fields.extend(
                                ids.named_children(&mut c)
                                    .map(|i| (self.lower(i), ty.clone())),
                            );
                        }
                    }
                    return VhdlTypeDef::Record(fields);
                }
                "enumeration_type_definition" => {
                    let mut c = n.walk();
                    return VhdlTypeDef::Enum(
                        n.named_children(&mut c)
                            .filter(|l| l.kind() == "enumeration_literal")
                            .map(|l| {
                                let t = self.text(l).trim();
                                if t.starts_with('\'') {
                                    t.to_string()
                                } else {
                                    t.to_ascii_lowercase()
                                }
                            })
                            .collect(),
                    );
                }
                "range_constraint" => {
                    let bounds = self.child_kind(n, "simple_range").map(|r| {
                        let mut c = r.walk();
                        r.named_children(&mut c)
                            .map(|b| self.expr(b, 0))
                            .collect::<Vec<_>>()
                    });
                    let has = |l: VhdlExpr| {
                        bounds.iter().flatten().any(|b| match b {
                            VhdlExpr::Unary(_, x) => **x == l,
                            b => *b == l,
                        })
                    };
                    return if has(VhdlExpr::Real) {
                        VhdlTypeDef::Real
                    } else if has(VhdlExpr::Integer) {
                        VhdlTypeDef::Integer
                    } else {
                        VhdlTypeDef::Numeric
                    };
                }
                "physical_type_definition" => return VhdlTypeDef::Physical,
                "access_type_definition" => return VhdlTypeDef::Access(self.subtype(n)),
                "file_type_definition" => return VhdlTypeDef::File,
                "protected_type_declaration" | "protected_type_body" => {
                    return VhdlTypeDef::Protected;
                }
                _ => {}
            }
        }
        VhdlTypeDef::Open
    }

    /// The type of one array index, empty when unknown.
    fn index(&self, node: Node) -> String {
        if node.kind() == "index_subtype_definition" {
            return self.type_path(node);
        }
        let Some(first) = node.named_child(0) else {
            return String::new();
        };
        if first.kind() == "simple_range" {
            let mut c = first.walk();
            let integer = first
                .named_children(&mut c)
                .any(|b| self.expr(b, 0) == VhdlExpr::Integer);
            return if integer { "integer" } else { "" }.into();
        }
        match self.expr(first, 0) {
            VhdlExpr::Name(parts) => plain_path(&parts).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// `alias name is target [signature]`, or an instance of `target`.
    fn alias(&mut self, name: Node, target: Node) {
        let signature = self.child_kind(target, "signature").map(|s| {
            let mut c = s.walk();
            let mut types: Vec<String> = s
                .named_children(&mut c)
                .filter(|n| n.kind() == "name")
                .map(|n| self.type_name(n))
                .collect();
            let mut c = s.walk();
            let returns = s
                .children(&mut c)
                .any(|k| self.text(k).eq_ignore_ascii_case("return"))
                .then(|| types.pop())
                .flatten();
            (types, returns)
        });
        let name = self.lower(name);
        if self.package_declaration {
            let entry = (self.region.clone(), name.clone());
            self.unit.exports.push(entry);
        }
        self.unit.aliases.push(VhdlAlias {
            region: self.region.clone(),
            name,
            target: self.path(target).join(".").to_ascii_lowercase(),
            signature,
            inside: self.block,
        });
    }

    /// `attribute foreign of f : function is "VHPIDIRECT f";`.
    fn foreign(&mut self, node: Node) {
        let named = |k| self.child_kind(node, k);
        if named("library_attribute").is_none_or(|a| self.lower(a) != "foreign") {
            return;
        }
        let list = named("entity_specification")
            .and_then(|s| self.child_kind(s, "entity_name_list"));
        let value = named("conditional_expression")
            .and_then(|e| self.child_kind(e, "simple_expression"))
            .and_then(|e| e.named_child(0))
            .filter(|l| l.kind().starts_with("string_literal"));
        let (Some(list), Some(value)) = (list, value) else {
            return;
        };
        let value = self.text(value).trim_matches('"').to_string();
        let mut c = list.walk();
        let names: Vec<String> = list
            .named_children(&mut c)
            .filter_map(|d| self.child_kind(d, "identifier"))
            .map(|d| match self.lower(d) {
                // An architecture says it of itself.
                n if self.region.rsplit('.').next() == Some(&n) => self.region.clone(),
                n => format!("{}.{n}", self.region),
            })
            .collect();
        for n in names {
            self.unit.foreign.push((n, value.clone()));
        }
    }

    /// The function `node` (a resolution indication) resolves the values
    /// of `ty`, `levels` array levels down, with.
    fn resolution(&mut self, node: Node, ty: &str, levels: u32) {
        if let Some(inner) = self.child_kind(node, "resolution_indication") {
            self.resolution(inner, ty, levels + 1);
        } else if let Some(n) = self.child_kind(node, "name") {
            let name = self.parts(n, 0);
            self.unit.bare.push(VhdlBare {
                byte: n.start_byte() as u32,
                line: n.start_position().row as u32 + 1,
                name,
                resolves: Some((ty.to_string(), levels)),
            });
        }
    }

    /// What the type of an expression is read from.
    fn expr(&self, node: Node, depth: usize) -> VhdlExpr {
        if depth > MAX_EXPR_DEPTH {
            return VhdlExpr::Unknown;
        }
        match node.kind() {
            "decimal_integer" => VhdlExpr::Integer,
            "decimal_float" => VhdlExpr::Real,
            "based_literal" if self.text(node).contains('.') => VhdlExpr::Real,
            "based_literal" => VhdlExpr::Integer,
            "string_literal" | "string_literal_std_logic" => {
                let t = self.text(node);
                let t = t.get(1..t.len().saturating_sub(1)).unwrap_or("");
                VhdlExpr::Text(text_class(t.chars()))
            }
            "bit_string_literal" => {
                let value = self
                    .child_kind(node, "bit_string_value")
                    .map_or("", |v| self.text(v));
                let digits = value
                    .chars()
                    .all(|c| c.is_ascii_hexdigit() || "_\"".contains(c));
                VhdlExpr::Text(if digits {
                    VhdlText::Bits
                } else {
                    VhdlText::Logic
                })
            }
            "name" => {
                let t = self.text(node);
                let mut cs = t.chars();
                if let (Some('\''), Some(c), Some('\''), None) =
                    (cs.next(), cs.next(), cs.next(), cs.next())
                {
                    return VhdlExpr::Char(c);
                }
                match self.parts(node, depth) {
                    p if p.is_empty() => VhdlExpr::Unknown,
                    p => VhdlExpr::Name(p),
                }
            }
            "parenthesis_expression" => {
                let Some(list) = self.child_kind(node, "element_association_list") else {
                    return VhdlExpr::Unknown;
                };
                let items = self.operands(list);
                if let [one] = items.as_slice()
                    && let [e] = self.operands(*one).as_slice()
                {
                    return self.expr(*e, depth + 1);
                }
                // A long table says no more than its first rows.
                let read = items.iter().take(MAX_ELEMENTS).map(|i| {
                    let parts = self.operands(*i);
                    let choice = |c: &Node| match self.expr(*c, depth + 1) {
                        VhdlExpr::Name(p) => plain_path(&p).unwrap_or_default(),
                        _ => String::new(),
                    };
                    VhdlArg {
                        formal: match parts.as_slice() {
                            [_] => None,
                            [c, _] => Some(choice(c)),
                            _ => Some(String::new()),
                        },
                        value: parts
                            .last()
                            .map_or(VhdlExpr::Unknown, |v| self.expr(*v, depth + 1)),
                    }
                });
                VhdlExpr::Aggregate(read.collect())
            }
            k if k.starts_with("library_constant") => {
                VhdlExpr::Name(vec![VhdlPart::Id(self.lower(node))])
            }
            k if k.ends_with("expression") => self.compound(node, depth),
            _ => VhdlExpr::Unknown,
        }
    }

    fn operands<'n>(&self, node: Node<'n>) -> Vec<Node<'n>> {
        let mut c = node.walk();
        node.named_children(&mut c)
            .filter(|n| !n.kind().ends_with("comment"))
            .collect()
    }

    fn compound(&self, node: Node, depth: usize) -> VhdlExpr {
        if node.named_child_count() == 1 {
            return node
                .named_child(0)
                .map_or(VhdlExpr::Unknown, |n| self.expr(n, depth));
        }
        let kids = self.operands(node);
        match kids.as_slice() {
            [one] => self.expr(*one, depth),
            [first, when, ..] if when.kind() == "when_expression" => {
                self.expr(*first, depth)
            }
            [number, unit] if number.kind().starts_with("decimal") => {
                if unit.kind() == "library_constant_unit" {
                    VhdlExpr::Time
                } else {
                    VhdlExpr::Unknown
                }
            }
            [op, x] => {
                VhdlExpr::Unary(self.lower(*op), Box::new(self.expr(*x, depth + 1)))
            }
            [_, op, _] if self.text(*op) == "&" => self.concatenation(node, depth),
            [a, op, b] => VhdlExpr::Binary(
                self.lower(*op),
                Box::new((self.expr(*a, depth + 1), self.expr(*b, depth + 1))),
            ),
            _ => VhdlExpr::Unknown,
        }
    }

    /// `a & b & c`, which nests to the left and may be long.
    fn concatenation(&self, node: Node, depth: usize) -> VhdlExpr {
        let mut parts = Vec::new();
        let mut at = node;
        loop {
            match self.operands(at).as_slice() {
                [a, op, b] if self.text(*op) == "&" => {
                    parts.push(*b);
                    at = *a;
                }
                [one] if one.kind() == "simple_expression" => at = *one,
                _ => {
                    parts.push(at);
                    break;
                }
            }
        }
        let message = parts.iter().any(|p| {
            matches!(self.operands(*p).as_slice(),
                [l] if l.kind().starts_with("string_literal")
                    && self.expr(*l, 0) == VhdlExpr::Text(VhdlText::Any))
        });
        if message {
            return VhdlExpr::Message;
        }
        if parts.len() > MAX_EXPR_DEPTH {
            return VhdlExpr::Unknown;
        }
        parts
            .into_iter()
            .rev()
            .map(|p| self.expr(p, depth + 1))
            .reduce(|a, b| VhdlExpr::Binary("&".into(), Box::new((a, b))))
            .unwrap_or_default()
    }

    /// The steps of a name, in lower case.
    fn parts(&self, name: Node, depth: usize) -> Vec<VhdlPart> {
        let mut out = Vec::new();
        for n in self.operands(name) {
            match self.part(n, depth) {
                Some(p) => out.push(p),
                None => return Vec::new(),
            }
        }
        out
    }

    fn part(&self, n: Node, depth: usize) -> Option<VhdlPart> {
        Some(match n.kind() {
            "selection" => VhdlPart::Id(self.lower(n.named_child(0)?)),
            "parenthesis_group" => {
                let args = self.args(n, depth + 1);
                match args.as_deref() {
                    None => VhdlPart::Slice,
                    // `v(x'range)`.
                    Some(
                        [
                            VhdlArg {
                                value: VhdlExpr::Name(p),
                                ..
                            },
                        ],
                    ) if matches!(p.last(),
                        Some(VhdlPart::Attribute(a)) if a.ends_with("range")) =>
                    {
                        VhdlPart::Slice
                    }
                    _ => VhdlPart::Args(args.unwrap_or_default()),
                }
            }
            "attribute" => {
                let a = n.named_child(0)?;
                if a.kind() == "parenthesis_expression" {
                    VhdlPart::Qualified
                } else {
                    VhdlPart::Attribute(self.lower(a))
                }
            }
            "signature" => return None,
            k if k.starts_with("external_") => return None,
            _ => VhdlPart::Id(self.lower(n)),
        })
    }

    /// The arguments in a `parenthesis_group`; `None` for a slice.
    fn args(&self, group: Node, depth: usize) -> Option<Vec<VhdlArg>> {
        let list = self.child_kind(group, "association_or_range_list")?;
        let mut out = Vec::new();
        for a in self.operands(list) {
            if a.kind() != "association_element" {
                return None;
            }
            out.push(match self.operands(a).as_slice() {
                [v] => VhdlArg {
                    formal: None,
                    value: self.expr(*v, depth),
                },
                [f, v] => {
                    // Of `f(3) => v` the type is an element's.
                    let path = match self.expr(*f, depth) {
                        VhdlExpr::Name(p) => plain_path(&p).filter(|p| !p.contains('.')),
                        _ => None,
                    };
                    let whole = path.is_some();
                    VhdlArg {
                        formal: Some(path.unwrap_or_default()),
                        value: if whole {
                            self.expr(*v, depth)
                        } else {
                            VhdlExpr::Unknown
                        },
                    }
                }
                _ => VhdlArg::default(),
            });
        }
        Some(out)
    }

    /// `for u : comp use entity work.e(rtl);`, in an architecture or a
    /// configuration.
    fn bindings(&mut self, node: Node) {
        let component = self
            .child_kind(node, "component_specification")
            .and_then(|s| self.child_kind(s, "name"));
        let entity = self
            .child_kind(node, "binding_indication")
            .and_then(|b| self.child_kind(b, "entity_aspect"))
            .and_then(|a| a.child_by_field_name("entity"));
        if let (Some(c), Some(e)) = (component, entity) {
            let entry = (self.last(c), self.last(e));
            self.unit.bindings.push(entry);
        }
        let mut c = node.walk();
        for n in node.named_children(&mut c) {
            self.bindings(n);
        }
    }

    fn define(&mut self, node: Node, name: &str, variant: DefVariant, tag: &str) {
        self.facts.definitions.push(DefRecord {
            simple_name: name.to_string(),
            qualified_name: self.qn(name),
            variant,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: String::new(),
            attributes: vec![tag.into()],
            ..Default::default()
        });
    }

    /// The name a subprogram declaration or definition gives, and its
    /// specification.
    fn specification<'n>(&self, node: Node<'n>) -> Option<(String, Node<'n>)> {
        let spec = self
            .child_kind(node, "procedure_specification")
            .or_else(|| self.child_kind(node, "function_specification"))?;
        let field = if spec.kind() == "function_specification" {
            "function"
        } else {
            "procedure"
        };
        // `function "+"(…)` defines an operator, which nothing calls by name.
        let name = self
            .field_text(spec, field)
            .filter(|n| !n.starts_with('"'))?;
        Some((name, spec))
    }

    /// The symbol an operator's definition gives.
    fn operator(&mut self, node: Node) -> Option<String> {
        let name = self
            .child_kind(node, "function_specification")
            .and_then(|s| self.field_text(s, "function"))?;
        let symbol = name.trim_matches('"').to_ascii_lowercase();
        self.unit.operators.push(symbol);
        Some(name)
    }

    fn subprogram(&mut self, node: Node) -> bool {
        let Some((name, spec)) = self.specification(node) else {
            return false;
        };
        let tag = if spec.kind() == "function_specification" {
            "function"
        } else {
            "procedure"
        };
        self.define(node, &name, DefVariant::InherentMethod, tag);
        let mut params = Vec::new();
        let list = self
            .child_kind(spec, "parameter_list_specification")
            .and_then(|l| self.child_kind(l, "interface_list"));
        if let Some(list) = list {
            let mut c = list.walk();
            for p in list.named_children(&mut c) {
                let ty = self.subtype(p);
                let default = self.child_kind(p, "initialiser").is_some()
                    || self
                        .child_kind(p, "simple_mode_indication")
                        .is_some_and(|m| self.child_kind(m, "initialiser").is_some());
                if let Some(ids) = self.child_kind(p, "identifier_list") {
                    let mut c = ids.walk();
                    for id in ids.named_children(&mut c) {
                        params.push(VhdlParam {
                            name: self.lower(id),
                            default,
                            ty: ty.clone(),
                        });
                    }
                }
            }
        }
        let returns = (tag == "function").then(|| self.type_path(spec));
        self.unit.subprograms.push(VhdlSubprogram {
            byte: node.start_byte() as u32,
            params,
            returns,
            inside: self.block,
        });
        // Overloads share a region, but not their parameters.
        self.enter(name);
        self.block(node);
        self.leave();
        true
    }

    fn instantiation(&mut self, node: Node) {
        let unit = self.child_kind(node, "instantiated_unit").unwrap_or(node);
        let named = |f: &str| unit.child_by_field_name(f);
        let (site, name) = if let Some(n) = named("entity") {
            (VhdlSite::Entity, n)
        } else if let Some(n) = named("configuration") {
            (VhdlSite::Configuration, n)
        } else if let Some(n) = named("component") {
            (VhdlSite::Component, n)
        } else {
            return;
        };
        let mut path = self.path(name);
        if let Some(l) = named("library") {
            path.insert(0, self.text(l).to_string());
        }
        self.site(node, path, Some(site), None);
    }

    fn procedure_call(&mut self, call: Node, name: Node) {
        let kids = self.operands(name);
        // `q(2).push(x)`: a method of what the name before it is.
        let method = kids
            .iter()
            .rposition(|n| n.kind() == "selection")
            .filter(|i| kids[..*i].iter().any(|n| n.kind() == "parenthesis_group"));
        if let Some(i) = method {
            self.method(name, &kids, i, false);
            self.name_children(&kids);
            return;
        }
        let args = self.child_kind(name, "parenthesis_group");
        let known = kids
            .first()
            .is_some_and(|n| STANDARD_PROCEDURES.contains(&self.lower(*n).as_str()));
        let site = if known {
            VhdlSite::PredefinedProcedure
        } else if args.is_none() && self.child_kind(call, "label_declaration").is_some() {
            VhdlSite::ProcedureOrComponent
        } else {
            VhdlSite::Procedure
        };
        let path = self.path(name);
        self.site(name, path, Some(site), Some(args));
        self.name(name, Use::Other);
    }

    /// The call of the method `kids[at]` names, of an object that is no
    /// plain path.
    fn method(&mut self, name: Node, kids: &[Node], at: usize, value: bool) {
        let receiver: Option<Vec<VhdlPart>> =
            kids[..at].iter().map(|n| self.part(*n, 0)).collect();
        let (Some(receiver), Some(VhdlPart::Id(method))) =
            (receiver, self.part(kids[at], 0))
        else {
            return;
        };
        let group = kids
            .get(at + 1)
            .filter(|n| n.kind() == "parenthesis_group")
            .copied();
        let node = if value { kids[at] } else { name };
        if value && group.is_none() {
            if kids.len() == at + 1 {
                let mut name = receiver;
                name.push(VhdlPart::Id(method));
                self.bare(node, name);
            }
            return;
        }
        let owner = self
            .facts_text(kids[0].start_byte(), kids[at].start_byte())
            .split_whitespace()
            .collect();
        let site = (!value).then_some(VhdlSite::Procedure);
        self.site(node, vec![owner, method], site, Some(group));
        if let Some(call) = self.unit.calls.last_mut()
            && call.byte == node.start_byte() as u32
        {
            call.receiver = receiver;
        } else {
            self.unit.calls.push(VhdlCall {
                byte: node.start_byte() as u32,
                receiver,
                args: Vec::new(),
            });
        }
    }

    fn facts_text(&self, from: usize, to: usize) -> &str {
        std::str::from_utf8(&self.source[from..to]).unwrap_or("")
    }

    fn bare(&mut self, at: Node, name: Vec<VhdlPart>) {
        self.unit.bare.push(VhdlBare {
            byte: at.start_byte() as u32,
            line: at.start_position().row as u32 + 1,
            name,
            resolves: None,
        });
    }

    /// Record a site; `args` is the argument list of a subprogram call.
    fn site(
        &mut self,
        at: Node,
        path: Vec<String>,
        site: Option<VhdlSite>,
        args: Option<Option<Node>>,
    ) {
        let Some((name, owner)) = path.split_last() else {
            return;
        };
        if name.is_empty() {
            return;
        }
        let byte = at.start_byte() as u32;
        let (mut arity, mut kwargs) = (None, Vec::new());
        if let Some(group) = args {
            let mut n = 0;
            if let Some(list) =
                group.and_then(|g| self.child_kind(g, "association_or_range_list"))
            {
                let mut c = list.walk();
                for a in list.named_children(&mut c) {
                    n += 1;
                    if a.named_child_count() > 1
                        && let Some(f) = a.named_child(0).filter(|f| f.kind() == "name")
                        && let [formal] = self.path(f).as_slice()
                    {
                        kwargs.push(formal.to_ascii_lowercase());
                    }
                }
            }
            arity = Some(n);
            if let Some(args) = group
                .and_then(|g| self.args(g, 0))
                .filter(|a| !a.is_empty())
            {
                self.unit.calls.push(VhdlCall {
                    byte,
                    receiver: Vec::new(),
                    args,
                });
            }
        }
        if let Some(s) = site {
            self.unit.sites.push((byte, s));
        }
        self.facts.references.push(RefRecord {
            name: name.clone(),
            receiver_hint: owner.join("."),
            site_line: (at.start_position().row as u32) + 1,
            site_byte: byte,
            arity,
            kwargs,
            paren_less: matches!(
                site,
                None | Some(VhdlSite::Predefined | VhdlSite::PredefinedProcedure)
            ),
            ..Default::default()
        });
    }

    fn name(&mut self, node: Node, used: Use) {
        // `f(x)`, `pkg.f(x)`: the argument list follows the path directly.
        let kids = self.operands(node);
        let args = kids
            .iter()
            .find(|n| matches!(n.kind(), "parenthesis_group" | "attribute" | "signature"))
            .filter(|n| n.kind() == "parenthesis_group");
        // A slice (`v(7 downto 0)`) is no argument list, and a predefined
        // type (`unsigned(x)`) converts.
        let callable = used == Use::Value
            && args.is_some_and(|a| {
                self.child_kind(*a, "association_or_range_list")
                    .is_some_and(|l| {
                        let mut c = l.walk();
                        l.named_children(&mut c)
                            .all(|e| e.kind() == "association_element")
                    })
            })
            && kids.first().is_some_and(|n| match n.kind() {
                "identifier" | "library_namespace" | "library_function" => true,
                "library_constant" => true,
                "library_type" => SPARE_TYPES.contains(&self.lower(*n).as_str()),
                _ => false,
            });
        if used == Use::Value {
            self.value_calls(node, &kids);
        }
        if callable {
            let path = self.path(node);
            let predefined = kids[0].kind() == "library_function";
            let site = predefined.then_some(VhdlSite::Predefined);
            self.site(node, path, site, Some(args.copied()));
        }
        self.name_children(&kids);
    }

    fn name_children(&mut self, kids: &[Node]) {
        for n in kids {
            if matches!(n.kind(), "parenthesis_group" | "attribute") {
                self.walk_children(*n);
            }
        }
    }

    /// The calls in a name other than `f(…)` itself: a function without
    /// arguments (`zero`, `queue.pop`) and the methods of an element or a
    /// result (`q(2).pop`).
    fn value_calls(&mut self, node: Node, kids: &[Node]) {
        let step = |n: &Node| {
            matches!(
                n.kind(),
                "identifier"
                    | "library_namespace"
                    | "library_function"
                    | "library_constant"
                    | "library_type"
            )
        };
        if !kids.first().is_some_and(step) {
            return;
        }
        match kids
            .iter()
            .position(|n| n.kind() != "selection" && !step(n))
        {
            None if !self.choice => {
                let name = match kids {
                    [one] => {
                        let name = self.lower(*one);
                        if self.hidden(&name) {
                            return;
                        }
                        vec![VhdlPart::Id(name)]
                    }
                    _ => self.parts(node, 0),
                };
                self.bare(node, name);
            }
            Some(p) if kids[p].kind() == "parenthesis_group" => {
                for i in p + 1..kids.len() {
                    match kids[i].kind() {
                        "selection" => self.method(node, kids, i, true),
                        "parenthesis_group" => {}
                        _ => break,
                    }
                }
            }
            _ => {}
        }
    }
}

/// Types only `std.textio`, `std.env` or `ieee.math_complex` declares, so
/// that `width(3)` need be no conversion.
const SPARE_TYPES: &[&str] = &["complex", "directory", "line", "side", "text", "width"];

/// Where a name is a design unit, a type, a label or a unit of measure,
/// never the call of a function.
const NAMES_NO_VALUE: &[&str] = &[
    "allocator",
    "architecture_definition",
    "array_mode_view_indication",
    "attribute_declaration",
    "block_configuration",
    "component_instantiation_statement",
    "component_specification",
    "configuration_declaration",
    "element_array_mode_view_indication",
    "element_record_mode_view_indication",
    "entity_aspect",
    "file_incomplete_type_definition",
    "file_type_definition",
    "function_specification",
    "group_constituent_list",
    "group_declaration",
    "guarded_signal_specification",
    "index_subtype_definition",
    "instantiated_unit",
    "interface_function_specification",
    "interface_package_declaration",
    "package_instantiation_declaration",
    "record_mode_view_indication",
    "secondary_unit_declaration",
    "signal_list",
    "signature",
    "subtype_indication",
    "verification_unit_list",
];

/// `a.b.c` of a name that is only identifiers.
fn plain_path(parts: &[VhdlPart]) -> Option<String> {
    let ids: Option<Vec<&str>> = parts
        .iter()
        .map(|p| match p {
            VhdlPart::Id(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    ids.map(|i| i.join("."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_vhdl::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        VhdlPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.vhd"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn entity_and_architecture() {
        let src = "entity counter is end entity;\narchitecture rtl of counter is begin end architecture;\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"counter"), "got: {names:?}");
        assert!(names.contains(&"rtl"), "got: {names:?}");
        assert_eq!(f.definitions[1].qualified_name, "counter.rtl");
    }

    #[test]
    fn function_and_procedure() {
        let src = "architecture rtl of foo is\n  function inc(a : integer) return integer is begin return a; end function;\n  procedure tick(signal s : inout bit) is begin s <= s; end procedure;\nbegin end architecture;\n";
        let f = extract(src);
        let names: Vec<_> = f
            .definitions
            .iter()
            .map(|d| d.simple_name.as_str())
            .collect();
        assert!(names.contains(&"inc"), "got: {names:?}");
        assert!(names.contains(&"tick"), "got: {names:?}");
    }

    #[test]
    fn library_and_use_are_imports() {
        let src = "library ieee;\nuse ieee.std_logic_1164.all;\n";
        let f = extract(src);
        assert!(
            f.imports
                .iter()
                .any(|i| i.path == "ieee" && i.kind == "library")
        );
        assert!(
            f.imports
                .iter()
                .any(|i| i.path.contains("std_logic_1164") && i.kind == "use")
        );
    }

    #[test]
    fn units_processes_and_sites() {
        let f = extract(
            "library work;\n\
             use work.p.all, lib.q.f;\n\
             architecture rtl of Top is\n\
               signal s, t : slv(f(1) downto 0) := conv(3);\n\
             begin\n\
               u0 : adder port map (a(3) => g(2), b => s(7 downto 0));\n\
               u1 : entity work.sub(rtl) port map (a => s);\n\
               u2 : tiny;\n\
               s(f(1)) <= unsigned(x);\n\
               p1 : process is begin work.p.tick(s, n => 2); write(l, x); end process;\n\
               process begin wait; end process;\n\
             end architecture;\n\
             package body P is\n\
               type t_q is protected body\n\
                 procedure push(x, y : integer; z : integer := 3) is begin null; end;\n\
               end protected body;\n\
             end package body;\n",
        );
        let defs: Vec<&str> = f
            .definitions
            .iter()
            .map(|d| d.qualified_name.as_str())
            .collect();
        assert_eq!(
            defs,
            [
                "Top.rtl",
                "Top.rtl.p1",
                "Top.rtl.process_at_11",
                "P.t_q.push"
            ]
        );
        let v = f.vhdl.as_ref().unwrap();
        let site = |b: u32| v.sites.iter().find(|(s, _)| *s == b).map(|(_, k)| *k);
        let refs: Vec<(String, Option<u32>, bool, Option<VhdlSite>)> = f
            .references
            .iter()
            .map(|r| {
                let path = format!("{}.{}", r.receiver_hint, r.name);
                (
                    path.trim_start_matches('.').to_string(),
                    r.arity,
                    r.paren_less,
                    site(r.site_byte),
                )
            })
            .collect();
        let want = [
            ("f", Some(1), true, None),
            ("conv", Some(1), true, None),
            ("adder", None, false, Some(VhdlSite::Component)),
            ("g", Some(1), true, None),
            ("work.sub", None, false, Some(VhdlSite::Entity)),
            ("tiny", Some(0), false, Some(VhdlSite::ProcedureOrComponent)),
            ("f", Some(1), true, None),
            ("work.p.tick", Some(2), false, Some(VhdlSite::Procedure)),
            ("write", Some(2), true, Some(VhdlSite::PredefinedProcedure)),
        ];
        assert_eq!(
            refs.iter()
                .map(|(n, a, p, s)| (n.as_str(), *a, *p, *s))
                .collect::<Vec<_>>(),
            want
        );
        assert_eq!(f.references[7].kwargs, ["n"]);
        let params: Vec<_> = v.subprograms[0]
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.ty.as_str(), p.default))
            .collect();
        assert_eq!(
            params,
            [
                ("x", "integer", false),
                ("y", "integer", false),
                ("z", "integer", true)
            ]
        );
        assert!(v.objects.iter().any(|o| (
            o.region.as_str(),
            o.name.as_str(),
            o.ty.as_str()
        ) == ("top.rtl", "t", "slv")));
        assert_eq!(v.uses.len(), 2);
        assert_eq!(v.uses[1].name.as_deref(), Some("f"));
    }
}
