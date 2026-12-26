//! What a Starlark file's names hold ([`crate::FileFacts::starlark`]):
//! recorded by the Starlark plugin with every name already looked up in
//! its scope, read by `cgg_resolve::starlark_names`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A Starlark expression, as far as it says which function it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StarExpr {
    /// A value nothing here follows.
    Unknown,
    None,
    /// A value that is no function of the file: a literal, a `lambda`.
    Plain,
    /// A function's parameter, by name.
    Param(String),
    /// A name nothing in the file binds: the build tool's.
    Builtin(String),
    /// A name the file binds, by index in [`StarlarkFacts::vars`].
    Var(u32),
    /// `def`, by start byte.
    Def(u32),
    /// The name a `load` takes out of a file: the load, by index in
    /// [`StarlarkFacts::loads`], and the name in that file.
    Loaded(u32, String),
    /// `import_module("./x.star")`: the file, as an object with its names
    /// for members (Kurtosis), by index in [`StarlarkFacts::modules`].
    Module(u32),
    /// `struct(a = f)`. `open`: also given `**kwargs`.
    Struct {
        members: Vec<(String, StarExpr)>,
        open: bool,
    },
    /// A dict, list or tuple, with the string keys of a dict's entries.
    Table(Vec<(Option<String>, StarExpr)>),
    Member(Box<StarExpr>, String),
    /// `t["k"]`, `t[i]`, or an element a loop takes.
    Index(Box<StarExpr>, Option<String>),
    /// The result of a call.
    Call(Box<StarExpr>),
    /// `lambda x: f(self, x)`, which runs `f`.
    Forward(Box<StarExpr>),
    /// `a if c else b`, `a or b`, `t + u`.
    Choice(Vec<StarExpr>),
}

impl StarExpr {
    /// Whether following it may lead to a function.
    pub fn leads(&self) -> bool {
        match self {
            StarExpr::Unknown | StarExpr::None | StarExpr::Plain => false,
            StarExpr::Param(_) | StarExpr::Builtin(_) => false,
            StarExpr::Var(_)
            | StarExpr::Def(_)
            | StarExpr::Loaded(..)
            | StarExpr::Module(_) => true,
            StarExpr::Struct { members, .. } => members.iter().any(|(_, e)| e.leads()),
            StarExpr::Table(items) => items.iter().any(|(_, e)| e.leads()),
            StarExpr::Member(on, _)
            | StarExpr::Index(on, _)
            | StarExpr::Call(on)
            | StarExpr::Forward(on) => on.leads(),
            StarExpr::Choice(of) => of.iter().any(StarExpr::leads),
        }
    }
}

/// A name of a file or a function, with every value it is given.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarVar {
    /// Bound at the file's own level.
    pub file_level: bool,
    pub values: Vec<StarExpr>,
}

/// A call, or a function read off a value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarSite {
    /// The site and the length of the receiver as its `RefRecord` writes
    /// them: calls of one chain start at one byte.
    pub site_byte: u32,
    pub receiver_len: u32,
    pub line: u32,
    pub callee: StarExpr,
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StarlarkFacts {
    pub vars: Vec<StarVar>,
    /// The file's own names, by index in [`Self::vars`].
    pub names: BTreeMap<String, u32>,
    /// The label of each `load`, and the `site_byte` of its import record.
    pub loads: Vec<(String, u32)>,
    /// The paths `import_module` is given.
    pub modules: Vec<String>,
    /// What each function returns, by the function's start byte.
    pub results: BTreeMap<u32, Vec<StarExpr>>,
    /// The calls [`crate::FileFacts::references`] holds.
    pub calls: Vec<StarSite>,
    /// Calls of an element or a result (`HANDLERS[kind](x)`, `make()(x)`),
    /// which it does not hold.
    pub element_calls: Vec<StarSite>,
    /// Names and members written as values.
    pub values: Vec<StarSite>,
    /// What `struct(k = f)`, a provider's `Info(k = f)` and the dicts such
    /// are made of hold, by key.
    pub members: Vec<(String, StarExpr)>,
    /// The names a `MODULE.bazel` or `WORKSPACE` file gives its repository:
    /// for the repository's own files, and for the others.
    pub own_names: Vec<String>,
    pub public_names: Vec<String>,
}

/// The methods of strings, lists, dicts, sets and depsets: on a value of
/// unknown type, never read as a struct's member.
pub const STARLARK_VALUE_METHODS: &[&str] = &[
    "add",
    "append",
    "capitalize",
    "clear",
    "count",
    "difference",
    "discard",
    "elems",
    "endswith",
    "extend",
    "find",
    "format",
    "get",
    "index",
    "insert",
    "intersection",
    "isalnum",
    "isalpha",
    "isdigit",
    "islower",
    "isspace",
    "istitle",
    "isupper",
    "items",
    "join",
    "keys",
    "lower",
    "lstrip",
    "partition",
    "pop",
    "popitem",
    "remove",
    "removeprefix",
    "removesuffix",
    "replace",
    "rfind",
    "rindex",
    "rpartition",
    "rsplit",
    "rstrip",
    "setdefault",
    "split",
    "splitlines",
    "startswith",
    "strip",
    "title",
    "to_list",
    "union",
    "update",
    "upper",
    "values",
];

/// The names Bazel's own examples and rules give the context a rule, a
/// repository rule or a module extension is handed: its methods are
/// Bazel's.
pub const STARLARK_CONTEXTS: &[&str] = &[
    "ctx",
    "rctx",
    "mctx",
    "repository_ctx",
    "repo_ctx",
    "module_ctx",
];
