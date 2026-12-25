//! What an R file's classes, objects and names hold
//! ([`crate::FileFacts::r`]): recorded by the R plugin, read by
//! `cgg_resolve::r_packages` and the dead-code roots.

use serde::{Deserialize, Serialize};

/// What makes the members of an [`RClass`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RClassKind {
    /// `R6Class("C", public = list(m = function() …))`.
    R6,
    /// `setRefClass("C", methods = list(m = function() …))`.
    Reference,
    /// `ggproto("G", Parent, m = function(self) …)`: an object that is its
    /// own class.
    Proto,
    /// `x <- list(m = function() …)` and `x$m <- function() …` at the
    /// file's level: one object, of no class.
    Object,
}

/// A class or object holding functions. One class may have several
/// records: `C$set(…)` and `C$methods(…)` add members to it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RClass {
    pub kind: RClassKind,
    /// The variable it is assigned to, else the name it is given.
    pub name: String,
    /// The class it inherits, as written (`Base`, `pkg::Base`).
    pub base: Option<String>,
    /// Each function's name and the start byte of its definition.
    pub members: Vec<(String, u32)>,
}

/// A call that runs the method of a generic its argument's class chooses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RDispatchKind {
    /// S3 `UseMethod("g")`.
    S3,
    /// S3 `NextMethod()`.
    Next,
    /// S4 `standardGeneric("g")`.
    S4,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RDispatch {
    pub kind: RDispatchKind,
    /// Empty for [`RDispatchKind::Next`].
    pub generic: String,
    pub site_byte: u32,
    pub site_line: u32,
}

/// What a name holds over the span of the function (or file) that binds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RBound {
    pub name: String,
    /// The class of `x <- C$new(…)`, as written; empty when the name is
    /// written more than once, is a parameter, or holds anything else.
    pub class: String,
    pub start_byte: u32,
    pub end_byte: u32,
}

/// `self$x <- C$new(…)` in a method.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RField {
    pub site_byte: u32,
    pub name: String,
    /// Empty for a value that is no construction.
    pub class: String,
}

/// A name for another function: `g <- f` at the file's level.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RAlias {
    pub name: String,
    pub target: String,
    /// Where it is written: `target` is what the name meant there.
    pub site_byte: u32,
}

/// See the module.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RFacts {
    pub classes: Vec<RClass>,
    pub dispatches: Vec<RDispatch>,
    pub bound: Vec<RBound>,
    pub fields: Vec<RField>,
    pub aliases: Vec<RAlias>,
    /// The start bytes of the definitions a roxygen `@export` or a plumber
    /// `#*` comment publishes, those the runtime calls by themselves (an R6
    /// active binding) and those an object holds.
    pub published: Vec<u32>,
}

/// The generic an S4 or S7 method's name starts with: `area` of
/// `area,Circle`.
pub fn r_s4_generic(name: &str) -> Option<&str> {
    name.split_once(',')
        .map(|(g, _)| g)
        .filter(|g| !g.is_empty())
}
