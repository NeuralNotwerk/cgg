//! What a QL file declares and imports ([`crate::FileFacts::ql`]), by the
//! module each thing is written in: recorded by the QL plugin, read by
//! `cgg_resolve::ql_modules`.

use serde::{Deserialize, Serialize};

/// A QL file's modules, imports and declarations.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QlFacts {
    /// The modules of the file; the first is the file itself.
    pub modules: Vec<QlModule>,
    pub imports: Vec<QlImport>,
    pub classes: Vec<QlClass>,
    pub predicates: Vec<QlPredicate>,
}

/// A `module M { … }`, or `module N = M<…>;`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QlModule {
    pub name: String,
    /// The module around it, by index; the file itself is its own.
    pub parent: u32,
    /// The span of its declaration.
    pub start_byte: u32,
    pub end_byte: u32,
    /// `module N = M<…>;`: the module it names, without arguments.
    pub alias_of: Option<String>,
    /// The module parameters, which hide what is declared further out.
    pub params: Vec<String>,
    pub private: bool,
}

/// An `import`, in the module (by index) it is written in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QlImport {
    pub module: u32,
    /// As written, without arguments: `a.b.C`, `C::Inner`.
    pub path: String,
    /// `as D`: the names are reached through `D` only.
    pub alias: Option<String>,
    pub private: bool,
}

/// A class, a `class A = B;`, or a `newtype`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QlClass {
    pub module: u32,
    pub name: String,
    /// The types it `extends` as written, without arguments; for an alias,
    /// the type it stands for.
    pub bases: Vec<String>,
    /// The types it is an `instanceof`: `x.p()` does not reach their
    /// members, `this.p()` in the characteristic predicate does.
    pub instance_of: Vec<String>,
    pub alias: bool,
    pub private: bool,
    /// The span of its declaration.
    pub start_byte: u32,
    pub end_byte: u32,
}

/// A predicate, by the definition's start byte.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QlPredicate {
    pub module: u32,
    /// The class it is a member of, by index in [`QlFacts::classes`].
    pub class: Option<u32>,
    pub name: String,
    pub arity: u32,
    pub start_byte: u32,
    pub private: bool,
}
