//! C++ unqualified name lookup over the candidates of a bare call.
//!
//! `run()` in a member function searches the function's class, then its
//! bases, then the class around it, and only then the enclosing
//! namespaces; the first scope declaring the name hides the rest, and a
//! class that declares it also turns argument-dependent lookup off. A
//! function that is no member never names a member bare.

use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::CallableKind;
use cgg_core::graph::{CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};

use crate::cross_file::cpp_class_name;

/// The classes of the run, as unqualified lookup walks them.
pub(crate) struct CppScope<'a> {
    pub graph: &'a Graph,
    /// Callables declared inside a class (`DefRecord::class_member`).
    pub members: &'a HashSet<CallableId>,
    /// The classes of the run by [`named_scopes`] path.
    pub classes: &'a HashSet<String>,
    /// Their bare names.
    pub class_names: &'a HashSet<String>,
    /// `(language, bare class name)` → its bases' bare names.
    pub bases: &'a HashMap<(String, String), Vec<String>>,
    /// Type alias → the bare names it stands for.
    pub aliases: &'a HashMap<String, Vec<String>>,
}

/// The call lookup starts from.
pub(crate) struct BareCall<'a> {
    pub caller: CallableId,
    /// How many arguments it passes, when known.
    pub arity: Option<u32>,
    /// What `using namespace N;` and `using N::f;` open to the calling
    /// file.
    pub using: &'a [&'a str],
}

/// What lookup leaves of a candidate set.
pub(crate) struct Narrowed {
    pub cids: Vec<CallableId>,
    /// A function of another namespace was set aside: argument-dependent
    /// lookup may still find it, so what is left is no certainty.
    pub adl: bool,
}

impl CppScope<'_> {
    fn node(&self, c: CallableId) -> Option<&CallableNode> {
        self.graph.callables.get(&c)
    }

    /// The path of the class `c` is a member of, declared in it or
    /// defined outside it (`void K::f() {…}`). A friend defined in a class
    /// is a function of the namespace around it.
    fn member_of(&self, c: CallableId) -> Option<&str> {
        let n = self.node(c)?;
        if n.attributes.iter().any(|a| a == cgg_core::FRIEND_ATTR) {
            return None;
        }
        let owner = scope_of(&n.qualified_name)?;
        (self.members.contains(&c)
            || self.classes.contains(named_scopes(owner).as_str())
            || (defined_out_of_line(n) && self.is_class_name(cpp_class_name(owner))))
        .then_some(owner)
    }

    /// Whether `owner`, the class path a member is written under, is the
    /// class `path`. A definition under a `using namespace` leaves scopes
    /// off, unless what it writes is a class of its own.
    pub(crate) fn is_class(&self, owner: &str, path: &str) -> bool {
        let (o, p) = (named_scopes(owner), named_scopes(path));
        o == p
            || (same_class(&o, &p)
                && !(self.classes.contains(&o) && self.classes.contains(&p)))
    }

    /// Whether some class of the run has the bare name `name`: a definition
    /// under a `using namespace` leaves the namespace off its class.
    fn is_class_name(&self, name: &str) -> bool {
        self.class_names.contains(name)
    }

    /// The candidates the class scopes around `caller_qn` declare or
    /// inherit: those of the innermost one that has any.
    pub(crate) fn class_hits(
        &self,
        caller_qn: &str,
        cids: &[CallableId],
    ) -> Option<Vec<CallableId>> {
        let owners: Vec<(CallableId, &str)> = cids
            .iter()
            .filter_map(|c| Some((*c, self.member_of(*c)?)))
            .collect();
        if owners.is_empty() {
            return None;
        }
        let mut scope = scope_of(caller_qn);
        while let Some(path) = scope {
            let own: Vec<CallableId> = owners
                .iter()
                .filter(|(_, o)| self.is_class(o, path))
                .map(|(c, _)| *c)
                .collect();
            if !own.is_empty() {
                return Some(own);
            }
            let inherited = self.walk_bases(cpp_class_name(path), |t| {
                owners
                    .iter()
                    .filter(|(_, o)| cpp_class_name(o) == t)
                    .map(|(c, _)| *c)
                    .collect()
            });
            if !inherited.is_empty() {
                return Some(inherited);
            }
            scope = scope_of(path);
        }
        None
    }

    /// Of the declarations of one class name, those lookup from
    /// `caller_qn` reaches first: nested in a class around the caller or
    /// a base of one, or in the innermost enclosing namespace. All of
    /// them when no scope holds one (a `using namespace` brought it).
    pub(crate) fn nearest<'d>(
        &self,
        caller_qn: &str,
        decls: Vec<&'d (String, FileId)>,
    ) -> Vec<&'d (String, FileId)> {
        let mut scope = named_scopes(scope_of(caller_qn).unwrap_or(""));
        loop {
            let here: Vec<_> = decls
                .iter()
                .copied()
                .filter(|(p, _)| scope_of(p).unwrap_or("") == scope)
                .collect();
            if !here.is_empty() {
                return here;
            }
            let class = cpp_class_name(&scope).to_string();
            let mut inherited: Vec<&(String, FileId)> = Vec::new();
            if self.is_class_name(&class) {
                self.walk_bases(&class, |t| {
                    let found = decls.iter().copied().filter(|(p, _)| {
                        scope_of(p).is_some_and(|o| cpp_class_name(o) == t)
                    });
                    inherited.extend(found);
                    Vec::new()
                });
            }
            if !inherited.is_empty() {
                return inherited;
            }
            match scope_of(&scope) {
                Some(outer) => scope = outer.to_string(),
                None if scope.is_empty() => return decls,
                None => scope.clear(),
            }
        }
    }

    /// The overrides among `cids`, in classes derived from the hits', of
    /// a virtual overload the hits do not hold: a pure virtual one is a
    /// declaration with no node, and its overrides stand for it.
    fn unseen_overrides(
        &self,
        cids: &[CallableId],
        hits: &[CallableId],
    ) -> Vec<CallableId> {
        let params = |c: &CallableId| {
            self.node(*c)
                .and_then(|n| crate::type_hints::declared_param_types(&n.signature_hint))
        };
        let held: Vec<_> = hits.iter().filter_map(params).collect();
        let owners: Vec<&str> = hits
            .iter()
            .filter_map(|c| self.member_of(*c))
            .map(cpp_class_name)
            .collect();
        cids.iter()
            .copied()
            .filter(|c| !hits.contains(c))
            .filter(|c| {
                self.node(*c)
                    .is_some_and(|n| n.attributes.iter().any(|a| a == "override"))
                    && params(c).is_some_and(|p| !held.contains(&p))
                    && self.member_of(*c).is_some_and(|o| {
                        let mut derived = false;
                        self.walk_bases(cpp_class_name(o), |t| {
                            derived |= owners.contains(&t);
                            Vec::new()
                        });
                        derived
                    })
            })
            .collect()
    }

    /// What `hits` finds in the bases of `class`, up each branch to the
    /// first base it finds something in (depth 8).
    fn walk_bases(
        &self,
        class: &str,
        mut hits: impl FnMut(&str) -> Vec<CallableId>,
    ) -> Vec<CallableId> {
        let mut out: Vec<CallableId> = Vec::new();
        let mut seen: BTreeSet<&str> = BTreeSet::from([class]);
        let mut frontier: Vec<&str> = self.bases_of(class);
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in std::mem::take(&mut frontier) {
                if !seen.insert(t) {
                    continue;
                }
                let found = hits(t);
                if found.is_empty() {
                    next.extend(self.bases_of(t));
                    next.extend(
                        self.aliases
                            .get(t)
                            .into_iter()
                            .flatten()
                            .map(String::as_str),
                    );
                    continue;
                }
                for c in found {
                    if !out.contains(&c) {
                        out.push(c);
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        out
    }

    /// Whether a scope around `qn` has the bare name `class`.
    fn is_around(&self, class: &str, qn: &str) -> bool {
        std::iter::successors(scope_of(qn), |p| scope_of(p))
            .any(|p| cpp_class_name(p) == class)
    }

    /// Whether the tree declares every class around `qn` with all of its
    /// bases, to the top.
    fn knows_every_class_around(&self, qn: &str) -> bool {
        let mut scope = scope_of(qn);
        let mut first = true;
        while let Some(path) = scope {
            let class = cpp_class_name(path);
            let known = self.is_class_name(class);
            if (first && !known) || (known && !self.knows_every_base(class, 0)) {
                return false;
            }
            first = false;
            scope = scope_of(path);
        }
        !first
    }

    fn knows_every_base(&self, class: &str, depth: u8) -> bool {
        depth < 8
            && self
                .bases_of(class)
                .iter()
                .all(|b| self.is_class_name(b) && self.knows_every_base(b, depth + 1))
    }

    fn bases_of(&self, class: &str) -> Vec<&str> {
        self.bases
            .get(&("cpp".to_string(), class.to_string()))
            .into_iter()
            .flatten()
            .map(String::as_str)
            .collect()
    }

    /// Of `bound`, what the calling file's own reading bound a bare
    /// `name` of the member `caller` to, the functions a member of a class
    /// around the caller hides, wherever the tree declares it. Empty when
    /// the reading is such a member, or a macro or lambda.
    pub(crate) fn hidden_targets(
        &self,
        caller: CallableId,
        name: &str,
        bound: &[CallableId],
        by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    ) -> Vec<CallableId> {
        let Some(from) = self
            .node(caller)
            .filter(|_| self.member_of(caller).is_some())
        else {
            return Vec::new();
        };
        let targets: Vec<CallableId> = bound
            .iter()
            .copied()
            .filter(|c| self.node(*c).is_some_and(|n| n.simple_name == name))
            .collect();
        let judged = targets.iter().all(|c| {
            self.node(*c).is_some_and(|n| {
                matches!(n.kind, CallableKind::Function | CallableKind::Method)
                    && !n.attributes.iter().any(|a| a == "macro")
            })
        });
        if !judged
            || self.class_hits(&from.qualified_name, &targets).is_some()
            || !self.class_scope_declares(&from.qualified_name, name, by_owner_method)
        {
            return Vec::new();
        }
        targets
    }

    /// Whether a class around `caller_qn`, or a base of one, declares
    /// `name` anywhere in the tree.
    fn class_scope_declares(
        &self,
        caller_qn: &str,
        name: &str,
        by_owner_method: &HashMap<(String, String, String), Vec<CallableId>>,
    ) -> bool {
        let declared = |t: &str| -> Vec<CallableId> {
            by_owner_method
                .get(&("cpp".to_string(), t.to_string(), name.to_string()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|c| self.member_of(*c).is_some())
                .collect()
        };
        let mut scope = scope_of(caller_qn);
        while let Some(path) = scope {
            let class = cpp_class_name(path);
            if !declared(class).is_empty() || !self.walk_bases(class, declared).is_empty()
            {
                return true;
            }
            scope = scope_of(path);
        }
        false
    }

    /// The candidates of a bare call that lookup from its caller reaches,
    /// or `None` to keep the set as it is: a macro of the name expands
    /// before any lookup, a construction names its class, and a function
    /// a macro defines (`TEST_F(F, Case) { … }`) belongs to a class the
    /// source does not write.
    pub(crate) fn narrow(
        &self,
        call: &BareCall<'_>,
        cids: &[CallableId],
    ) -> Option<Narrowed> {
        let from = self.node(call.caller)?;
        if cids.iter().any(|c| {
            self.node(*c).is_none_or(|n| {
                n.attributes.iter().any(|a| a == "macro")
                    || n.kind == CallableKind::Constructor
                    || scope_of(&n.qualified_name)
                        .is_some_and(|o| cpp_class_name(o) == n.simple_name)
            })
        }) {
            return None;
        }
        if cids.len() < 2 && self.member_of(cids.first().copied()?).is_none() {
            return None;
        }
        if let Some(mut hits) = self.class_hits(&from.qualified_name, cids) {
            hits.extend(self.unseen_overrides(cids, &hits));
            return Some(Narrowed {
                cids: hits,
                adl: false,
            });
        }
        // Defined under a path the tree declares no class for.
        let unknown_class =
            self.member_of(call.caller).is_none() && defined_out_of_line(from);
        if unknown_class || !from.simple_name.contains(|c: char| c.is_ascii_lowercase()) {
            return None;
        }
        let free: Vec<CallableId> = cids
            .iter()
            .copied()
            .filter(|c| self.member_of(*c).is_none())
            .collect();
        if free.is_empty() {
            // Members of other classes alone: with every class around the
            // caller and every base of theirs in the tree, none of them is
            // in scope. A call from a function that is no member, or below
            // a base the tree lacks, stays the guess it is, and so does one
            // to a class of the caller's bare name: under a `using
            // namespace`, `R::go` is a member of `N::R` or of `::R`.
            let namesake = cids
                .iter()
                .filter_map(|c| self.member_of(*c))
                .any(|o| self.is_around(cpp_class_name(o), &from.qualified_name));
            return (!namesake
                && self.member_of(call.caller).is_some()
                && self.knows_every_class_around(&from.qualified_name))
            .then_some(Narrowed {
                cids: Vec::new(),
                adl: false,
            });
        }
        let home = |c: &CallableId| -> String {
            self.node(*c)
                .and_then(|n| scope_of(&n.qualified_name))
                .map(named_scopes)
                .unwrap_or_default()
        };
        let opened = |c: &CallableId, home: &str| {
            call.using.iter().any(|u| {
                same_class(home, u)
                    || self.node(*c).is_some_and(|n| {
                        scope_of(u).is_some_and(|of| same_class(home, of))
                            && u.ends_with(&format!("::{}", n.simple_name))
                    })
            })
        };
        let mut scope = named_scopes(scope_of(&from.qualified_name).unwrap_or(""));
        loop {
            // A nominated namespace's names read as those of the innermost
            // namespace around it and the directive.
            let here = |c: &CallableId| {
                let h = home(c);
                h == scope
                    || ((scope.is_empty() || h.starts_with(&format!("{scope}::")))
                        && opened(c, &h))
            };
            let (near, far): (Vec<CallableId>, Vec<CallableId>) =
                free.iter().copied().partition(here);
            if !near.is_empty() {
                let adl = far.iter().any(|c| {
                    self.node(*c).is_some_and(|n| {
                        call.arity.is_none_or(|a| {
                            a > 0
                                && crate::type_hints::accepts_arity(&n.signature_hint, a)
                                    != Some(false)
                        })
                    })
                });
                return Some(Narrowed { cids: near, adl });
            }
            match scope_of(&scope) {
                Some(outer) => scope = outer.to_string(),
                None if scope.is_empty() => break,
                None => scope.clear(),
            }
        }
        Some(Narrowed {
            cids: free,
            adl: false,
        })
    }
}

/// Whether a definition names the scope it belongs to (`void K::f() {…}`).
fn defined_out_of_line(n: &CallableNode) -> bool {
    n.signature_hint.contains(&format!("::{}", n.simple_name))
}

/// `path` without its last segment, template arguments skipped:
/// `a::Box<b::T>::m` → `a::Box<b::T>`.
pub(crate) fn scope_of(path: &str) -> Option<&str> {
    let mut depth = 0usize;
    let mut cut = None;
    let b = path.as_bytes();
    for i in 0..b.len() {
        match b[i] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && b.get(i + 1) == Some(&b':') => cut = Some(i),
            _ => {}
        }
    }
    cut.map(|i| &path[..i])
}

/// A scope path without template arguments: `a::Box<b::T>` → `a::Box`.
pub(crate) fn without_template_args(path: &str) -> String {
    segments(path).join("::")
}

/// [`without_template_args`], unnamed namespaces dropped too.
pub(crate) fn named_scopes(path: &str) -> String {
    let mut segs = segments(path);
    segs.retain(|s| *s != "(anonymous)");
    segs.join("::")
}

/// The scopes of a path, outermost first, without template arguments.
fn segments(path: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    let mut rest = Some(path);
    while let Some(p) = rest {
        let outer = scope_of(p);
        let last = outer.map_or(p, |o| &p[o.len() + 2..]);
        let last = last.split('<').next().unwrap_or(last).trim();
        if !last.is_empty() {
            out.push(last);
        }
        rest = outer;
    }
    out.reverse();
    out
}

/// Whether two class paths may name one class: equal, or one written with
/// fewer enclosing scopes (`using namespace a; void K::f() {…}` for
/// `a::K`).
pub(crate) fn same_class(a: &str, b: &str) -> bool {
    let (a, b) = (named_scopes(a), named_scopes(b));
    let ends = |long: &str, short: &str| {
        long.strip_suffix(short)
            .is_some_and(|head| head.is_empty() || head.ends_with("::"))
    };
    !a.is_empty() && !b.is_empty() && (ends(&a, &b) || ends(&b, &a))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scopes_skip_template_arguments_and_unnamed_namespaces() {
        assert_eq!(scope_of("a::Box<b::T>::m"), Some("a::Box<b::T>"));
        assert_eq!(scope_of("Box<b::T>"), None);
        assert_eq!(named_scopes("a::(anonymous)::Box<b::T>"), "a::Box");
        assert!(same_class("K", "a::(anonymous)::K"));
        assert!(!same_class("a::K", "b::K"));
        assert!(!same_class("MyK", "K"));
    }
}
