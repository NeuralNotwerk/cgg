//! Solidity plugin — callable extraction.

use crate::LanguagePlugin;
use cgg_core::solidity::{
    SolContract, SolContractKind, SolExpr, SolFunction, SolFunctionKind, SolImport,
    SolLocal, SolName, SolSite, SolStruct, SolType, SolUse, SolUsing, SolValue, SolVar,
    SolidityFacts,
};
use cgg_core::{
    ClassDecl, DefRecord, DefVariant, FileFacts, ImportRecord, RefRecord, ids::FileId,
};
use std::collections::HashMap;
use std::path::Path;
use tree_sitter::{Node, Tree};

/// Attribute on a function declared inside a `library`.
pub const LIBRARY_MEMBER: &str = "library-member";

/// Attribute on a function declared inside an `assembly` block.
pub const YUL_FUNCTION: &str = "yul-function";

#[derive(Debug)]
pub struct SolidityPlugin;

impl LanguagePlugin for SolidityPlugin {
    fn id(&self) -> &'static str {
        "solidity"
    }
    fn extensions(&self) -> &'static [&'static str] {
        &[".sol"]
    }
    fn signals(&self) -> crate::PluginSignals {
        crate::PluginSignals {
            visibility: true,
            ..Default::default()
        }
    }

    fn ts_language(&self) -> tree_sitter::Language {
        tree_sitter_solidity::LANGUAGE.into()
    }

    fn extract(
        &self,
        ctx: &crate::ExtractCtx<'_>,
        file: FileId,
        path: &Path,
        tree: &Tree,
        source: &[u8],
    ) -> FileFacts {
        let mut facts = FileFacts::new(file, path.to_path_buf(), "solidity");
        let mut w = SolidityWalker {
            source,
            facts: &mut facts,
            scope: Vec::new(),
            in_library: Vec::new(),
            bases: Vec::new(),
            sol: SolidityFacts::default(),
            owners: Vec::new(),
            functions: Vec::new(),
            yul: Vec::new(),
            expr_of: HashMap::new(),
            values: ctx.reference_sites,
        };
        w.walk(tree.root_node());
        let sol = w.sol;
        facts.solidity = Some(Box::new(sol));
        facts
    }
}

struct SolidityWalker<'a> {
    source: &'a [u8],
    facts: &'a mut FileFacts,
    scope: Vec<String>,
    /// Per entry of `scope`: whether it is a `library`. A library's
    /// functions are called through the library (`L.f(x)`) or attached
    /// to a type (`using L for T`), never by bare name from outside it.
    in_library: Vec<bool>,
    /// Per entry of `scope`: the contract's or interface's bases as
    /// written after `is`, in order. Its functions carry them
    /// (`DefRecord::base_types`): a call to a `virtual` function runs the
    /// most-derived override, which the inheritance pass links.
    bases: Vec<Vec<String>>,
    /// The declarations and calls with their types, for
    /// `cgg_resolve::solidity_types`.
    sol: SolidityFacts,
    /// Per entry of `scope`: its index in `sol.contracts`.
    owners: Vec<u32>,
    /// The functions around the node, a Yul one included: name and span.
    functions: Vec<(String, u32, u32)>,
    /// The Yul functions each `assembly` block around the node declares,
    /// and where they start: in scope in the whole block.
    yul: Vec<Vec<(String, u32)>>,
    /// `sol.exprs` by syntax node.
    expr_of: HashMap<usize, u32>,
    /// Record the places a function may be a value in.
    values: bool,
}

/// `uint` is `uint256`, `int` is `int256`, `byte` is `bytes1`; a payable
/// address is an address.
fn elementary(text: &str) -> SolType {
    let word = text.split_whitespace().next().unwrap_or("");
    SolType::Elem(
        match word {
            "uint" => "uint256",
            "int" => "int256",
            "byte" => "bytes1",
            w => w,
        }
        .to_string(),
    )
}

impl<'a> SolidityWalker<'a> {
    fn text(&self, n: Node) -> &str {
        n.utf8_text(self.source).unwrap_or("")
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
        if c.goto_first_child() {
            loop {
                if c.node().kind() == kind {
                    return Some(c.node());
                }
                if !c.goto_next_sibling() {
                    break;
                }
            }
        }
        None
    }

    fn walk(&mut self, node: Node) {
        match node.kind() {
            "contract_declaration" | "library_declaration" | "interface_declaration" => {
                let name = self
                    .child_kind(node, "identifier")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                if !name.is_empty() {
                    let bases = self.inheritance_bases(node);
                    self.owners.push(self.sol.contracts.len() as u32);
                    self.sol.contracts.push(SolContract {
                        name: name.clone(),
                        kind: match node.kind() {
                            "library_declaration" => SolContractKind::Library,
                            "interface_declaration" => SolContractKind::Interface,
                            _ => SolContractKind::Contract,
                        },
                        start_byte: node.start_byte() as u32,
                        end_byte: node.end_byte() as u32,
                        bases: bases.clone(),
                    });
                    self.scope.push(name);
                    if node.kind() != "library_declaration" {
                        self.facts.classes.push(ClassDecl {
                            class_qn: self.scope.join("."),
                            base_types: bases.clone(),
                            line: (node.start_position().row as u32) + 1,
                        });
                    }
                    self.in_library.push(node.kind() == "library_declaration");
                    self.bases.push(bases);
                    let first_def = self.facts.definitions.len();
                    self.walk_children(node);
                    self.record_state_variable_types(node, first_def);
                    self.scope.pop();
                    self.owners.pop();
                    self.in_library.pop();
                    self.bases.pop();
                } else {
                    self.walk_children(node);
                }
                return;
            }
            "function_definition"
            | "modifier_definition"
            | "fallback_receive_definition" => {
                // `function C(…)` in `contract C`: its constructor, before
                // Solidity 0.5 (no other function may have the name).
                if node.kind() == "function_definition"
                    && self.sol.contracts.last().is_some_and(|c| {
                        !self.owners.is_empty()
                            && c.kind == SolContractKind::Contract
                            && self
                                .child_kind(node, "identifier")
                                .is_some_and(|n| self.text(n) == c.name)
                    })
                {
                    self.record_function(node, true);
                    self.record_base_constructor_calls(node);
                    self.walk_function(node, "constructor".to_string());
                    return;
                }
                let from = self.facts.definitions.len();
                self.record_function(node, false);
                self.record_modifiers(node, &[]);
                // An interface function, or an abstract contract's
                // unimplemented `virtual` one: a declaration.
                super::attrs::mark_abstract_from(
                    &mut self.facts.definitions,
                    from,
                    node.kind() != "modifier_definition"
                        && node.child_by_field_name("body").is_none(),
                );
                let name = self
                    .facts
                    .definitions
                    .get(from)
                    .map(|d| d.simple_name.clone())
                    .unwrap_or_default();
                self.walk_function(node, name);
                return;
            }
            "constructor_definition" => {
                self.record_function(node, true);
                self.record_base_constructor_calls(node);
                self.walk_function(node, "constructor".to_string());
                return;
            }
            "assembly_statement" | "yul_block" => {
                let mut c = node.walk();
                let declared = node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "yul_function_definition")
                    .filter_map(|n| {
                        let name = self.child_kind(n, "yul_identifier")?;
                        Some((self.text(name).to_string(), n.start_byte() as u32))
                    })
                    .collect();
                self.yul.push(declared);
                self.walk_children(node);
                self.yul.pop();
                return;
            }
            "yul_function_definition" => {
                self.record_yul_function(node);
                return;
            }
            "yul_function_call" => {
                self.record_yul_call(node);
            }
            "pragma_directive" => {
                if self.sol.version.is_none() {
                    self.sol.version = pragma_minor(self.text(node));
                }
                return;
            }
            "state_variable_declaration" | "constant_variable_declaration" => {
                if let (Some(ty), Some(name)) = (
                    node.child_by_field_name("type"),
                    node.child_by_field_name("name"),
                ) {
                    let var = SolVar {
                        owner: self.owners.last().copied(),
                        name: self.text(name).to_string(),
                        ty: self.sol_type(ty),
                    };
                    self.sol.vars.push(var);
                }
            }
            "struct_declaration" => {
                self.record_struct(node);
                return;
            }
            "enum_declaration"
            | "event_definition"
            | "error_declaration"
            | "user_defined_type_definition" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let named = SolName {
                        owner: self.owners.last().copied(),
                        name: self.text(name).to_string(),
                        wraps: self
                            .child_kind(node, "primitive_type")
                            .map(|t| elementary(self.text(t))),
                        is_type: matches!(
                            node.kind(),
                            "enum_declaration" | "user_defined_type_definition"
                        ),
                    };
                    self.sol.names.push(named);
                }
                return;
            }
            "variable_declaration_statement" => self.record_locals(node),
            "try_statement" => self.record_results(node),
            "catch_clause" => {
                let (from, to) = (node.start_byte() as u32, node.end_byte() as u32);
                self.record_parameters(node, from, to);
            }
            "expression" if self.values => self.record_value(node),
            "member_expression" if self.values => {
                // `f.selector`, `this.f.address`: `f` is no call.
                if let (Some(object), Some(property)) = (
                    node.child_by_field_name("object"),
                    node.child_by_field_name("property"),
                ) && matches!(self.text(property), "selector" | "address")
                {
                    self.push_value(object);
                }
            }
            "import_directive" => {
                self.record_import(node);
                if let Some(s) = self.child_kind(node, "string") {
                    let raw = self.text(s);
                    let path = raw
                        .trim_matches(|c: char| c == '"' || c == '\'')
                        .to_string();
                    if !path.is_empty() {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "import".into(),
                            path,
                            alias: String::new(),
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                return;
            }
            "call_expression" => {
                self.record_call(node);
                self.walk_children(node);
                return;
            }
            // `new C(…)` read with its arguments, outside a call.
            "new_expression" if self.child_kind(node, "call_argument").is_some() => {
                self.record_new(node, node);
            }
            // `V1 v = new V1();`, `(V1 p, uint q) = f();`: a local of a
            // contract, interface or library type.
            "variable_declaration" => {
                if let Some((var_name, type_name)) = self.declared_type(node) {
                    self.facts.local_types.push(cgg_core::LocalType {
                        var_name,
                        type_name,
                        scope_byte: node.start_byte() as u32,
                        type_module: String::new(),
                    });
                }
            }
            // `using L for T;` / `using L for *;`: library `L`'s functions
            // are callable as members of `T` (of every type for `*`),
            // `x.f(a)` meaning `L.f(x, a)`. Recorded as an import of
            // kind `using-for`: path `L`, alias `T` (or `*`).
            "using_directive" => {
                self.record_using(node);
                if let Some(lib) = self.child_kind(node, "type_alias") {
                    let target = node
                        .child_by_field_name("source")
                        .map(|t| self.text(t).trim().to_string())
                        .unwrap_or_else(|| {
                            let mut c = node.walk();
                            let any = node.children(&mut c).any(|ch| ch.kind() == "*");
                            if any { "*".to_string() } else { String::new() }
                        });
                    let lib = self.text(lib).trim().to_string();
                    if !lib.is_empty() && !target.is_empty() {
                        self.facts.imports.push(ImportRecord {
                            scope: None,
                            kind: "using-for".into(),
                            path: lib,
                            alias: target,
                            site_line: (node.start_position().row as u32) + 1,
                            site_byte: node.start_byte() as u32,
                        });
                    }
                }
                return;
            }
            _ => {}
        }
        self.walk_children(node);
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

    fn record_function(&mut self, node: Node, is_ctor: bool) {
        let name = if is_ctor {
            "constructor".to_string()
        } else if node.kind() == "fallback_receive_definition" {
            // `receive() external payable`, `fallback() external` and the
            // unnamed `function() external` that 0.4 and 0.5 wrote for it.
            let receive = self.child_kind(node, "receive").is_some();
            if receive { "receive" } else { "fallback" }.to_string()
        } else {
            self.child_kind(node, "identifier")
                .map(|n| self.text(n).to_string())
                .unwrap_or_default()
        };
        if name.is_empty() {
            return;
        }
        let variant = if is_ctor {
            DefVariant::Constructor
        } else if self.scope.is_empty() {
            DefVariant::FreeFunction
        } else {
            DefVariant::InherentMethod
        };
        let qn = self.qn(&name);
        let (sl, el) = (
            (node.start_position().row as u32) + 1,
            (node.end_position().row as u32) + 1,
        );
        let visibility = match self.child_kind(node, "visibility") {
            // A constructor is no function a transaction calls.
            Some(_) if is_ctor && node.kind() == "function_definition" => String::new(),
            Some(n) => self.text(n).to_string(),
            // Before Solidity 0.5 a contract's function that states none is
            // public; later versions reject it.
            None if !is_ctor
                && node.kind() != "modifier_definition"
                && !self.scope.is_empty() =>
            {
                "public".to_string()
            }
            None => String::new(),
        };
        // Normalize onto the shared enum as well as keeping the native
        // string. Without this every Solidity callable reads as
        // `Vis::Unknown`, which caps dead-code confidence for the whole
        // language — the analysis cannot claim "no out-of-tree caller
        // can exist" for a function it does not know is private.
        let vis = match visibility.as_str() {
            "public" | "external" => cgg_core::facts::Vis::Public,
            "internal" => cgg_core::facts::Vis::Internal,
            "private" => cgg_core::facts::Vis::Private,
            _ => cgg_core::facts::Vis::Unknown,
        };
        self.record_signature(node, &name, is_ctor, vis == cgg_core::facts::Vis::Private);
        self.facts.definitions.push(DefRecord {
            simple_name: name,
            qualified_name: qn,
            variant,
            start_line: sl,
            end_line: el,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility,
            vis,
            attributes: if self.in_library.last() == Some(&true) {
                vec![LIBRARY_MEMBER.to_string()]
            } else {
                Vec::new()
            },
            base_types: self.bases.last().cloned().unwrap_or_default(),
            ..Default::default()
        });
    }

    /// A declaration's name and its user-defined type (`V1 v`, `L.T t`);
    /// `None` for an elementary, mapping, array or function type.
    fn declared_type(&self, node: Node) -> Option<(String, String)> {
        let ty = node.child_by_field_name("type")?;
        let udt = ty
            .named_child(0)
            .filter(|t| t.kind() == "user_defined_type")?;
        if ty.named_child_count() != 1 {
            return None;
        }
        let type_name: String = self.text(udt).split_whitespace().collect();
        let name = self.text(node.child_by_field_name("name")?).to_string();
        (!name.is_empty() && !type_name.is_empty()).then_some((name, type_name))
    }

    /// A contract's state variables of a user-defined type, as local types
    /// of each of its own functions (`super::record_member_fields`), so
    /// `token.transfer()` in a method binds through the variable's type.
    fn record_state_variable_types(&mut self, contract: Node, first_def: usize) {
        let Some(body) = contract.child_by_field_name("body") else {
            return;
        };
        let mut c = body.walk();
        let fields: Vec<(String, String)> = body
            .named_children(&mut c)
            .filter(|n| n.kind() == "state_variable_declaration")
            .filter_map(|n| self.declared_type(n))
            .collect();
        let owner = self.scope.join(".");
        super::record_member_fields(
            self.facts,
            self.source,
            first_def,
            &owner,
            ".",
            "",
            &fields,
        );
    }

    /// `contract C is A, B(x)`: `["A", "B"]`, as written.
    fn inheritance_bases(&self, decl: Node) -> Vec<String> {
        decl.named_children(&mut decl.walk())
            .filter(|c| c.kind() == "inheritance_specifier")
            .filter_map(|c| {
                c.named_children(&mut c.walk())
                    .find(|t| t.kind() == "user_defined_type")
                    .map(|t| self.text(t).trim().to_string())
            })
            .filter(|b| !b.is_empty())
            .collect()
    }

    /// A call at `site` of contract `ty`'s constructor.
    fn push_constructor_call(&mut self, site: Node, ty: String, what: SolUse) {
        let site = start_of(site);
        self.push_reference(
            RefRecord {
                name: "constructor".to_string(),
                receiver_hint: ty,
                site_line: (site.start_position().row as u32) + 1,
                site_byte: site.start_byte() as u32,
                typed_receiver: true,
                ..Default::default()
            },
            what,
        );
    }

    fn push_reference(&mut self, r: RefRecord, what: SolUse) {
        self.sol.sites.push(SolSite {
            site_byte: r.site_byte,
            name: r.name.clone(),
            what,
        });
        self.facts.references.push(r);
    }

    /// `constructor(…) Base(x) {}`: an invocation in a constructor's
    /// header that names one of the contract's bases calls that base's
    /// constructor. Any other name there is a modifier.
    fn record_base_constructor_calls(&mut self, ctor: Node) {
        let Some(contract) = std::iter::successors(ctor.parent(), |n| n.parent())
            .find(|n| n.kind() == "contract_declaration")
        else {
            return;
        };
        let bases = self.inheritance_bases(contract);
        // `contract C is B(5)`: the arguments `C`'s constructor runs `B`'s
        // with, written in the contract's header.
        let given: Vec<Node> = contract
            .named_children(&mut contract.walk())
            .filter(|c| {
                c.kind() == "inheritance_specifier"
                    && self.child_kind(*c, "call_argument").is_some()
            })
            .collect();
        for base in given {
            if let Some(t) = self.child_kind(base, "user_defined_type") {
                let ty = self.text(t).trim().to_string();
                self.push_reference(
                    RefRecord {
                        name: "constructor".to_string(),
                        receiver_hint: ty.clone(),
                        site_line: (base.start_position().row as u32) + 1,
                        site_byte: ctor.start_byte() as u32,
                        typed_receiver: true,
                        ..Default::default()
                    },
                    SolUse::BaseConstructor(ty),
                );
            }
        }
        let invocations: Vec<Node> = ctor
            .named_children(&mut ctor.walk())
            .filter(|c| c.kind() == "modifier_invocation")
            .collect();
        for inv in invocations {
            let name = self.invoked_path(inv).join(".");
            if bases.iter().any(|b| b == &name) {
                self.push_constructor_call(
                    inv,
                    name.clone(),
                    SolUse::BaseConstructor(name),
                );
            }
        }
        self.record_modifiers(ctor, &bases);
    }

    /// `function f() public onlyOwner lock(1)`: the body runs inside each
    /// modifier of the header, a call of it by name (`L.m` through a
    /// library or a base). In a constructor's header one of the contract's
    /// `bases` is no modifier but that base's constructor.
    fn record_modifiers(&mut self, def: Node, bases: &[String]) {
        let mut c = def.walk();
        let invocations: Vec<Node> = def
            .named_children(&mut c)
            .filter(|c| c.kind() == "modifier_invocation")
            .collect();
        for inv in invocations {
            let path = self.invoked_path(inv);
            let Some((name, owner)) = path.split_last() else {
                continue;
            };
            if name.is_empty() || bases.iter().any(|b| *b == path.join(".")) {
                continue;
            }
            self.push_reference(
                RefRecord {
                    name: name.clone(),
                    receiver_hint: owner.join("."),
                    site_line: (inv.start_position().row as u32) + 1,
                    site_byte: inv.start_byte() as u32,
                    ..Default::default()
                },
                SolUse::Modifier(path.join(".")),
            );
        }
    }

    /// The path a modifier invocation names, before its arguments.
    fn invoked_path(&self, inv: Node) -> Vec<String> {
        inv.named_children(&mut inv.walk())
            .filter(|n| n.kind() == "identifier")
            .map(|n| self.text(n).to_string())
            .collect()
    }

    /// The callee of a call, without the options and parentheses around it:
    /// `x.f` of `x.f{value: 1}(2)`, of `(x.f)(2)` and of the `x.f.value(1)(2)`
    /// Solidity wrote before 0.7.
    fn callee_of<'n>(&self, call: Node<'n>) -> Option<Node<'n>> {
        let mut callee = call.child_by_field_name("function")?;
        loop {
            callee = bound(callee);
            callee = match callee.kind() {
                "expression" | "parenthesized_expression" => callee.named_child(0)?,
                "struct_expression" => callee.child_by_field_name("type")?,
                "call_expression" => match self.optioned(callee) {
                    Some(inner) => inner,
                    None => return Some(callee),
                },
                _ => return Some(callee),
            };
        }
    }

    /// `x.f` for the call `x.f.value(1)` or `x.f.gas(2)`, which sets an
    /// option of a call of `x.f`.
    fn optioned<'n>(&self, call: Node<'n>) -> Option<Node<'n>> {
        let member = bound(call.child_by_field_name("function")?);
        if member.kind() != "member_expression"
            || !matches!(
                self.text(member.child_by_field_name("property")?),
                "value" | "gas"
            )
        {
            return None;
        }
        let on = bound(member.child_by_field_name("object")?);
        match on.kind() {
            "member_expression" => Some(on),
            "call_expression" => self.optioned(on),
            _ => None,
        }
    }

    /// Whether `call` is the callee of another call.
    fn is_called(&self, call: Node) -> bool {
        let mut at = call;
        while let Some(p) = at.parent() {
            match p.kind() {
                "expression" => at = p,
                "call_expression" => {
                    return p.child_by_field_name("function") == Some(at);
                }
                // `x.f.value(1).gas(2)(3)`.
                "member_expression" => {
                    return p
                        .child_by_field_name("property")
                        .is_some_and(|n| matches!(self.text(n), "value" | "gas"));
                }
                _ => return false,
            }
        }
        false
    }

    /// `new C(…)`: contract `C`'s constructor, looked up on `C`.
    fn record_new(&mut self, new: Node, site: Node) {
        let ty = new
            .child_by_field_name("name")
            .and_then(|t| t.named_child(0))
            .filter(|t| t.kind() == "user_defined_type")
            .filter(|t| t.next_sibling().is_none())
            .map(|t| self.text(t).trim().to_string())
            .filter(|t| !t.is_empty());
        if let Some(ty) = ty {
            let call = self.expr(site);
            self.push_constructor_call(site, ty, SolUse::Call(call));
        }
    }

    /// `M.C` of `new M.C`, which the grammar reads as `(new M).C`.
    fn new_through(&self, member: Node) -> Option<String> {
        if member.kind() != "member_expression" {
            return None;
        }
        let on = bound(member.child_by_field_name("object")?);
        let of = match on.kind() {
            "new_expression" if self.child_kind(on, "call_argument").is_none() => self
                .text(on.child_by_field_name("name")?)
                .trim()
                .to_string(),
            _ => self.new_through(on)?,
        };
        let name = self.text(member.child_by_field_name("property")?);
        Some(format!("{of}.{name}"))
    }

    fn record_call(&mut self, node: Node) {
        if self.optioned(node).is_some() && self.is_called(node) {
            return;
        }
        let Some(inner) = self.callee_of(node) else {
            return;
        };
        if inner.kind() == "new_expression" {
            self.record_new(inner, node);
            return;
        }
        if let Some(path) = self.new_through(inner) {
            let call = self.expr(node);
            self.push_constructor_call(node, path, SolUse::Call(call));
            return;
        }
        let (name, receiver) = match inner.kind() {
            "identifier" => (self.text(inner).to_string(), String::new()),
            "member_expression" => {
                let property = inner.child_by_field_name("property");
                let object = inner.child_by_field_name("object").map(|n| {
                    let n = bound(n);
                    let from = start_of(n).start_byte();
                    std::str::from_utf8(&self.source[from..n.end_byte()]).unwrap_or("")
                });
                (
                    property.map(|n| self.text(n)).unwrap_or("").to_string(),
                    object.unwrap_or("").to_string(),
                )
            }
            _ => (self.text(inner).to_string(), String::new()),
        };
        if name.is_empty() {
            return;
        }
        let call = self.expr(node);
        let start = start_of(node);
        self.push_reference(
            RefRecord {
                name,
                receiver_hint: receiver,
                site_line: (start.start_position().row as u32) + 1,
                site_byte: start.start_byte() as u32,
                ..Default::default()
            },
            SolUse::Call(call),
        );
    }

    /// Walks a function's children with the function on the stack.
    fn walk_function(&mut self, node: Node, name: String) {
        self.functions
            .push((name, node.start_byte() as u32, node.end_byte() as u32));
        self.walk_children(node);
        self.functions.pop();
    }

    /// `function f(x) -> y { … }` in an `assembly` block: a function of
    /// that block alone, named under the function around it (`C.m.f`).
    fn record_yul_function(&mut self, node: Node) {
        let Some(name) = self
            .child_kind(node, "yul_identifier")
            .map(|n| self.text(n).to_string())
        else {
            return;
        };
        let around: Vec<&str> = self.functions.iter().map(|f| f.0.as_str()).collect();
        let qualified_name = self.qn(&format!("{}.{name}", around.join(".")));
        self.facts.definitions.push(DefRecord {
            simple_name: name.clone(),
            qualified_name,
            variant: DefVariant::InherentMethod,
            start_line: (node.start_position().row as u32) + 1,
            end_line: (node.end_position().row as u32) + 1,
            start_byte: node.start_byte() as u32,
            end_byte: node.end_byte() as u32,
            signature_hint: super::extract_signature(self.text(node)),
            visibility: "private".to_string(),
            vis: cgg_core::facts::Vis::Private,
            attributes: vec![YUL_FUNCTION.to_string()],
            ..Default::default()
        });
        self.walk_function(node, name);
    }

    /// A Yul call of a function an enclosing block declares. Yul reaches
    /// no Solidity function, and a name no block declares is built in.
    fn record_yul_call(&mut self, node: Node) {
        let Some(callee) = node
            .child_by_field_name("function")
            .filter(|n| n.kind() == "yul_identifier")
        else {
            return;
        };
        let name = self.text(callee).to_string();
        let Some(at) = self
            .yul
            .iter()
            .rev()
            .flatten()
            .find(|(n, _)| *n == name)
            .map(|(_, at)| *at)
        else {
            return;
        };
        self.push_reference(
            RefRecord {
                name,
                site_line: (node.start_position().row as u32) + 1,
                site_byte: node.start_byte() as u32,
                ..Default::default()
            },
            SolUse::Yul(at),
        );
    }

    fn sol_type(&self, node: Node) -> SolType {
        let named =
            |n: Node| SolType::Named(self.text(n).split_whitespace().collect::<String>());
        match node.kind() {
            "primitive_type" => return elementary(self.text(node)),
            "user_defined_type" => return named(node),
            _ => {}
        }
        let Some(first) = node.child(0) else {
            return SolType::Unknown;
        };
        match first.kind() {
            "mapping" => node
                .child_by_field_name("value_type")
                .map_or(SolType::Unknown, |v| {
                    SolType::Map(Box::new(self.sol_type(v)))
                }),
            "function" => {
                let mut c = node.walk();
                SolType::Func(
                    node.named_children(&mut c)
                        .filter(|n| n.kind() == "return_parameter")
                        .map(|n| self.type_of(n))
                        .collect(),
                )
            }
            "type_name" => SolType::Array(Box::new(self.sol_type(first))),
            "primitive_type" => elementary(self.text(first)),
            "user_defined_type" => named(first),
            _ => SolType::Unknown,
        }
    }

    /// The type a declaration's `type` field writes.
    fn type_of(&self, node: Node) -> SolType {
        node.child_by_field_name("type")
            .map_or(SolType::Unknown, |t| self.sol_type(t))
    }

    fn parameters(&self, node: Node) -> Vec<(String, SolType)> {
        let mut c = node.walk();
        node.named_children(&mut c)
            .filter(|n| n.kind() == "parameter")
            .map(|n| {
                let name = n
                    .child_by_field_name("name")
                    .map(|n| self.text(n).to_string())
                    .unwrap_or_default();
                (name, self.type_of(n))
            })
            .collect()
    }

    /// The parameters written directly under `node`, as locals of a span.
    fn record_parameters(&mut self, node: Node, from: u32, to: u32) {
        for (name, ty) in self.parameters(node) {
            if !name.is_empty() {
                self.sol.locals.push(SolLocal {
                    name,
                    ty,
                    init: None,
                    start_byte: from,
                    end_byte: to,
                });
            }
        }
    }

    fn record_signature(&mut self, node: Node, name: &str, is_ctor: bool, private: bool) {
        let (from, to) = (node.start_byte() as u32, node.end_byte() as u32);
        self.record_parameters(node, from, to);
        let results = self.child_kind(node, "return_type_definition");
        if let Some(r) = results {
            self.record_parameters(r, from, to);
        }
        // `fallback` and `receive` are never called by name.
        if node.kind() == "fallback_receive_definition" {
            return;
        }
        let function = SolFunction {
            start_byte: from,
            owner: self.owners.last().copied(),
            name: name.to_string(),
            kind: if is_ctor {
                SolFunctionKind::Constructor
            } else if node.kind() == "modifier_definition" {
                SolFunctionKind::Modifier
            } else {
                SolFunctionKind::Function
            },
            params: self.parameters(node),
            returns: results
                .map(|r| self.parameters(r).into_iter().map(|(_, t)| t).collect())
                .unwrap_or_default(),
            private,
            is_abstract: node.child_by_field_name("body").is_none(),
        };
        self.sol.functions.push(function);
    }

    /// `T x = e;`, `(T a, U b) = f();`, `var x = e;`: in scope to the end
    /// of the block, or in a `for` header over the loop; before Solidity
    /// 0.5, in the whole function.
    fn record_locals(&mut self, node: Node) {
        let block = std::iter::successors(node.parent(), |n| n.parent()).find(|n| {
            matches!(
                n.kind(),
                "block_statement" | "function_body" | "for_statement"
            )
        });
        let Some(block) = block else { return };
        let (mut from, mut to) = (node.end_byte() as u32, block.end_byte() as u32);
        if block.kind() == "for_statement" {
            from = node.start_byte() as u32;
        }
        if self.sol.version.is_some_and(|v| v < 5)
            && let Some((_, start, end)) = self.functions.last()
        {
            (from, to) = (*start, *end);
        }
        let mut c = node.walk();
        let declared: Vec<Node> = node.named_children(&mut c).collect();
        let value = node.child_by_field_name("value");
        let mut found: Vec<(Node, Option<u32>)> = Vec::new();
        for d in declared {
            match d.kind() {
                "variable_declaration" => found.push((d, None)),
                "variable_declaration_tuple" => {
                    let mut at = 0;
                    let mut tc = d.walk();
                    for v in d.children(&mut tc) {
                        match v.kind() {
                            "," => at += 1,
                            "variable_declaration" | "identifier" => {
                                found.push((v, Some(at)));
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        for (d, at) in found {
            let (name, ty) = if d.kind() == "identifier" {
                (Some(d), SolType::Unknown)
            } else {
                (d.child_by_field_name("name"), self.type_of(d))
            };
            let Some(name) = name.map(|n| self.text(n).to_string()) else {
                continue;
            };
            let inferred = matches!(&ty, SolType::Unknown)
                || matches!(&ty, SolType::Elem(e) if e == "var");
            let init = value.filter(|_| inferred).map(|v| (self.value(v), at));
            self.sol.locals.push(SolLocal {
                name,
                ty: if inferred { SolType::Unknown } else { ty },
                init,
                start_byte: from,
                end_byte: to,
            });
        }
    }

    /// `try x.f() returns (T v) { … }`: `v` over the block.
    fn record_results(&mut self, node: Node) {
        if let Some(body) = node.child_by_field_name("body") {
            let (from, to) = (body.start_byte() as u32, body.end_byte() as u32);
            self.record_parameters(node, from, to);
        }
    }

    fn record_struct(&mut self, node: Node) {
        let (Some(name), Some(body)) = (
            node.child_by_field_name("name"),
            node.child_by_field_name("body"),
        ) else {
            return;
        };
        let mut c = body.walk();
        let fields = body
            .named_children(&mut c)
            .filter(|n| n.kind() == "struct_member")
            .filter_map(|n| {
                let name = n.child_by_field_name("name")?;
                Some((self.text(name).to_string(), self.type_of(n)))
            })
            .collect();
        let record = SolStruct {
            owner: self.owners.last().copied(),
            name: self.text(name).to_string(),
            fields,
        };
        self.sol.structs.push(record);
    }

    fn record_using(&mut self, node: Node) {
        let Some(source) = node.child_by_field_name("source") else {
            return;
        };
        let mut c = node.walk();
        let using = SolUsing {
            owner: self.owners.last().copied(),
            library: self
                .child_kind(node, "type_alias")
                .map(|n| self.text(n).split_whitespace().collect())
                .unwrap_or_default(),
            // An operator's function is not attached by name.
            functions: node
                .named_children(&mut c)
                .filter(|n| {
                    n.kind() == "using_alias"
                        && self.child_kind(*n, "user_definable_operator").is_none()
                })
                .filter_map(|n| self.child_kind(n, "user_defined_type"))
                .map(|n| self.text(n).split_whitespace().collect())
                .collect(),
            target: (source.kind() == "type_name").then(|| self.sol_type(source)),
            global: self.child_kind(node, "global").is_some(),
        };
        self.sol.usings.push(using);
    }

    fn record_import(&mut self, node: Node) {
        let Some(path) = self.child_kind(node, "string") else {
            return;
        };
        let path = self
            .text(path)
            .trim_matches(|c: char| c == '"' || c == '\'')
            .to_string();
        let mut import = SolImport {
            path,
            alias: String::new(),
            names: Vec::new(),
        };
        let mut c = node.walk();
        let listed = self.child_kind(node, "{").is_some();
        let mut after_as = false;
        for n in node.children(&mut c) {
            match n.kind() {
                "as" => after_as = true,
                "identifier" => {
                    let name = self.text(n).to_string();
                    match import.names.last_mut() {
                        Some(last) if listed && after_as => last.1 = name,
                        _ if listed => import.names.push((name.clone(), name)),
                        _ => import.alias = name,
                    }
                    after_as = false;
                }
                _ => {}
            }
        }
        self.sol.imports.push(import);
    }

    /// An expression that may hold a function without calling it.
    fn record_value(&mut self, node: Node) {
        let Some(inner) = node.named_child(0) else {
            return;
        };
        let read = match node.parent() {
            Some(p) => match p.kind() {
                "call_expression" => p.child_by_field_name("function") != Some(node),
                "member_expression" | "struct_expression" => false,
                "emit_statement" => p.child_by_field_name("name") != Some(node),
                "revert_statement" => false,
                _ => true,
            },
            None => false,
        };
        if read && matches!(inner.kind(), "identifier" | "member_expression") {
            self.push_value(inner);
        }
    }

    fn push_value(&mut self, node: Node) {
        let expr = self.expr(node);
        self.sol.values.push(SolValue {
            site_line: (node.start_position().row as u32) + 1,
            site_byte: node.start_byte() as u32,
            expr,
        });
    }

    fn add(&mut self, node: Node, e: SolExpr) -> u32 {
        self.sol.exprs.push((start_of(node).start_byte() as u32, e));
        self.sol.exprs.len() as u32 - 1
    }

    /// The index in `sol.exprs` of the value `node` has, where nothing
    /// binds tighter around it: an argument, an initializer. The grammar
    /// reads `a == b.f()` as `(a == b).f()`; its value is a comparison's.
    fn value(&mut self, node: Node) -> u32 {
        let mut whole = node;
        while whole.kind() == "expression" {
            match whole.named_child(0) {
                Some(n) => whole = n,
                None => break,
            }
        }
        let mut base = whole;
        while let Some(next) = base_of(base) {
            base = next;
        }
        if base == whole || operand(base).is_none() {
            return self.expr(whole);
        }
        let last = self.expr(whole);
        let field = |name: &str| base.child_by_field_name(name);
        let e = match base.kind() {
            "binary_expression" => match (field("operator"), field("left")) {
                (Some(op), _) if is_comparison(self.text(op)) => {
                    SolExpr::Value(SolType::Elem("bool".into()))
                }
                (Some(op), Some(left)) => {
                    let keeps_left = matches!(self.text(op), "<<" | ">>" | "**");
                    let left = self.value(left);
                    if keeps_left {
                        return left;
                    }
                    SolExpr::Either(left, last)
                }
                _ => SolExpr::Unknown,
            },
            "unary_expression" => match field("operator") {
                Some(op) if self.text(op) == "!" => {
                    SolExpr::Value(SolType::Elem("bool".into()))
                }
                Some(op) if self.text(op) != "delete" => return last,
                _ => SolExpr::Unknown,
            },
            "ternary_expression" => {
                let middle = base
                    .named_children(&mut base.walk())
                    .filter(|n| n.kind() == "expression")
                    .nth(1);
                match middle {
                    Some(m) => SolExpr::Either(self.value(m), last),
                    None => SolExpr::Unknown,
                }
            }
            _ => match field("left") {
                Some(left) => return self.value(left),
                None => return last,
            },
        };
        self.add(node, e)
    }

    /// The index in `sol.exprs` of what `node` says, read as the operand of
    /// what is around it (see [`bound`]).
    fn expr(&mut self, node: Node) -> u32 {
        if let Some(i) = self.expr_of.get(&node.id()) {
            return *i;
        }
        let i = self.read_expr(node);
        self.expr_of.insert(node.id(), i);
        i
    }

    fn read_expr(&mut self, node: Node) -> u32 {
        let boolean = || SolExpr::Value(SolType::Elem("bool".into()));
        let field = |name: &str| node.child_by_field_name(name);
        let e = match node.kind() {
            "expression" => match node.named_child(0) {
                Some(n) if n.kind() != "comment" => return self.expr(n),
                _ => SolExpr::Unknown,
            },
            "parenthesized_expression" => match node.named_child(0) {
                Some(n) if n.kind() != "comment" => return self.value(n),
                _ => SolExpr::Unknown,
            },
            "identifier" => SolExpr::Name(self.text(node).to_string()),
            "user_defined_type" => {
                let mut c = node.walk();
                let parts: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "identifier")
                    .collect();
                let mut at: Option<u32> = None;
                for p in parts {
                    let name = self.text(p).to_string();
                    let e = match at {
                        None => SolExpr::Name(name),
                        Some(on) => SolExpr::Member(on, name),
                    };
                    at = Some(self.add(node, e));
                }
                match at {
                    Some(i) => return i,
                    None => SolExpr::Unknown,
                }
            }
            "member_expression" => match (field("object"), field("property")) {
                (Some(object), Some(property)) => {
                    if let Some(path) = self.new_through(node) {
                        let e = SolExpr::New(SolType::Named(path));
                        return self.add(node, e);
                    }
                    let on = self.expr(bound(object));
                    SolExpr::Member(on, self.text(property).to_string())
                }
                _ => SolExpr::Unknown,
            },
            "array_access" => match field("base") {
                Some(base) => SolExpr::Index(self.expr(bound(base))),
                None => SolExpr::Unknown,
            },
            "slice_access" => match field("base") {
                Some(base) => return self.expr(bound(base)),
                None => SolExpr::Unknown,
            },
            // `x.f{value: 1}` is `x.f`.
            "struct_expression" => match field("type") {
                Some(ty) => return self.expr(bound(ty)),
                None => SolExpr::Unknown,
            },
            "call_expression" => match self.callee_of(node) {
                Some(callee) => {
                    let callee = self.expr(callee);
                    self.call_expr(node, callee)
                }
                None => SolExpr::Unknown,
            },
            "new_expression" => {
                let ty = field("name").map_or(SolType::Unknown, |t| self.sol_type(t));
                if self.child_kind(node, "call_argument").is_some() {
                    let callee = self.add(node, SolExpr::New(ty));
                    self.call_expr(node, callee)
                } else {
                    SolExpr::New(ty)
                }
            }
            "type_cast_expression" => SolExpr::Value(
                self.child_kind(node, "primitive_type")
                    .map_or(SolType::Unknown, |t| elementary(self.text(t))),
            ),
            "payable_conversion_expression" => SolExpr::Value(elementary("address")),
            "meta_type_expression" => SolExpr::MetaType(
                self.child_kind(node, "type_name")
                    .map_or(SolType::Unknown, |t| self.sol_type(t)),
            ),
            "primitive_type" => SolExpr::TypeName(elementary(self.text(node))),
            "ternary_expression" => {
                let mut c = node.walk();
                let parts: Vec<Node> = node
                    .named_children(&mut c)
                    .filter(|n| n.kind() == "expression")
                    .collect();
                match parts.as_slice() {
                    [_, a, b] => SolExpr::Either(self.value(*a), self.value(*b)),
                    _ => SolExpr::Unknown,
                }
            }
            "binary_expression" => {
                match (field("operator"), field("left"), field("right")) {
                    (Some(op), Some(left), Some(right)) => match self.text(op) {
                        op if is_comparison(op) => boolean(),
                        "<<" | ">>" | "**" => return self.value(left),
                        _ => SolExpr::Either(self.value(left), self.value(right)),
                    },
                    _ => SolExpr::Unknown,
                }
            }
            "unary_expression" => match (field("operator"), field("argument")) {
                (Some(op), Some(_)) if self.text(op) == "!" => boolean(),
                (Some(op), Some(a)) if self.text(op) != "delete" => return self.value(a),
                _ => SolExpr::Unknown,
            },
            "update_expression" => match field("argument") {
                Some(a) => return self.value(a),
                None => SolExpr::Unknown,
            },
            "assignment_expression" | "augmented_assignment_expression" => {
                match field("left") {
                    Some(left) => return self.value(left),
                    None => SolExpr::Unknown,
                }
            }
            "tuple_expression" => {
                let mut c = node.walk();
                let children: Vec<Node> = node.children(&mut c).collect();
                let mut parts: Vec<Option<u32>> = vec![None];
                for n in children {
                    match n.kind() {
                        "," => parts.push(None),
                        "expression" => {
                            let e = self.value(n);
                            if let Some(last) = parts.last_mut() {
                                *last = Some(e);
                            }
                        }
                        _ => {}
                    }
                }
                match parts.as_slice() {
                    [Some(one)] => return *one,
                    _ => SolExpr::Tuple(parts),
                }
            }
            "number_literal" => {
                if self.text(node).starts_with("0x") {
                    SolExpr::HexNumber
                } else {
                    SolExpr::Number
                }
            }
            "boolean_literal" => boolean(),
            "string_literal" | "unicode_string_literal" => SolExpr::Text,
            "hex_string_literal" => SolExpr::HexText,
            "inline_array_expression" => {
                SolExpr::Value(SolType::Array(Box::new(SolType::Unknown)))
            }
            _ => SolExpr::Unknown,
        };
        self.add(node, e)
    }

    fn call_expr(&mut self, node: Node, callee: u32) -> SolExpr {
        let mut c = node.walk();
        let given: Vec<Node> = node
            .named_children(&mut c)
            .filter(|n| n.kind() == "call_argument")
            .collect();
        let (mut args, mut names) = (Vec::new(), Vec::new());
        for a in given {
            let mut c = a.walk();
            let parts: Vec<Node> = a.named_children(&mut c).collect();
            for p in parts {
                match p.kind() {
                    "expression" => args.push(self.value(p)),
                    "call_struct_argument" => {
                        if let (Some(name), Some(value)) = (
                            p.child_by_field_name("name"),
                            p.child_by_field_name("value"),
                        ) {
                            names.push(self.text(name).to_string());
                            args.push(self.value(value));
                        }
                    }
                    _ => {}
                }
            }
        }
        SolExpr::Call {
            callee,
            args,
            names,
        }
    }
}

fn is_comparison(op: &str) -> bool {
    matches!(op, "||" | "&&" | "==" | "!=" | "<" | ">" | "<=" | ">=")
}

/// What a member, an index, a call or its options is written on.
fn base_of(node: Node) -> Option<Node> {
    let field = match node.kind() {
        "expression" => return node.named_child(0),
        "member_expression" => "object",
        "array_access" | "slice_access" => "base",
        "call_expression" => "function",
        "struct_expression" => "type",
        _ => return None,
    };
    node.child_by_field_name(field)
}

/// The last operand of an operator: what a member written after it is on.
fn operand(node: Node) -> Option<Node> {
    match node.kind() {
        "binary_expression"
        | "assignment_expression"
        | "augmented_assignment_expression" => node.child_by_field_name("right"),
        "unary_expression" => node.child_by_field_name("argument"),
        // `++x`, not `x++`.
        "update_expression" => node
            .child_by_field_name("argument")
            .filter(|a| a.start_byte() > node.start_byte()),
        "ternary_expression" => node
            .named_children(&mut node.walk())
            .filter(|n| n.kind() == "expression")
            .last(),
        _ => None,
    }
}

/// The operand a member, an index or a call after `node` belongs to. The
/// grammar gives those no precedence over operators: `a == b.f(x)` is read
/// as `(a == b).f(x)`, and the callee is `b.f`.
fn bound(node: Node) -> Node {
    let mut at = node;
    loop {
        let next = match at.kind() {
            "expression" => at.named_child(0),
            _ => operand(at),
        };
        match next {
            Some(n) => at = n,
            None => return at,
        }
    }
}

/// The node a call's own text starts with: `b` for the `b.f(x)` of `a ==
/// b.f(x)`.
fn start_of(node: Node) -> Node {
    let mut at = node;
    while let Some(base) = base_of(at) {
        at = bound(base);
    }
    at
}

/// The `x` of the first `0.x` a `pragma solidity` line names.
fn pragma_minor(text: &str) -> Option<u32> {
    let rest = text.split_once("solidity")?.1;
    let at = rest.find("0.")?;
    let digits: String = rest[at + 2..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::ids::FileId;
    use std::path::PathBuf;
    use tree_sitter::Parser;

    fn extract(src: &str) -> FileFacts {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_solidity::LANGUAGE.into())
            .unwrap();
        let tree = p.parse(src, None).unwrap();
        SolidityPlugin.extract(
            &crate::ExtractCtx::plain(),
            FileId::new(0),
            &PathBuf::from("/tmp/x.sol"),
            &tree,
            src.as_bytes(),
        )
    }

    #[test]
    fn contract_methods_and_ctor() {
        let src = "contract Token { constructor() {} function transfer(address to) public returns (bool) { return _send(to); } function _send(address t) internal returns (bool) { return true; } }";
        let f = extract(src);
        let by: std::collections::HashMap<_, _> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.clone(), d.variant))
            .collect();
        assert_eq!(
            by.get("Token.constructor"),
            Some(&DefVariant::Constructor),
            "by: {by:?}"
        );
        assert_eq!(by.get("Token.transfer"), Some(&DefVariant::InherentMethod));
        assert_eq!(by.get("Token._send"), Some(&DefVariant::InherentMethod));
    }

    /// BACKLOG P1: a contract's and an interface's bases are recorded,
    /// on the class and on each of its functions, so a base's call to a
    /// `virtual` hook reaches the overrides; a library has none.
    #[test]
    fn contract_bases_are_recorded() {
        let src = "abstract contract Base { function _hook() internal virtual {} }\n\
            contract Impl is Base, Other(1) { function _hook() internal override {} }\n\
            interface I is J { function f() external; }\n\
            library L { function g() internal {} }";
        let f = extract(src);
        let classes: Vec<(&str, Vec<&str>)> = f
            .classes
            .iter()
            .map(|c| {
                (
                    c.class_qn.as_str(),
                    c.base_types.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(
            classes,
            vec![
                ("Base", vec![]),
                ("Impl", vec!["Base", "Other"]),
                ("I", vec!["J"]),
            ]
        );
        let bases = |qn: &str| {
            f.definitions
                .iter()
                .find(|d| d.qualified_name == qn)
                .map(|d| d.base_types.clone())
                .unwrap()
        };
        assert_eq!(bases("Impl._hook"), vec!["Base", "Other"]);
        assert!(bases("Base._hook").is_empty());
        assert!(bases("L.g").is_empty());
    }

    #[test]
    fn library_function_is_free() {
        let src = "library M { function add(uint a, uint b) internal pure returns (uint) { return a + b; } }";
        let f = extract(src);
        // M is pushed to scope so it's qualified.
        assert!(
            f.definitions.iter().any(|d| d.qualified_name == "M.add"),
            "defs: {:?}",
            f.definitions
        );
    }

    #[test]
    fn import_captured() {
        let src = "import \"./Other.sol\";";
        let f = extract(src);
        assert!(
            f.imports.iter().any(|i| i.path == "./Other.sol"),
            "imports: {:?}",
            f.imports
        );
    }

    #[test]
    fn call_captured() {
        let src = "contract T { function f() public { g(); h.k(); } }";
        let f = extract(src);
        assert!(
            f.references.iter().any(|r| r.name == "g"),
            "refs: {:?}",
            f.references
        );
        assert!(
            f.references
                .iter()
                .any(|r| r.name == "k" && r.receiver_hint == "h"),
            "refs: {:?}",
            f.references
        );
    }

    /// WS16 (b): a library's functions are marked; a contract's are not.
    #[test]
    fn library_functions_are_marked() {
        let f = extract(
            "library L { function a() internal {} }\ncontract C { function b() public {} }\n",
        );
        let marked: Vec<(&str, bool)> = f
            .definitions
            .iter()
            .map(|d| {
                (
                    d.qualified_name.as_str(),
                    d.attributes.iter().any(|a| a == LIBRARY_MEMBER),
                )
            })
            .collect();
        assert_eq!(marked, vec![("L.a", true), ("C.b", false)]);
    }

    #[test]
    fn new_and_base_constructor_invocations_call_constructors() {
        let f = extract(
            "contract B { constructor(uint x) {} }\n\
             contract C is B { constructor(uint y) B(y) onlyOwner {} function m() public { C c = new C(1); uint[] memory a = new uint[](3); } }",
        );
        let refs: Vec<(&str, &str, bool)> = f
            .references
            .iter()
            .map(|r| (r.name.as_str(), r.receiver_hint.as_str(), r.typed_receiver))
            .collect();
        assert!(refs.contains(&("constructor", "B", true)), "{refs:?}");
        assert!(refs.contains(&("constructor", "C", true)), "{refs:?}");
        // A modifier is not a base, and `new uint[]` no contract.
        assert!(refs.contains(&("onlyOwner", "", false)), "{refs:?}");
        assert_eq!(refs.len(), 3, "{refs:?}");
    }

    /// `fallback`, `receive` and the unnamed function of 0.4 are functions
    /// of the contract, with their visibility and modifiers.
    #[test]
    fn fallback_and_receive_are_functions() {
        let f = extract(
            "contract C { fallback() external lock { g(); } receive() external payable {} }\n\
             contract Old { function() public payable {} }\n",
        );
        let defs: Vec<(&str, &str)> = f
            .definitions
            .iter()
            .map(|d| (d.qualified_name.as_str(), d.visibility.as_str()))
            .collect();
        assert_eq!(
            defs,
            vec![
                ("C.fallback", "external"),
                ("C.receive", "external"),
                ("Old.fallback", "public"),
            ]
        );
        let refs: Vec<&str> = f.references.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(refs, vec!["lock", "g"]);
    }

    /// The definitions named `qn` and whether each is tagged `abstract`.
    fn abstract_tags(f: &FileFacts, qn: &str) -> Vec<bool> {
        f.definitions
            .iter()
            .filter(|d| d.qualified_name == qn)
            .map(|d| d.attributes.iter().any(|a| a == "abstract"))
            .collect()
    }

    // WS22 gap 7: an interface function, or an abstract contract's
    // unimplemented one, is a declaration.
    #[test]
    fn bodiless_functions_are_tagged_abstract() {
        let f = extract(
            "interface I { function a() external; }\nabstract contract K { function b() public virtual; function c() public {} }\n",
        );
        assert_eq!(abstract_tags(&f, "I.a"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.b"), vec![true]);
        assert_eq!(abstract_tags(&f, "K.c"), vec![false]);
    }
}
