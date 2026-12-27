//! What a Lean 4 file declares and names, for `cgg_resolve::lean_names`.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanFacts {
    /// The namespaces a name is looked up in, by index.
    pub scopes: Vec<LeanScope>,
    /// One per definition of the file, in the order of
    /// `FileFacts::definitions`.
    pub decls: Vec<LeanDecl>,
    pub sites: Vec<LeanSite>,
    /// `export A (x)` in namespace `N`: `(N.x, A.x, scope)`.
    pub exports: Vec<(String, String, u32)>,
}

/// Where a declaration stands: its namespace and the `open`s in force.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanScope {
    /// `A.B`; empty at the root.
    pub namespace: String,
    pub opens: Vec<LeanOpen>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanOpen {
    pub namespace: String,
    /// Only the names in `names` are open: `open A (x)`.
    pub partial: bool,
    /// `(name, written)`: `open A (x)`, `open A renaming x → y`.
    pub names: Vec<(String, String)>,
    /// `open A hiding x`, and the old names of a `renaming`.
    pub hiding: Vec<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LeanDeclKind {
    /// `def`, `theorem`, `instance`, …
    #[default]
    Value,
    /// `structure`, `class`, `inductive`.
    Type,
    Constructor,
    Field,
    /// A `where` or `let rec` function, named only inside its parent.
    Local,
    /// The word a `macro` or `elab` defines.
    Token,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanDecl {
    pub kind: LeanDeclKind,
    pub scope: u32,
    /// The command it is declared by; those of one `mutual` block agree.
    pub group: u32,
    /// What applying it gives; for a [`LeanDeclKind::Token`], its syntax
    /// category (`tactic`, `term`, …).
    pub result: LeanType,
    /// What a structure `extends`.
    pub parents: Vec<String>,
    /// The type an `abbrev` or `def` stands for, if it is one.
    pub unfolds: Option<String>,
}

/// A type, as far as its written head says.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeanType {
    #[default]
    Unknown,
    /// `P` of `P α`.
    Named(String),
    /// The type of a value.
    Of(Box<LeanExpr>),
    /// A type that no name heads (`a → b`, `a + b`).
    Other,
}

/// `parts` read one after the other from `head`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanExpr {
    pub head: LeanHead,
    pub parts: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LeanHead {
    /// The first parts are the path of a declaration.
    #[default]
    Global,
    /// The parts are members of a value of this type.
    Member(LeanType),
    /// The definition of the file at this index (a `where` function).
    Def(u32),
}

/// How a name is used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LeanUse {
    #[default]
    Value,
    /// In a pattern, where a name that is no constructor is a new variable.
    Pattern,
    /// In a signature: the types and predicates the declaration is about.
    Signature,
    /// `.name`, a member of the type expected there.
    Dot,
    /// The first word of a tactic.
    Tactic,
    /// `@[implemented_by f]`.
    Attribute,
}

/// A name, or a path of names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LeanSite {
    /// The index of the definition it is written in.
    pub owner: Option<u32>,
    pub scope: u32,
    pub group: u32,
    pub line: u32,
    pub how: LeanUse,
    pub head: LeanHead,
    /// Each name with its byte.
    pub parts: Vec<(String, u32)>,
}
