//! What Scala adds to the reading of a receiver that is a chain of members of
//! a value (`a.store.log.put()`, `this.s.store.put()`), which
//! [`crate::member_types::settle_value_chains`] does: the head may be a field
//! of `this` or a package (`p.Config.db.get()`), and the receiver is typed
//! only where the type is known to have the member called.

use crate::member_types::{Extensions, Members, Settled, last_segment, owner_of};
use crate::scala_values::{Outside, imported_path};
use cgg_core::FileFacts;
use std::collections::{HashMap, HashSet};

/// `chain` as its head, a name or a field of `this`, and the members after
/// it.
pub(crate) fn split_head(chain: &str) -> Option<(&str, &str)> {
    let from = chain.strip_prefix("this.").map_or(0, |_| "this.".len());
    let at = from + chain[from..].find('.')?;
    let (head, rest) = (&chain[..at], &chain[at + 1..]);
    head[from..]
        .starts_with(|c: char| c.is_lowercase() || c == '_')
        .then_some((head, rest))
}

pub(crate) struct Reader<'m, 'a> {
    members: &'m Members<'a>,
    /// (type, member) of Java and Kotlin.
    jvm: HashSet<(&'a str, &'a str)>,
    outside: Option<Outside<'a>>,
}

impl<'m, 'a> Reader<'m, 'a> {
    pub(crate) fn new(members: &'m Members<'a>, facts: &'a [FileFacts]) -> Self {
        let scala = facts.iter().any(|f| f.language == "scala");
        let jvm = facts
            .iter()
            .filter(|f| scala && matches!(f.language.as_str(), "java" | "kotlin"))
            .flat_map(|f| &f.definitions)
            .filter_map(|d| Some((owner_of(d)?, d.simple_name.as_str())))
            .collect();
        let outside = scala.then(|| {
            let bases = |ty: &str| {
                let of = members.bases.bases_of("scala", ty);
                of.map(str::to_string).collect()
            };
            Outside::build(facts, |ty| members.types.contains(&("scala", ty)), bases)
        });
        Self {
            members,
            jvm,
            outside,
        }
    }

    /// The receiver of a call of `method` on `chain`, headed by a type its file
    /// imports from outside the tree, where the call reaches nothing in it.
    fn outside(
        &self,
        f: &FileFacts,
        chain: &str,
        written: Option<&String>,
        extensions: &Extensions,
        method: &str,
    ) -> Option<String> {
        let (ty, rest) = chain.split_once('.')?;
        let path = imported_path(f, ty)?;
        (ty.starts_with(char::is_uppercase)
            && self.members.lib.type_outside(f.file, "scala", ty)
            && !extensions.declare("scala", method)
            && self
                .outside
                .as_ref()?
                .leads_out(path, rest, written?, method))
        .then(|| chain.replace("()", ""))
    }

    /// The types of the receivers of `calls` of `f` (each a call with its
    /// chain, headed by a type where propagation gave the head one): what the
    /// last member is declared to be, where that type is known to have the
    /// member called. Any other (an alias, an outside type, a subclass's
    /// narrower one) leaves the call as written.
    pub(crate) fn receivers(
        &self,
        f: &FileFacts,
        calls: Vec<(usize, String)>,
        written: &HashMap<usize, String>,
        extensions: &Extensions,
    ) -> Vec<(usize, String)> {
        let locals = crate::scope::FileLocals::build(f);
        let read = |(j, chain): (usize, String)| {
            let r = &f.references[j];
            if let Some(ty) =
                self.outside(f, &chain, written.get(&j), extensions, &r.name)
            {
                return Some((j, ty));
            }
            let chain = if chain.starts_with(char::is_uppercase) {
                chain.as_str()
            } else {
                let package = chain.split('.').next()?;
                if locals.binding_decl_at(package, r.site_byte).is_some() {
                    return None;
                }
                let rest = self.members.lib.scala_without_package(f.file, &chain)?;
                // `p.Outer.Config.get()`: the object itself.
                let value =
                    |s: &str| s.ends_with(')') || !s.starts_with(char::is_uppercase);
                rest.split('.').any(value).then_some(rest)?
            };
            let Settled::Type(ty) = self.members.settled(f, chain) else {
                return None;
            };
            let name = r.name.as_str();
            // `jvm_calls` reads a Java type by the file's imports.
            let imported = |ty: &str| {
                let mut i = f.imports.iter();
                i.any(|i| i.alias == ty || last_segment(&i.path) == ty)
            };
            let last = last_segment(&ty);
            let known = self.members.member("scala", &ty, name).is_some()
                || self.jvm.contains(&(last, name)) && imported(last)
                || self.members.lib.scala_class_has(&ty, name)
                || self.members.lib.scala_extends(f.file, &ty, name);
            known.then(|| (j, self.members.lib.scala_name_in(f.file, ty)))
        };
        calls.into_iter().filter_map(read).collect()
    }
}
