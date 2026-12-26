//! What a Nix file's names and attribute sets hold
//! ([`crate::FileFacts::nix`]): recorded by the Nix plugin with every name
//! already looked up in its scope, read by `cgg_resolve::nix_sets`.

use serde::{Deserialize, Serialize};

/// A Nix expression, as far as it says which function or set it is. A `u32`
/// is another expression's index in [`NixFacts::exprs`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NixExpr {
    /// A value nothing here follows.
    Unknown,
    /// A value that is neither a function nor a set (a string, a list).
    Other,
    /// What another expression is.
    Alias(u32),
    /// `x: …`, `{ a, b }: …`.
    Lambda {
        /// The start byte of the definition it is the function of, itself or
        /// as what an outer parameter list returns (`f = a: b: …`).
        def: Option<u32>,
        body: u32,
        /// It is the whole body of another one: the `prev: …` of
        /// `final: prev: …`.
        curried: bool,
    },
    /// `{ … }`, its attributes by name; `open` when one's name is computed.
    Set {
        attrs: Vec<(String, u32)>,
        open: bool,
    },
    /// `e.name`.
    Select(u32, String),
    /// `(e.name) or d`: the first is the selection.
    OrElse(u32, u32),
    /// The two branches of an `if`.
    Either(u32, u32),
    /// `f x`.
    Apply(u32),
    /// `a // b`.
    Update(u32, u32),
    /// `import e`.
    Import(u32),
    /// `./a.nix`, as written.
    Path(String),
    /// The parameter `x` of the lambda `x: …`, and its name.
    Param(u32, String),
    /// A name of the lambda `args@{ a, … }: …`'s parameter.
    Formal(u32, String),
    /// A name no scope binds, under the sets of the enclosing `with`s,
    /// innermost first.
    With(Vec<u32>, String),
    /// `builtins`, and a name nothing binds (`map`, `toString`).
    Builtin,
}

/// A place that names a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixSite {
    pub site_byte: u32,
    pub site_line: u32,
    /// The name as written last (`f` of `lib.f`); empty for a file.
    pub name: String,
    pub expr: u32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NixFacts {
    pub exprs: Vec<NixExpr>,
    /// The file's own expression.
    pub root: u32,
    /// The callee of each call, by the call's site byte, in order.
    pub calls: Vec<(u32, u32)>,
    /// The paths handed to what loads a file: `import ./a.nix`,
    /// `callPackage ./p.nix { }`, `imports = [ ./m.nix ]`.
    pub loads: Vec<NixSite>,
    /// The names used as values (`map f xs`, `inherit f;`). Recorded only
    /// when the run asks for reference sites.
    pub reads: Vec<NixSite>,
}
