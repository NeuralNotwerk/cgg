//! What an interface file's names mean ([`crate::FileFacts::idl`]): the
//! exact name each definition answers to and each reference was written
//! with, recorded by the Protobuf, GraphQL, Smithy, OpenAPI and AsyncAPI
//! plugins and read by `cgg_resolve::idl_names`.

use serde::{Deserialize, Serialize};

/// An interface file's names.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdlFacts {
    /// Protobuf's `package`, Smithy's `namespace`; empty elsewhere.
    pub package: String,
    pub names: Vec<IdlName>,
    pub refs: Vec<IdlRef>,
    pub imports: Vec<IdlImport>,
    /// JSON pointers whose value is itself a `$ref` in something that is no
    /// definition (AsyncAPI: a channel's message), and what that names.
    pub links: Vec<(String, String)>,
    /// What [`IdlRef::scope`] counts into.
    pub scopes: Vec<String>,
}

impl IdlFacts {
    /// The number of `scope`, which is most often the last one asked for.
    pub fn scope(&mut self, scope: &str) -> u32 {
        if scope.is_empty() {
            return 0;
        }
        if self.scopes.last().is_none_or(|s| s != scope) {
            self.scopes.push(scope.to_string());
        }
        self.scopes.len() as u32
    }
}

/// A definition's name: `pkg.Outer.Inner` (Protobuf), `ns#Shape` (Smithy),
/// `User` (GraphQL), `/components/schemas/Pet` (a JSON pointer).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdlName {
    pub name: String,
    /// The definition's start byte.
    pub start_byte: u32,
    /// A GraphQL `extend type User`: it adds to the type of that name.
    pub extends: bool,
}

/// A reference: which, as written, and where it is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdlRef {
    /// Its index in [`crate::FileFacts::references`].
    pub at: usize,
    pub written: String,
    /// Protobuf: the package and messages around it (`pkg.Outer`).
    /// GraphQL: `extend` for the name after `extend type`. A number of
    /// [`IdlFacts::scopes`], from 1; 0 is none.
    pub scope: u32,
}

/// A Protobuf `import "a/b.proto"` or a Smithy `use ns#Shape`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdlImport {
    pub path: String,
    /// `import public`: the importing file's importers see it too.
    pub public: bool,
}
