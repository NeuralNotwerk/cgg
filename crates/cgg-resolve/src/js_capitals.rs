//! JavaScript and TypeScript: what a capitalised receiver is at its site.
//!
//! `N.f()` calls a static member of the class `N` unless a parameter, a
//! local or a nested declaration binds the name there. The languages give
//! the capital no meaning, so such a value is typed as any other is, and
//! one of no known type is not the class it hides.

use std::collections::{HashMap, HashSet};

use cgg_core::FileFacts;

use crate::ts_namespaces::{Bindings, plain_ident};

/// What `N` is in `N.f()`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Reading {
    /// The class (or object) of the name, as far as the file says.
    Named,
    /// A variable that may have a type.
    Value {
        /// A function or a block binds it, hiding whatever else the name
        /// means.
        local: bool,
    },
    /// Not the class of the file that declares `f`: that one is nested
    /// where the site does not see it.
    OutOfScope,
}

/// A file's capitalised receivers.
pub(crate) struct Capitals<'a> {
    bindings: Bindings<'a>,
    /// The variables the module declares with a type.
    module: HashSet<&'a str>,
    /// Where the file defines each member, by its owner's bare name.
    members: HashMap<(&'a str, &'a str), Vec<u32>>,
}

impl<'a> Capitals<'a> {
    pub(crate) fn of(facts: &'a FileFacts) -> Self {
        let mut members: HashMap<(&str, &str), Vec<u32>> = HashMap::new();
        for d in &facts.definitions {
            if let Some((owner, _)) = d.qualified_name.rsplit_once('.') {
                let owner = owner.rsplit('.').next().unwrap_or(owner);
                members
                    .entry((owner, d.simple_name.as_str()))
                    .or_default()
                    .push(d.start_byte);
            }
        }
        Capitals {
            bindings: Bindings::of(facts),
            module: facts
                .module_types
                .iter()
                .map(|m| m.var_name.as_str())
                .collect(),
            members,
        }
    }

    pub(crate) fn reading(&self, name: &str, member: &str, site: u32) -> Reading {
        if !plain_ident(name) {
            return Reading::Named;
        }
        let bound = self.bindings.innermost(name, site);
        let place = |at: u32| self.bindings.innermost(name, at).map(|(i, _)| i);
        let defs = self.members.get(&(name, member));
        // `N.f = function () {…}` makes the variable `N` the owner of `f`.
        if defs.is_some_and(|v| v.iter().any(|&d| place(d) == bound.map(|b| b.0))) {
            return Reading::Named;
        }
        match bound {
            Some((_, true)) => Reading::Value { local: true },
            None if self.module.contains(name) => Reading::Value { local: false },
            _ if defs.is_some() => Reading::OutOfScope,
            _ => Reading::Named,
        }
    }
}
