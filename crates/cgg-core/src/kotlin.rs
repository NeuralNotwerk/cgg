//! What the Kotlin plugin records beside the shared facts, for
//! `cgg_resolve::kotlin_types` to type receivers and arguments by: the
//! values a file declares, the expressions they are given, and the lambdas
//! it passes. In-memory only.

use std::sync::Arc;

/// An expression, as far as its type can be read from declarations.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum KtExpr {
    /// One whose type is not looked for.
    #[default]
    Unknown,
    Name(String),
    /// `this`, with its label (`this@Outer`) or empty.
    This(String),
    /// A value of the written type: a cast, a literal.
    Typed(String),
    /// A lambda, anonymous function or callable reference.
    Lambda,
    Member(Arc<KtExpr>, String),
    Call(Arc<KtCall>),
    /// `a ?: b`, `if (c) a else b`: one of them.
    OneOf(Vec<KtExpr>),
}

/// `callee(args)`; an operator is the call it stands for (`a + b` is
/// `a.plus(b)`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtCall {
    /// A [`KtExpr::Name`] or [`KtExpr::Member`].
    pub callee: KtExpr,
    pub args: Vec<KtArg>,
    /// Type arguments are written, or an argument is spread.
    pub open: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtArg {
    /// The parameter named, or empty.
    pub label: String,
    pub value: KtExpr,
}

impl KtSite {
    /// Whether the overload starting at `start` of `file` may be called.
    pub fn may_call(&self, file: crate::ids::FileId, start: u32) -> bool {
        !self.rejected.contains(&(file, start))
    }
}

/// What a Kotlin [`crate::RefRecord`] knows beside its text.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtSite {
    pub receiver: KtExpr,
    pub args: Vec<KtArg>,
    /// Set by `cgg_resolve::kotlin_types`: the receiver is a value of this
    /// type, which the tree does not declare: `kotlin.List` for one every
    /// file sees, `a.b.*` when only the package it came from is known.
    pub outside: Option<String>,
    /// A check before the call (`x is T`) may have narrowed the receiver.
    pub narrowed: bool,
    /// Set there too: a bare call of a property or constructor parameter
    /// of a function type, which hides the functions of its name declared
    /// further out.
    pub calls_value: bool,
    /// Set there too: the overloads, by file and start byte, no argument
    /// list of these types calls.
    pub rejected: Vec<(crate::ids::FileId, u32)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KtValueKind {
    /// A parameter or local of a function or lambda, in
    /// [`crate::FileFacts::locals`] too.
    #[default]
    Local,
    /// A `catch` parameter: in scope over its span.
    Catch,
    /// A property of a class or object, or an enum's entry.
    Property,
    /// A primary constructor's parameter that is no property.
    CtorParam,
    TopLevel,
    /// `val T.x`.
    Extension,
}

/// A value a file declares.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtValue {
    pub name: String,
    pub kind: KtValueKind,
    /// The declaration's span.
    pub start: u32,
    pub end: u32,
    /// The path of the class around a property.
    pub owner: String,
    /// The type as written, or empty.
    pub ty: String,
    /// What it is given, when no type is written.
    pub init: KtExpr,
    pub private: bool,
}

/// A lambda passed to a call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtLambda {
    pub start: u32,
    pub end: u32,
    /// The call it is passed to.
    pub call: Arc<KtCall>,
    /// Which of the call's arguments it is.
    pub slot: u32,
    /// It is written after the parentheses: the last parameter's.
    pub trailing: bool,
}

/// One file's.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KtFacts {
    pub values: Vec<KtValue>,
    /// By start byte, the expression a function without a written return
    /// type is (`fun f() = g()`), and where its body starts.
    pub bodies: Vec<(u32, u32, KtExpr)>,
    pub lambdas: Vec<KtLambda>,
    /// The values a check or cast narrows (`x is T`, `x as T`), by where
    /// it is written, in order.
    pub narrowed: Vec<(u32, KtExpr)>,
    /// `(path, class path)` of each named companion object.
    pub companions: Vec<(String, String)>,
    /// The functions of companion objects, by start byte.
    pub companion_members: Vec<u32>,
}
