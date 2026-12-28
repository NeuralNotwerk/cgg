//! What a Java or Groovy file declares and calls, with the types written in it
//! ([`crate::FileFacts::java`]). `cgg_resolve::java_types` reads the files
//! of a tree together and settles the calls on a value whose type only
//! other declarations tell: a chain, an element, a lambda's parameter.
//!
//! A name is a `u32`, its place in [`JavaFacts::names`]; 0 is the empty
//! one. So are a type ([`JavaFacts::types`]) and an expression
//! ([`JavaFacts::exprs`]).

use serde::{Deserialize, Serialize};

/// No expression, type or class.
pub const NONE: u32 = u32::MAX;

/// A type as written: `Map<String, List<Outer.Inner>>[]`. One that could
/// not be read, `var` and `?` have the empty name; `? extends T` is `T`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaType {
    pub name: u32,
    pub args: Vec<JavaType>,
    pub dims: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavaExpr {
    Name(u32),
    /// `this`; `T.this` with the name.
    This(u32),
    Super,
    Member(u32, u32),
    /// `on.name(args)`, or `name(args)` with [`NONE`]. The arguments are
    /// `count` entries of [`JavaFacts::args`] from `args` on.
    Call {
        on: u32,
        name: u32,
        args: u32,
        count: u16,
    },
    Index(u32),
    New {
        ty: u32,
        args: u32,
        count: u16,
    },
    /// The class written with `new T() { … }`.
    Anonymous(u32),
    /// A value of a type plain from its form: a cast, a literal.
    Value(u32),
    /// A type where a value could stand: `Outer.Inner::m`.
    Type(u32),
    /// `T.class`.
    ClassOf(u32),
    /// `c ? a : b`.
    Either(u32, u32),
    /// `a + b`, `a * b`.
    Sum(u32, u32),
    /// An entry of [`JavaFacts::lambdas`].
    Lambda(u32),
    /// `on::name`; `T::new` with the empty name.
    MethodRef(u32, u32),
    /// Groovy `xs*`: each element of a collection.
    Each(u32),
    /// Groovy `[a, b]`: a list of `count` entries of [`JavaFacts::args`].
    List {
        args: u32,
        count: u16,
    },
    /// Groovy `[a: b]`: keys and values in turn, as [`Self::List`] has them.
    Map {
        args: u32,
        count: u16,
    },
    Null,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavaClassKind {
    /// A class, a record.
    Class,
    Interface,
    Enum,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaClass {
    /// Empty for an anonymous class and for a Groovy script's own.
    pub name: u32,
    /// The class around it, else [`NONE`].
    pub outer: u32,
    pub kind: JavaClassKind,
    /// 0 to 0 for one Lombok generates.
    pub start_byte: u32,
    pub end_byte: u32,
    /// The superclass, then the interfaces.
    pub bases: Vec<u32>,
    /// The first of [`Self::bases`] is a superclass.
    pub extends: bool,
    /// Its type parameters: entries of [`JavaFacts::params`].
    pub params: (u32, u32),
}

/// A type parameter, in scope in the declaration it belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaTypeParam {
    pub name: u32,
    /// The first type it is bounded by, else [`NONE`].
    pub bound: u32,
    pub start_byte: u32,
    pub end_byte: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaFunction {
    /// The definition's start byte.
    pub start_byte: u32,
    pub owner: u32,
    pub name: u32,
    pub constructor: bool,
    pub is_static: bool,
    /// An interface's or an `abstract` one, without a body.
    pub declared_only: bool,
    pub varargs: bool,
    pub params: Vec<u32>,
    pub returns: u32,
}

/// A field, a record's component or an enum's constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaField {
    pub owner: u32,
    pub name: u32,
    /// [`NONE`] for an enum's constant: a value of the enum.
    pub ty: u32,
}

/// What gives a local its type.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavaBinding {
    Type(u32),
    /// `var x = e`.
    Value(u32),
    /// `for (var x : e)`.
    Element(u32),
    /// A lambda's untyped parameter, by the lambda and its place.
    Param(u32, u16),
    /// Groovy, a variable that may hold any of these values where it is
    /// read: as many entries of [`JavaFacts::args`] from the first on.
    AnyOf(u32, u16),
    Unknown,
}

/// A parameter or a local, and the span it is in scope in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaLocal {
    pub name: u32,
    pub of: JavaBinding,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// What a lambda is given to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JavaTarget {
    /// The argument of this call or construction at this place.
    Argument(u32, u16),
    /// A variable or a result of this type.
    Type(u32),
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaLambda {
    pub start_byte: u32,
    pub end_byte: u32,
    /// Groovy `x.with { … }`: `x`, whose methods a bare call in the
    /// closure names first; else [`NONE`].
    pub delegate: u32,
    /// How many parameters it has.
    pub count: u16,
    pub target: JavaTarget,
    /// The expressions it returns the value of.
    pub returns: Vec<u32>,
}

/// One call: where it is, and its expression. In the order the references
/// were recorded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaSite {
    pub site_byte: u32,
    pub expr: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaImport {
    pub path: String,
    /// `import path.*`.
    pub star: bool,
    pub is_static: bool,
    /// Groovy `import a.B as C`.
    pub alias: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JavaFacts {
    /// Part of the file did not parse: a name it does not declare may have
    /// been declared there.
    pub broken: bool,
    /// A Groovy file.
    pub groovy: bool,
    pub package: String,
    pub imports: Vec<JavaImport>,
    pub names: Vec<String>,
    pub types: Vec<JavaType>,
    pub classes: Vec<JavaClass>,
    pub params: Vec<JavaTypeParam>,
    pub functions: Vec<JavaFunction>,
    pub fields: Vec<JavaField>,
    pub locals: Vec<JavaLocal>,
    pub lambdas: Vec<JavaLambda>,
    /// Each expression, and where it starts.
    pub exprs: Vec<(u32, JavaExpr)>,
    pub args: Vec<u32>,
    /// A call given as an argument, with the call it is given to and its
    /// place: `Collectors.toList()` in `collect(…)`. By the first.
    pub nested: Vec<(u32, u32, u16)>,
    pub sites: Vec<JavaSite>,
    /// The Groovy classes whose methods the file lends to values of other
    /// types: `use(C) { … }`, `T.mixin(C)`, `@Category(T) class C`.
    pub lent: Vec<u32>,
}

/// The argument count of a call that spreads a list into its arguments.
pub const ANY_COUNT: u16 = u16::MAX;

impl JavaFacts {
    pub fn name(&self, i: u32) -> &str {
        self.names.get(i as usize).map_or("", String::as_str)
    }

    pub fn args_of(&self, from: u32, count: u16) -> &[u32] {
        let from = from as usize;
        self.args
            .get(from..from + usize::from(count))
            .unwrap_or(&[])
    }
}
