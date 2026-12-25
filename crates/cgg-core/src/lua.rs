//! What a Lua file's names, tables and functions hold
//! ([`crate::FileFacts::lua`]): recorded by the Lua plugin with every name
//! already looked up in its scope, read by `cgg_resolve::lua_tables`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A Lua expression, as far as it says which table or function it is.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LuaExpr {
    /// A value nothing here follows (a number, an operator's result, a
    /// function's parameter).
    Unknown,
    Nil,
    /// `{ … }`, by start byte. What its keys hold is in
    /// [`LuaFacts::fields`].
    Table(u32),
    /// `function … end`, by start byte.
    Func(u32),
    /// A local, by index in [`LuaFacts::vars`].
    Var(u32),
    /// A name no local of the file binds.
    Global(String),
    /// `require("a.b")`.
    Require(String),
    /// `a.b`, `a["b"]`.
    Member(Box<LuaExpr>, String),
    /// `f(…)`, `o:m(…)` (a member with `method`); `at` is its last byte.
    /// `args` holds the arguments that may be tables or functions.
    Call {
        callee: Box<LuaExpr>,
        method: bool,
        args: Vec<LuaExpr>,
        at: u32,
    },
    /// `setmetatable(target, mt)`, `index` being `mt.__index`.
    Meta {
        target: Box<LuaExpr>,
        index: Box<LuaExpr>,
        at: u32,
    },
}

/// `on.key = value`, a table constructor's `key = value`, `function on.key()`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LuaField {
    pub on: LuaExpr,
    pub key: String,
    pub value: LuaExpr,
}

/// A call whose callee is worth following.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LuaCall {
    /// The site and the length of the receiver as its `RefRecord` writes
    /// them: calls of one chain start at one byte.
    pub site_byte: u32,
    pub receiver_len: u32,
    pub callee: LuaExpr,
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LuaFacts {
    /// Per local or parameter, every value it is given. `self` is one: in
    /// `function T:m()` it holds `T`.
    pub vars: Vec<Vec<LuaExpr>>,
    /// The `self` of each function a table holds, by index in
    /// [`Self::vars`].
    pub selves: Vec<u32>,
    /// Every value a global is given (`X = …`, `function X()`).
    pub globals: Vec<(String, LuaExpr)>,
    pub fields: Vec<LuaField>,
    /// `setmetatable(t, mt)`: the table, and what `mt.__index` is.
    pub metas: Vec<(LuaExpr, LuaExpr)>,
    /// Tables something the file does not show may add members to: one
    /// passed to a call or written through a computed key.
    pub open: Vec<LuaExpr>,
    /// What the file returns.
    pub returns: Vec<LuaExpr>,
    /// What each function returns first, by the function's start byte.
    pub results: BTreeMap<u32, Vec<LuaExpr>>,
    pub calls: Vec<LuaCall>,
}

impl LuaExpr {
    pub fn member(self, key: impl Into<String>) -> Self {
        LuaExpr::Member(Box::new(self), key.into())
    }

    /// Whether following it can lead anywhere.
    pub fn known(&self) -> bool {
        match self {
            LuaExpr::Unknown | LuaExpr::Nil => false,
            LuaExpr::Member(on, _) => on.known(),
            LuaExpr::Call { callee, .. } => callee.known(),
            _ => true,
        }
    }
}
