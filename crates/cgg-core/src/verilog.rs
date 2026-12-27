//! What the Verilog plugin records for `cgg_resolve::verilog`.

use serde::{Deserialize, Serialize};

/// The declarations of one Verilog or SystemVerilog file, for
/// `cgg_resolve::verilog`. A scope is named by its index in `scopes`; the
/// first is the file's own.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerilogFacts {
    pub scopes: Vec<VerilogScope>,
    /// Variables, nets, ports, parameters, instances, type names and
    /// prototypes.
    pub objects: Vec<VerilogObject>,
    /// `import p::f;` as `(scope, p, f)`, `import p::*;` with an empty name.
    pub imports: Vec<(u32, String, String)>,
    /// `export p::f;`, the same.
    pub exports: Vec<(u32, String, String)>,
    /// `` `include "f.svh" `` and the scope the text lands in.
    pub includes: Vec<(u32, String)>,
    /// What the call sites are, by `RefRecord::site_byte`.
    pub sites: Vec<VerilogSite>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerilogScopeKind {
    #[default]
    File,
    /// A module, program or primitive.
    Module,
    Interface,
    Package,
    Class,
    /// A task or function with a body.
    Routine,
    /// A block, named or not.
    Block,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerilogScope {
    pub kind: VerilogScopeKind,
    pub name: String,
    /// The scope around it; the file's own is its own.
    pub around: u32,
    /// Byte range of the definition, when it is one.
    pub span: Option<(u32, u32)>,
    /// A class's base; the result type of a routine.
    pub ty: String,
    /// `c` of a body written outside its class (`function int c::f();`).
    pub owner: String,
    /// A `static` method.
    pub fixed: bool,
    /// A method declared `virtual`.
    pub dynamic: bool,
}

/// A declared name and its type: `p::c`, empty for a type of the language
/// (`logic`, a queue's own methods), `?` when it is not known.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerilogObject {
    pub scope: u32,
    pub name: String,
    pub ty: String,
    /// How many indices reach an element of `ty`.
    pub dims: u8,
    pub kind: VerilogObjectKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerilogObjectKind {
    #[default]
    Value,
    /// An instance of the module or interface `ty`.
    Instance,
    /// `typedef ty name;`
    Type,
    /// A routine without a body here (`extern`, `pure virtual`, a DPI
    /// import); `ty` is its result.
    Prototype,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerilogSite {
    pub byte: u32,
    pub scope: u32,
    pub kind: VerilogSiteKind,
    /// The path up to and with the called name.
    pub path: Vec<VerilogPart>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum VerilogSiteKind {
    Instance,
    /// `bind target m u(…);`: an instance in `target`.
    Bind(String),
    Call,
    /// `x = new(…)`; the path is `x`.
    New,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VerilogPart {
    pub name: String,
    /// Written `::` after it.
    pub scoped: bool,
    pub indices: u8,
    pub called: bool,
}
