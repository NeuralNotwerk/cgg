//! What an Apex file declares and calls, with the types written in it
//! ([`crate::FileFacts::apex`]). `cgg_resolve::apex_types` reads the files
//! of a tree together and settles each call by the declared types.
//!
//! Apex compares names ignoring case. The names here that are only
//! compared are in lower case; those of classes, functions and types keep
//! their spelling.

use serde::{Deserialize, Serialize};

/// A type as written: `Map<Id, List<Outer.Inner>>`. An array is a `List`,
/// `void` and a type that could not be read have an empty name.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexType {
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<ApexType>,
}

/// An expression of [`ApexFacts::exprs`]; a `u32` is another's index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApexExpr {
    Name(String),
    This,
    Super,
    Member(u32, String),
    /// `on.name(args)`, or `name(args)`.
    Call {
        on: Option<u32>,
        name: String,
        args: Vec<u32>,
    },
    Index(u32),
    New(ApexType, Vec<u32>),
    /// `this(…)`, or `super(…)`.
    Construct {
        of_base: bool,
        args: Vec<u32>,
    },
    /// A value of a type plain from its form: a cast, a literal, `a == b`.
    Value(ApexType),
    /// `[SELECT … FROM T]`: a list of them, one of them, or a count.
    Query(ApexType),
    Null,
    /// `c ? a : b`, `a ?? b`.
    Either(u32, u32),
    /// `a + b`, `a - b`, ….
    Arithmetic(u32, u32),
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApexClassKind {
    Class,
    Interface,
    Enum,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexClass {
    /// `Outer.Inner`.
    pub path: String,
    pub kind: ApexClassKind,
    pub start_byte: u32,
    pub end_byte: u32,
    /// The superclass, then the interfaces.
    pub bases: Vec<ApexType>,
    /// The first of [`Self::bases`] is a superclass.
    pub extends: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexFunction {
    /// The definition's start byte.
    pub start_byte: u32,
    /// The class around it, an index of [`ApexFacts::classes`].
    pub owner: Option<u32>,
    pub name: String,
    pub constructor: bool,
    pub is_static: bool,
    pub params: Vec<ApexType>,
    pub returns: ApexType,
}

/// A field, a property or an enum's constant.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexField {
    pub owner: u32,
    pub name: String,
    pub ty: ApexType,
}

/// A parameter or a local, and the span it is in scope in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexLocal {
    pub name: String,
    pub ty: ApexType,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// One reference: where it is, the name it was recorded under in lower
/// case, and its expression. In the order the references were recorded.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexSite {
    pub site_byte: u32,
    pub name: String,
    pub expr: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApexFacts {
    /// Part of the file did not parse: a name it does not declare may have
    /// been declared there.
    pub broken: bool,
    pub classes: Vec<ApexClass>,
    pub functions: Vec<ApexFunction>,
    pub fields: Vec<ApexField>,
    pub locals: Vec<ApexLocal>,
    /// Each expression a call needs, and where it starts.
    pub exprs: Vec<(u32, ApexExpr)>,
    pub sites: Vec<ApexSite>,
}
