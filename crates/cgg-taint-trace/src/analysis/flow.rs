//! Language-neutral operations consumed by the taint engine.
//!
//! Language frontends classify their syntax into this vocabulary. The flow
//! engine keeps the original syntax handle for source locations and operands,
//! but does not need language-specific node names for statement or expression
//! dispatch.

/// One source-level operation in the shared flow engine.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    ClassDefinition,
    DecoratedDefinition,
    FunctionDefinition,
    Sequence,
    Assign,
    Augment,
    Return,
    Raise,
    Break,
    Continue,
    Global,
    Nonlocal,
    Delete,
    For,
    While,
    If,
    Try,
    With,
    Match,
    Noop,
    Name,
    Field,
    Index,
    Call,
    String,
    Binary,
    Closure,
    List,
    Tuple,
    Set,
    Map,
    Comprehension,
    Named,
    Yield,
    Await,
    DottedName,
    KeywordPattern,
    ClassPattern,
    AliasPattern,
    DictPattern,
    Spread,
    Transparent,
    /// `a if c else b` / `c ? a : b`: the value is a branch's, never the
    /// condition's (no implicit flow); the condition is still evaluated.
    Conditional,
    Literal,
    /// Syntax the frontend deliberately does not model and that carries no
    /// value (comments, type-only nodes); skipped without counting a loss.
    Ignored,
    /// Runtime syntax the frontend does not model: best-effort, but a
    /// construct that must be disclosed as a lossy gap.
    Other,
}
