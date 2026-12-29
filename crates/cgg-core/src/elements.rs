//! What a Dart or Swift file declares of types, and the values it reads out
//! of collections and calls methods on: read by `cgg_lang::element_values`,
//! followed by `cgg_resolve::element_values`.

/// No value: nothing is known of it.
pub const EL_NONE: u32 = u32::MAX;

/// A type as the source writes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ElType {
    #[default]
    Unknown,
    /// `A`, `p.A`, `Map<String, A>`; Swift's `[A]` is `Array<A>` and `[K: V]`
    /// `Dictionary<K, V>`.
    Named(String, Vec<ElType>),
    /// Swift `A?`; Dart's is an `A`.
    Optional(Box<ElType>),
    /// By what it returns.
    Function(Box<ElType>),
    /// `(A, b: B)`; a part without a name has an empty one.
    Tuple(Vec<(String, ElType)>),
}

/// A value, by the values it is read off (indexes into
/// [`ElFacts::values`]).
#[derive(Clone, Debug, PartialEq)]
pub enum ElValue {
    /// Of a written type, and the place in [`ElFacts::decls`] of the
    /// declaration it is written in ([`EL_NONE`]: in none).
    Of(ElType, u32),
    /// A closure's parameter or a pattern's variable of a written type.
    Given(ElType, u32),
    /// A name no scope of the function binds, and where it is written.
    Name(String, u32),
    /// `this` in that type.
    This(u32),
    Member(u32, String),
    /// `xs[i]`; `true` for `xs[1...]`.
    Index(u32, bool),
    /// What a `for` loop gives; `true` for `await for`.
    Element(u32, bool),
    /// The part of a tuple or record at a place.
    Part(u32, u32),
    Await(u32),
    /// A callee, what the closure handed to it returns, and the first other
    /// argument; `true` where every argument is a literal or a case, so that
    /// the call is given nothing of the program's.
    Call(u32, u32, u32, bool),
    /// `f<A>`, written in that declaration.
    Applied(u32, Vec<ElType>, u32),
    /// The value an optional holds.
    Unwrap(u32),
    /// `a ?? b`, `c ? a : b`.
    Either(u32, u32),
    /// `[a, b]`; `true` for a set.
    List(Vec<u32>, bool),
    /// `[k: v]`.
    Dict(u32, u32),
    Tuple(Vec<(String, u32)>),
    /// `...xs` in a list.
    Spread(u32),
    /// A closure's parameter: the callee the closure is handed to, its
    /// place, and how many there are.
    Param(u32, u32, u32),
    /// What a callee takes at a place, or under a name when that is not
    /// empty.
    Argument(u32, u32, String),
}

/// Dart's `.name(…)`, written where the value `of` is expected: a member of
/// that value's type.
#[derive(Clone, Debug, PartialEq)]
pub struct ElShorthand {
    pub site_byte: u32,
    pub site_line: u32,
    pub name: String,
    pub of: u32,
}

/// `v.name()`, `v` being the value `on`.
#[derive(Clone, Debug, PartialEq)]
pub struct ElSite {
    pub site_byte: u32,
    pub name: String,
    /// How many calls of the name inside this one start at the same byte.
    pub inner: u32,
    pub on: u32,
    /// `v` was read out of a collection. Another one only tells that it is
    /// of a type from outside the tree.
    pub element: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElDecl {
    /// Its full path; empty for an extension of a type written with
    /// arguments, or of a Dart one.
    pub name: String,
    pub params: Vec<(String, ElType)>,
    /// What an extension extends.
    pub on: ElType,
    pub bases: Vec<ElType>,
    /// The fields, getters and methods whose type is written. A method is a
    /// [`ElType::Function`].
    pub members: Vec<(String, ElType)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ElFacts {
    /// Each value stands after those it is read off.
    pub values: Vec<ElValue>,
    pub sites: Vec<ElSite>,
    pub shorthands: Vec<ElShorthand>,
    pub decls: Vec<ElDecl>,
    /// `typedef As = List<A>;`: name (in Swift its path), parameters, type.
    pub aliases: Vec<(String, Vec<String>, ElType)>,
    /// Dart's `class App = B with M;`, whose constructors are `B`'s.
    pub applications: Vec<(String, ElType)>,
    /// The functions and variables of the file's level.
    pub globals: Vec<(String, ElType)>,
}
