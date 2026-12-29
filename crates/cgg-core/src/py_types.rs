//! What a Python file declares and the values it calls methods on, for
//! `cgg_resolve::py_values`.

use serde::{Deserialize, Serialize};

/// No value: something the walk does not read, whose type is unknown.
pub const PY_NONE: u32 = u32::MAX;

/// An annotation as written.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PyType {
    /// A form that is not read.
    #[default]
    Unknown,
    /// `None`
    Null,
    /// A dotted name and what stands in its brackets; `'T` for a type
    /// parameter of the class around it (`class Box[T]`).
    Named(String, Vec<PyType>),
    /// `A | B`
    Union(Vec<PyType>),
    /// `[A, B]` in the brackets of a `Callable`.
    List(Vec<PyType>),
    /// The `...` of `tuple[A, ...]`.
    Ellipsis,
}

/// A value, by the values it is read off; those come before it in
/// [`PyValues::values`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PyValue {
    Null,
    /// A value of an annotated type.
    Of(PyType),
    /// A literal, or what a comparison gives, by the built-in's name.
    Literal(String),
    /// A name of the module, or a built-in's.
    Name(String),
    /// `from spec import orig` in a function; `import spec` where `orig`
    /// is empty.
    Import(String, String),
    /// `self` in a method of this class ([`PyValues::classes`]).
    This(u32),
    /// `cls` there.
    Class(u32),
    /// `super()` there.
    Super(u32),
    /// `v.name`
    Member(u32, String),
    /// `v(a, b)`, with every argument ([`PY_NONE`] for one that is not
    /// known), and whether those with no keyword come in order.
    Call(u32, Vec<u32>),
    /// `v[i]`, by a literal index where there is one.
    Index(u32, Option<i32>),
    /// `v[a:b]`
    Slice(u32),
    /// What `for` gives, and `async for`.
    Element(u32),
    AsyncElement(u32),
    Await(u32),
    /// What `with v as x` binds, and `async with`.
    Entered(u32),
    AsyncEntered(u32),
    /// One part of an unpacked value.
    Part(u32, u32),
    /// Any of these.
    Either(Vec<u32>),
    Tuple(Vec<u32>),
    /// A `list` or `set` of such values, written out or by a
    /// comprehension.
    Many(String, u32),
    /// A dictionary of such keys and values.
    Dict(u32, u32),
    /// `v` after `v += …`.
    Augmented(u32),
    /// `v`, which tests found to be none of these. With none of them the
    /// tests say something that is not read: `v` may be less than it was
    /// declared to be.
    Except(u32, Vec<u32>),
    /// The second, or the first where that is not known: an attribute, by
    /// what the function gave it just before and by what the class gives it;
    /// a parameter, by its annotation and by what it was given since.
    Given(u32, u32),
    /// What `f(x)` tells of `x` where it is true, by the `TypeIs` or
    /// `TypeGuard` that `f` is declared to return; `false` for where it is
    /// not true, of which only a `TypeIs` tells.
    Asked(u32, bool),
    /// `Box[A]()`: a value of this type, or of that call.
    Made(PyType, u32),
}

/// A field, by its annotation or by what it is given.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PyField {
    pub name: String,
    pub is: PyHeld,
    /// Written in the class body: a value there may be a descriptor.
    pub in_body: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PyHeld {
    Written(PyType),
    Value(u32),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PyClass {
    /// Its dotted path below the module.
    pub path: String,
    /// The class it is written in.
    pub outer: Option<u32>,
    /// Written in a function: no name of the module leads to it.
    pub local: bool,
    pub bases: Vec<PyType>,
    /// Its type parameters, written `class Box[T]`.
    pub params: Vec<String>,
    pub fields: Vec<PyField>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PyFunction {
    pub name: String,
    /// The class whose body holds it.
    pub class: Option<u32>,
    /// Where its definition starts ([`crate::DefRecord::start_byte`]).
    pub start_byte: u32,
    pub returns: PyType,
    pub is_async: bool,
    /// Every `return` gives `self`, or in a classmethod `cls(…)`.
    pub returns_self: bool,
    /// Its decorators, by their last names.
    pub decorators: Vec<String>,
}

/// A name of the module, by what it is bound to there.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PyBound {
    Class(u32),
    Function(u32),
    /// `from spec import orig`; `import spec` where `orig` is empty.
    Import(String, String),
    Written(PyType),
    Value(u32),
    /// A value that another has replaced when the module has run.
    Before(u32),
}

/// A method call on a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PySite {
    pub site_byte: u32,
    pub name: String,
    pub on: u32,
    /// `on` is what an `isinstance` before it tells.
    pub checked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PyValues {
    pub classes: Vec<PyClass>,
    pub functions: Vec<PyFunction>,
    pub bound: Vec<(String, PyBound)>,
    pub values: Vec<PyValue>,
    /// In source order; of those that start together, the outermost first.
    pub sites: Vec<PySite>,
    /// Attributes the file assigns on something other than `self`.
    pub assigned: Vec<String>,
    /// Those of them it assigns on a name it imports, that name's value and
    /// the one it is given.
    pub patched: Vec<(String, u32, u32)>,
    /// The modules of `from m import *`.
    pub stars: Vec<String>,
}
