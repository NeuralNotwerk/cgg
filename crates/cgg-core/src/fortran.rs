//! What a Fortran file declares ([`crate::FileFacts::fortran`]): its
//! scoping units, the names each one holds, its derived types and the
//! places those names are used. Recorded by the Fortran plugin, every name
//! lower-cased, and read by `cgg_resolve::fortran_names`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A scoping unit, or a construct with names of its own.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FortranScopeKind {
    /// The file itself: its program units.
    #[default]
    File,
    Module,
    /// `submodule (m) s`: see [`FortranScope::ancestor`].
    Submodule,
    Program,
    Procedure,
    /// `module procedure p`, whose arguments the interface declares.
    ModuleProcedure,
    /// A procedure an `interface` block declares.
    InterfaceBody,
    /// `block`, `associate`, a guard of `select type`.
    Block,
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranScope {
    pub kind: FortranScopeKind,
    pub parent: u32,
    pub name: String,
    /// The start byte of the definition the scope is the body of.
    pub def: Option<u32>,
    pub is_function: bool,
    /// Declared with `module` (`module subroutine s()`): in an interface,
    /// a procedure some submodule holds.
    pub separate: bool,
    pub elemental: bool,
    pub dummies: Vec<String>,
    /// The dummy arguments were not all read.
    pub open_dummies: bool,
    /// The function's result variable.
    pub result: String,
    pub names: BTreeMap<String, Vec<FortranEntity>>,
    /// Names assigned through an argument list (`a(i) = 1`): arrays, or
    /// statement functions.
    pub elements: Vec<String>,
    pub uses: Vec<FortranUse>,
    /// `private` with no list.
    pub private: bool,
    pub public_names: Vec<String>,
    pub private_names: Vec<String>,
    /// A file is included, whose declarations are not seen.
    pub includes: bool,
    /// The parser could not read all of it.
    pub broken: bool,
    /// The module and, for a submodule of a submodule, the parent.
    pub ancestor: Option<(String, Option<String>)>,
}

/// `use m, only: a, b => c`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranUse {
    pub module: String,
    /// The names of an `only` list, renamed ones aside.
    pub only: Option<Vec<String>>,
    /// Local name and the module's.
    pub renames: Vec<(String, String)>,
    /// `use, intrinsic`.
    pub intrinsic: bool,
}

/// A declared type: `real`, `type(t)` (`name`), `class(t)` (`class`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranTypeRef {
    /// `integer`, `real`, `complex`, `logical`, `character`, `type`, or
    /// `*` for `class(*)`.
    pub base: String,
    pub name: String,
    pub class: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranVar {
    pub ty: Option<FortranTypeRef>,
    /// Dimensions, `None` where they are not known.
    pub rank: Option<u8>,
    /// An argument list after the name reads this variable: it is an
    /// array, a dummy argument, a pointer or the function's own result. A
    /// plain `real :: f` says what the external function `f` returns.
    pub data: bool,
    pub optional: bool,
    /// What an `associate` name or a `select type` name stands for, where
    /// no type is written.
    pub stands_for: Vec<FortranSeg>,
}

/// What a name is in a scope.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FortranEntity {
    Var(FortranVar),
    /// By index in [`FortranFacts::types`].
    Type(u32),
    /// A procedure written here, by its scope.
    Procedure(u32),
    /// The body an `interface` block gives a procedure written elsewhere.
    Interface(u32),
    /// `interface g`: the procedures it names.
    Generic(Vec<String>),
    /// `external f`, `procedure(iface) :: f`.
    External,
    /// `entry e` of the procedure with this scope.
    Entry(u32),
}

/// `procedure :: name => target`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranBinding {
    pub target: String,
    /// `target` is the interface.
    pub deferred: bool,
    pub nopass: bool,
    /// `pass(arg)`.
    pub pass: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranType {
    pub name: String,
    pub scope: u32,
    pub extends: Option<String>,
    pub components: BTreeMap<String, FortranVar>,
    pub bindings: BTreeMap<String, FortranBinding>,
    /// Generic bindings: the bindings each names.
    pub generics: BTreeMap<String, Vec<String>>,
}

/// A name of a designator (`a%b(i)%c`), and what follows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranSeg {
    pub name: String,
    pub index: FortranIndex,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum FortranIndex {
    #[default]
    None,
    /// Scalars: one element, or a call.
    Scalars,
    /// `(:, 1)`: a section with as many dimensions as there are ranges, the
    /// other subscripts being scalars. Of a scalar, a substring.
    Section(u8),
    /// Subscripts of unknown rank.
    Other,
}

/// An actual argument or an operand, as far as its type shows.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FortranValue {
    Unknown,
    /// A literal scalar of this type.
    Literal(String),
    /// A value of this type, scalar or array.
    Typed(String),
    /// `[a, b]`, by its first element.
    Array(Box<FortranValue>),
    Name(Vec<FortranSeg>),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranArg {
    pub keyword: Option<String>,
    pub value: FortranValue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FortranSiteKind {
    /// `call s(…)`.
    Call,
    /// `f(…)`: a function reference, an array element or a constructor.
    Reference,
    /// A name written as a value: an actual argument, the target of `=>`.
    Value,
    /// What a type or a generic interface names: the procedure is reached
    /// through it.
    Named,
    /// `a .op. b`, `a = b`: `path` is the generic (`operator(+)`).
    Operator,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranSite {
    pub kind: FortranSiteKind,
    pub scope: u32,
    pub byte: u32,
    pub line: u32,
    pub path: Vec<FortranSeg>,
    pub args: Vec<FortranArg>,
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FortranFacts {
    /// The file's own scope first.
    pub scopes: Vec<FortranScope>,
    pub types: Vec<FortranType>,
    pub sites: Vec<FortranSite>,
}
