//! What a TypeScript file declares of types, and the values it calls methods
//! on: read by `cgg_lang::ts_values`, followed by `cgg_resolve::ts_values`.

/// No value: nothing is known of it.
pub const TS_NONE: u32 = u32::MAX;

/// A type as the source writes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TsType {
    /// One that is not followed: `any`, `keyof T`.
    #[default]
    Unknown,
    /// `string`, `number`, `boolean`.
    Primitive,
    /// `'a'`, `1`, `true`: as written, a string in single quotes.
    Literal(String),
    /// `A`, `ns.A`, `Map<string, A>`.
    Named(String, Vec<TsType>),
    /// `A[]`.
    Array(Box<TsType>),
    /// `[A, B]`.
    Tuple(Vec<TsType>),
    /// `{ items: A[] }`.
    Object(Vec<(String, TsType)>),
    /// `(x: number) => A`, by what it returns and is given; the parameters
    /// after the last one of a known type are left out.
    Function(Box<TsType>, Vec<TsType>),
    /// `(x: unknown) => x is A`.
    Guard(Box<TsType>),
    /// `A | B`, without `null` and `undefined`.
    Union(Vec<TsType>),
    /// `A & B`.
    Both(Vec<TsType>),
    /// The type parameter at this place of the class, interface or alias
    /// around, with its bound.
    Param(u32, Box<TsType>),
}

/// A value, by the values it is read off (indexes into
/// [`TsFacts::values`]).
#[derive(Clone, Debug, PartialEq)]
pub enum TsValue {
    /// `null`, `undefined`.
    Null,
    /// Of a written type.
    Of(TsType),
    /// A name no scope of the file binds, or a class, an import.
    Global(String),
    /// `this` in a member of the class at this place of
    /// [`TsFacts::classes`]; whether in a static one.
    This(u32, bool),
    Member(u32, String),
    /// `xs[i]`; the index when it is a number.
    Index(u32, Option<u32>),
    /// What `for … of` gives.
    Element(u32),
    /// The part of an array pattern at an index.
    Part(u32, u32),
    /// A new array of the elements: `[...xs]`.
    Copy(u32),
    Await(u32),
    /// A callee and its arguments.
    Call(u32, Vec<u32>),
    /// `new Set(xs)`: the type as written, and the first argument.
    New(TsType, u32),
    /// A function by what it returns.
    Function(u32),
    /// What an `async` function without a written type returns.
    Promised(u32),
    /// Parameter `.2` of the function that is argument `.1` of a call of
    /// `.0`, or of the function `.0` itself with [`TS_NONE`].
    Param(u32, u32, u32),
    /// The value where a test of it holds, or does not.
    Tested(u32, Box<TsTest>, bool),
    /// `a ?? b`, `c ? a : b`.
    Either(u32, u32),
    /// `[a, b]`.
    List(Vec<u32>),
}

/// What a condition says of a value.
#[derive(Clone, Debug, PartialEq)]
pub enum TsTest {
    /// `x instanceof A`.
    Is(TsType),
    /// `isA(x)`, by the function.
    Passes(u32),
    /// `x.kind === 'a'`: the member and the literal, as
    /// [`TsType::Literal`], or the path of an enum's member.
    Member(String, String),
    /// `if (x.ok)`.
    Truthy(String),
    /// `Array.isArray(x)`.
    Array,
    /// `typeof x === 'string'`.
    Typeof(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct TsMember {
    pub name: String,
    /// A method's is a [`TsType::Function`].
    pub ty: TsType,
    pub is_static: bool,
}

/// A class or an interface.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TsClass {
    pub name: String,
    /// Declared at the file's level, where other code can name it.
    pub top: bool,
    pub members: Vec<TsMember>,
    /// The bases written with type arguments, or that may leave out some.
    pub bases: Vec<TsType>,
    /// What each type parameter is when it is not given.
    pub defaults: Vec<TsType>,
    /// The types of its constructor's parameters, as
    /// [`TsType::Function`]'s.
    pub given: Vec<TsType>,
}

/// An object literal with functions of its own, handed to a call.
#[derive(Clone, Debug, PartialEq)]
pub struct TsObject {
    /// The function called, or the class constructed.
    pub callee: u32,
    pub constructed: bool,
    /// The argument it is or is in.
    pub arg: u32,
    /// The keys that lead to it there, an empty one for an element.
    pub path: Vec<String>,
    /// The start bytes of its members' definitions, ascending.
    pub members: Vec<u32>,
}

/// `v.name()`, `v` being the value `on`.
#[derive(Clone, Debug, PartialEq)]
pub struct TsSite {
    pub site_byte: u32,
    pub name: String,
    pub on: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TsFacts {
    /// Each value stands after those it is read off.
    pub values: Vec<TsValue>,
    pub sites: Vec<TsSite>,
    pub objects: Vec<TsObject>,
    pub classes: Vec<TsClass>,
    /// `type As = A[]`, at the file's level.
    pub aliases: Vec<(String, TsType)>,
    /// The functions and variables of the file's level whose type is
    /// written.
    pub values_named: Vec<(String, TsType)>,
    /// Every type name the file declares or imports.
    pub type_names: Vec<String>,
    /// The type parameters it declares.
    pub type_params: Vec<String>,
}
