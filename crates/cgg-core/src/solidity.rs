//! What a Solidity file declares and calls, with the types written in it
//! ([`crate::FileFacts::solidity`]). `cgg_resolve::solidity_types` reads
//! the files of a tree together and settles each call by the declared
//! types, the inheritance order and the imports.

use serde::{Deserialize, Serialize};

/// A type as written, `uint` and `int` spelled in full.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolType {
    /// `uint256`, `address`, `bytes`, `string`, …
    Elem(String),
    /// A contract, struct, enum or value type: `T`, `L.T`.
    Named(String),
    Array(Box<SolType>),
    /// A mapping, by its value type.
    Map(Box<SolType>),
    /// A function type, by what it returns.
    Func(Vec<SolType>),
    Unknown,
}

/// An expression of [`SolidityFacts::exprs`]; a `u32` is another's index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolExpr {
    /// An identifier, `this` and `super` among them.
    Name(String),
    Member(u32, String),
    /// `f(a, b)`, or `f({x: a, y: b})` with the names given.
    Call {
        callee: u32,
        args: Vec<u32>,
        names: Vec<String>,
    },
    Index(u32),
    New(SolType),
    /// `type(T)`.
    MetaType(SolType),
    /// An elementary type used as an expression (`uint256`, `address`).
    TypeName(SolType),
    /// A value of a type plain from its form (`true`, `a == b`).
    Value(SolType),
    /// A decimal number, a hexadecimal one, a string, a `hex"…"`.
    Number,
    HexNumber,
    Text,
    HexText,
    /// `c ? a : b`, `a + b`: the type both sides have.
    Either(u32, u32),
    Tuple(Vec<Option<u32>>),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolContractKind {
    Contract,
    Interface,
    Library,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolContract {
    pub name: String,
    pub kind: SolContractKind,
    pub start_byte: u32,
    pub end_byte: u32,
    /// The bases as written after `is`, in order.
    pub bases: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolFunctionKind {
    Function,
    Modifier,
    Constructor,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolFunction {
    /// The definition's start byte.
    pub start_byte: u32,
    /// The contract around it, an index of [`SolidityFacts::contracts`].
    pub owner: Option<u32>,
    pub name: String,
    pub kind: SolFunctionKind,
    /// Each parameter's name (empty when it has none) and type.
    pub params: Vec<(String, SolType)>,
    pub returns: Vec<SolType>,
    pub private: bool,
    /// It has no body.
    pub is_abstract: bool,
}

/// A state variable, or a constant of the file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolVar {
    pub owner: Option<u32>,
    pub name: String,
    pub ty: SolType,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolStruct {
    pub owner: Option<u32>,
    pub name: String,
    pub fields: Vec<(String, SolType)>,
}

/// An enum or a value type (`type T is uint256`), an event or an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolName {
    pub owner: Option<u32>,
    pub name: String,
    /// The type a value type wraps.
    pub wraps: Option<SolType>,
    /// Whether it names a type.
    pub is_type: bool,
}

/// A parameter or a local, and the span it is in scope in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolLocal {
    pub name: String,
    pub ty: SolType,
    /// `var x = e`: the expression that types it, and which of its values
    /// it takes when it is one of several.
    pub init: Option<(u32, Option<u32>)>,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// `using L for T;`, `using {f, L.g} for T global;`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolUsing {
    pub owner: Option<u32>,
    /// The library whose functions are all attached; empty when
    /// `functions` lists them.
    pub library: String,
    pub functions: Vec<String>,
    /// `None` for `*`.
    pub target: Option<SolType>,
    pub global: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolImport {
    pub path: String,
    /// `import "x" as M`, `import * as M from "x"`.
    pub alias: String,
    /// `import {A, B as C} from "x"`: each name and what it is called here.
    pub names: Vec<(String, String)>,
}

/// What a reference of the file stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SolUse {
    /// The call expression.
    Call(u32),
    /// The constructor a contract's header or a constructor's runs, with
    /// the arguments' expressions.
    BaseConstructor(String),
    Modifier(String),
    /// A function of the same `assembly` block, by where it starts.
    Yul(u32),
}

/// One reference: where it is, the name it was recorded under, and what it
/// is. In the order the references were recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolSite {
    pub site_byte: u32,
    pub name: String,
    pub what: SolUse,
}

/// A place that holds a value which may be a function (`cb = f`, `g(f)`,
/// `this.f.selector`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolValue {
    pub site_line: u32,
    pub site_byte: u32,
    pub expr: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SolidityFacts {
    /// The `x` of the lowest `0.x` its `pragma solidity` admits.
    pub version: Option<u32>,
    pub contracts: Vec<SolContract>,
    pub functions: Vec<SolFunction>,
    pub vars: Vec<SolVar>,
    pub structs: Vec<SolStruct>,
    pub names: Vec<SolName>,
    pub locals: Vec<SolLocal>,
    pub usings: Vec<SolUsing>,
    pub imports: Vec<SolImport>,
    /// Each expression a call needs, and where it starts.
    pub exprs: Vec<(u32, SolExpr)>,
    pub sites: Vec<SolSite>,
    /// Only on a run that draws reference edges.
    pub values: Vec<SolValue>,
}
