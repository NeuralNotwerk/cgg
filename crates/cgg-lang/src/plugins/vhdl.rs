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
//! What that linker needs to know of the declarations is
//! [`cgg_core::VhdlFacts`].

use crate::LanguagePlugin;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, VhdlFacts, VhdlSite,
    VhdlUse, ids::FileId,
};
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
            context: String::new(),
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
    /// The context declaration being walked.
    context: String,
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

    fn region(&self) -> String {
        self.scope.join(".").to_ascii_lowercase()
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

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "entity_declaration" => {
                if let Some(name) = self.field_text(node, "entity") {
                    self.define(node, &name, DefVariant::FreeFunction, "entity");
                    if !self.has_ports(node)
                        && let Some(d) = self.facts.definitions.last_mut()
                    {
                        d.attributes.push(cgg_core::VHDL_TESTBENCH_ATTR.into());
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
                    self.scope.push(entity);
                    self.define(
                        node,
                        &name,
                        DefVariant::FreeFunction,
                        cgg_core::VHDL_ARCHITECTURE_ATTR,
                    );
                    self.inside(name, node);
                    self.scope.pop();
                    return;
                }
            }
            "package_declaration" | "package_definition" => {
                if let Some(name) = self.field_text(node, "package") {
                    self.unit.packages.push(name.to_ascii_lowercase());
                    self.inside(name, node);
                    return;
                }
            }
            "package_instantiation_declaration" => {
                if let (Some(name), Some(of)) = (
                    self.field_text(node, "package"),
                    self.child_kind(node, "name"),
                ) {
                    let of = self.last(of);
                    self.unit.instances.push((name.to_ascii_lowercase(), of));
                }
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
            }
            // A declaration without a body: what a package makes visible.
            "subprogram_declaration" => {
                if let Some((name, _)) = self.specification(node) {
                    let entry = (self.region(), name.to_ascii_lowercase());
                    self.unit.exports.push(entry);
                }
                return;
            }
            // Its ports are another entity's.
            "component_declaration" => return,
            "type_declaration" | "subtype_declaration" => {
                if let Some(name) = self.field_text(node, "type") {
                    self.object(&name, String::new());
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
                if !subprogram && let Some(id) = self.child_kind(node, "identifier") {
                    let name = self.text(id).to_string();
                    self.object(&name, String::new());
                }
                if let Some(n) = target {
                    self.name(n, Use::Other);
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

    fn inside(&mut self, name: String, node: Node) {
        self.scope.push(name);
        self.walk_children(node);
        self.scope.pop();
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
        match segs.as_slice() {
            [library, name] if !used => self
                .unit
                .contexts
                .push((library.to_string(), name.to_string())),
            [library, package, name] if used => self.unit.uses.push(VhdlUse {
                context: self.context.clone(),
                library: library.to_string(),
                package: package.to_string(),
                name: (*name != "all").then(|| name.to_string()),
            }),
            // `use p.all;` of a package instantiated here.
            [package, name] if used => self.unit.uses.push(VhdlUse {
                context: self.context.clone(),
                library: "work".into(),
                package: package.to_string(),
                name: (*name != "all").then(|| name.to_string()),
            }),
            _ => {}
        }
    }

    fn object(&mut self, name: &str, ty: String) {
        let entry = (self.region(), name.to_ascii_lowercase(), ty);
        self.unit.objects.push(entry);
    }

    /// The names an object, port, generic or parameter declaration makes.
    fn objects(&mut self, node: Node) {
        let mut c = node.walk();
        let ty = self
            .child_kind(node, "subtype_indication")
            .or_else(|| {
                self.child_kind(node, "simple_mode_indication")
                    .and_then(|m| self.child_kind(m, "subtype_indication"))
            })
            .and_then(|s| self.child_kind(s, "name"))
            .map(|n| self.last(n))
            .unwrap_or_default();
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
            self.object(&n, ty.clone());
        }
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
                let default = self.child_kind(p, "initialiser").is_some()
                    || self
                        .child_kind(p, "simple_mode_indication")
                        .is_some_and(|m| self.child_kind(m, "initialiser").is_some());
                if let Some(ids) = self.child_kind(p, "identifier_list") {
                    let mut c = ids.walk();
                    for id in ids.named_children(&mut c) {
                        params.push((self.lower(id), default));
                    }
                }
            }
        }
        self.unit.params.push((node.start_byte() as u32, params));
        self.inside(name, node);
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
        let args = self.child_kind(name, "parenthesis_group");
        let known = name.named_child(0).is_some_and(|n| {
            n.kind().starts_with("library_") && n.kind() != "library_namespace"
        });
        let site = if known {
            VhdlSite::Predefined
        } else if args.is_none() && self.child_kind(call, "label_declaration").is_some() {
            VhdlSite::ProcedureOrComponent
        } else {
            VhdlSite::Procedure
        };
        let path = self.path(name);
        self.site(name, path, Some(site), Some(args));
        self.name(name, Use::Other);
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
            paren_less: matches!(site, None | Some(VhdlSite::Predefined)),
            ..Default::default()
        });
    }

    fn name(&mut self, node: Node, used: Use) {
        // `f(x)`, `pkg.f(x)`: the argument list follows the path directly.
        let mut c = node.walk();
        let kids: Vec<Node> = node.named_children(&mut c).collect();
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
            && kids.first().is_some_and(|n| {
                matches!(
                    n.kind(),
                    "identifier" | "library_namespace" | "library_function"
                )
            });
        if callable {
            let path = self.path(node);
            let predefined = kids[0].kind() == "library_function";
            let site = predefined.then_some(VhdlSite::Predefined);
            self.site(node, path, site, Some(args.copied()));
        }
        for n in kids {
            if matches!(n.kind(), "parenthesis_group" | "attribute") {
                self.walk_children(n);
            }
        }
    }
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
            ("write", Some(2), true, Some(VhdlSite::Predefined)),
        ];
        assert_eq!(
            refs.iter()
                .map(|(n, a, p, s)| (n.as_str(), *a, *p, *s))
                .collect::<Vec<_>>(),
            want
        );
        assert_eq!(f.references[7].kwargs, ["n"]);
        assert_eq!(
            v.params[0].1,
            [
                ("x".to_string(), false),
                ("y".to_string(), false),
                ("z".to_string(), true)
            ]
        );
        assert!(
            v.objects
                .contains(&("top.rtl".into(), "t".into(), "slv".into()))
        );
        assert_eq!(v.uses.len(), 2);
        assert_eq!(v.uses[1].name.as_deref(), Some("f"));
    }
}
