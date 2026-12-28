//! What a C# file declares and the values it calls methods on, for
//! `cgg_resolve::cs_values`.

use serde::{Deserialize, Serialize};

/// No value: something the walk does not read, whose type is unknown.
pub const CS_NONE: u32 = u32::MAX;

/// A type as written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CsType {
    /// `var`, `dynamic`, or a form that is not read.
    #[default]
    Unknown,
    /// A dotted name, with its last part's type arguments.
    Named(String, Vec<CsType>),
    /// The type parameter of this position, of the declaring type.
    OfType(u32),
    /// The same, of the method.
    OfMethod(u32),
    Array(Box<CsType>),
    /// A tuple's elements, each with its name or `""`.
    Tuple(Vec<(String, CsType)>),
}

/// A type declaration, one part of a `partial` one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsDecl {
    /// As in [`crate::ClassDecl::class_qn`].
    pub qn: String,
    /// The declaration this one is written in.
    pub outer: Option<u32>,
    /// The type parameters, each with what it must be.
    pub params: Vec<CsType>,
    pub bases: Vec<CsType>,
    pub kind: CsKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsKind {
    Type,
    Enum,
    /// The one member, `Invoke`, is its signature.
    Delegate,
}

/// A member of a type. An indexer is named `[]`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsMember {
    /// Its [`CsDecl`].
    pub owner: u32,
    pub name: String,
    /// The type of a field or property, what a method returns.
    pub ty: CsType,
    /// `None` for a field or property.
    pub method: Option<CsMethod>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsMethod {
    pub params: Vec<CsType>,
    /// How many of them a call must give.
    pub required: u32,
    /// The last is `params`.
    pub variadic: bool,
    pub type_params: u32,
    /// Its first parameter is `this`.
    pub extension: bool,
}

/// A value, by the values it is read off; those come before it in
/// [`CsFacts::values`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CsValue {
    Null,
    /// A value of a written type, or the type itself.
    Of(CsType),
    /// A dotted name no local has: a member of a type around, or a type.
    Name(String),
    This,
    Base,
    /// `v.name`
    Member(u32, String),
    /// What is called in `v.M<T>(a, b)`; without `v`, a method of a type
    /// around.
    Callee {
        on: Option<u32>,
        name: String,
        type_args: Vec<CsType>,
        /// The arguments; [`CS_NONE`] for one that is not known, a lambda
        /// among them.
        args: Vec<u32>,
    },
    /// The result of a [`CsValue::Callee`], and what the lambdas passed
    /// return, by argument.
    Call(u32, Vec<(u32, u32)>),
    /// The parameter `.2` of the lambda passed as argument `.1`.
    LambdaParam(u32, u32, u32),
    /// `out var x`, by the callee and argument.
    Out(u32, u32),
    /// A local function, by what it returns.
    Function(CsType),
    /// `f()` for a value `f`.
    Invoke(u32),
    /// `v[i]`
    Index(u32),
    /// An element of what `foreach` or a query runs over.
    Element(u32),
    Await(u32),
    /// `a ?? b`, `c ? a : b`
    Either(u32, u32),
    /// One part of a deconstructed value.
    Part(u32, u32),
    /// A sequence of such values.
    Many(u32),
    /// `(Name: a, b)` and `new { Name = a, x.B }`, each part by its name,
    /// or `""`.
    Tuple(Vec<(String, u32)>),
}

/// A method call on a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsSite {
    pub site_byte: u32,
    pub name: String,
    pub on: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CsFacts {
    pub decls: Vec<CsDecl>,
    pub members: Vec<CsMember>,
    /// Each with the declaration it is written in, or [`CS_NONE`].
    pub values: Vec<(u32, CsValue)>,
    /// In source order; of those that start together, the innermost first.
    pub sites: Vec<CsSite>,
    /// Where a call of a member of the type around writes type arguments
    /// (`Gen<int>()`, `this.Gen<int>()`): it is to a method, for a delegate
    /// takes none. Sorted.
    pub generic_calls: Vec<u32>,
}
