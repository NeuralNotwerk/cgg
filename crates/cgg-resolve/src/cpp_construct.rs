//! C++ constructor calls made by a declaration (`T x;`, `T x(1);`,
//! `T x{1};`): which class `T` is, then which of its constructors.
//!
//! A class the tree declares no constructor for leaves nothing behind.

use std::collections::HashMap;

use cgg_core::graph::{Confidence, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{CallableKind, Construction, DefVariant, FileFacts};

use crate::cpp_scope::{CppScope, named_scopes, scope_of};

/// Every class of the run by bare name: its scope path, without template
/// arguments and unnamed namespaces, and the file declaring it, once per
/// declaration.
pub(crate) type ClassIndex = HashMap<String, Vec<(String, FileId)>>;

/// The data members of the run's classes that a constructor constructs, by
/// the path of the class.
pub(crate) struct MemberObjects<'a> {
    of: HashMap<String, Vec<(FileId, &'a str, &'a Construction)>>,
}

/// What a constructor constructs before its body runs.
pub(crate) struct MemberMade {
    /// The constructor, among its file's definitions.
    pub constructor: usize,
    pub made: Construction,
    /// A name in the class, which its members' types are looked up from.
    pub within: String,
}

impl<'a> MemberObjects<'a> {
    pub(crate) fn build(facts: &'a [FileFacts]) -> Self {
        let mut of: HashMap<String, Vec<_>> = HashMap::new();
        for f in facts {
            for (owner, name, made) in &f.cpp_member_objects {
                let all = of.entry(named_scopes(owner)).or_default();
                all.push((f.file, name.as_str(), made));
            }
        }
        Self { of }
    }

    /// The member objects each constructor `f` defines constructs, of the
    /// classes `sees` says a file declares: by its initializer list, else as
    /// the member's own declaration says. Not of one that hands over to
    /// another constructor, nor where several files that `f` sees declare
    /// the class.
    pub(crate) fn made_by(
        &self,
        f: &FileFacts,
        sees: &dyn Fn(FileId) -> bool,
    ) -> Vec<MemberMade> {
        let mut out = Vec::new();
        if self.of.is_empty() || f.language != "cpp" {
            return out;
        }
        let mut inits: HashMap<u32, Vec<(&str, &Construction)>> = HashMap::new();
        for (at, name, made) in &f.cpp_member_inits {
            inits.entry(*at).or_default().push((name, made));
        }
        for (i, d) in f.definitions.iter().enumerate() {
            let sig = d.signature_hint.trim_end();
            if d.variant != DefVariant::Constructor
                || sig.ends_with(';') && !sig.contains("default")
            {
                continue;
            }
            let Some(owner) = scope_of(&d.qualified_name).map(named_scopes) else {
                continue;
            };
            let Some(all) = self.of.get(&owner) else {
                continue;
            };
            let mut seen = all.iter().filter(|(file, ..)| sees(*file)).peekable();
            let Some(first) = seen.peek().map(|(file, ..)| *file) else {
                continue;
            };
            let listed = inits.get(&d.start_byte).map_or(&[][..], Vec::as_slice);
            let members: Vec<_> = seen.collect();
            if members.iter().any(|(file, ..)| *file != first)
                || listed.iter().any(|(name, _)| *name == d.simple_name)
            {
                continue;
            }
            let within = format!("{owner}::{}", d.simple_name);
            let listed: HashMap<&str, &Construction> = listed.iter().copied().collect();
            for (_, name, own) in members {
                let init = listed.get(name).copied();
                let mut made = init.unwrap_or(own).clone();
                made.type_name = own.type_name.clone();
                if init.is_none() {
                    (made.site_line, made.site_byte) = (d.start_line, d.start_byte);
                }
                out.push(MemberMade {
                    constructor: i,
                    made,
                    within: within.clone(),
                });
            }
        }
        out
    }
}

/// What the declaring file can see.
pub(crate) struct Constructions<'a> {
    pub graph: &'a Graph,
    pub scope: &'a CppScope<'a>,
    pub classes: &'a ClassIndex,
    pub by_owner_method: &'a HashMap<(String, String, String), Vec<CallableId>>,
    /// The parameter lists as declared, default arguments included.
    pub signatures: &'a HashMap<CallableId, &'a str>,
    /// The `using`s the calling file sees.
    pub using: &'a [&'a cgg_core::CppUsing],
    /// How near a file is by `#include`, the calling file nearest; `None`
    /// for one it does not reach.
    pub nearness: &'a dyn Fn(FileId) -> Option<u8>,
    /// Whether the include that reaches a file could mean another.
    pub doubtful: &'a dyn Fn(FileId) -> bool,
}

impl Constructions<'_> {
    /// The constructors `c`, written in `caller_qn`, may run.
    pub(crate) fn resolve(
        &self,
        c: &Construction,
        caller_qn: Option<&str>,
    ) -> Option<(Vec<CallableId>, Confidence)> {
        let decls = self.class_of(&c.type_name, caller_qn)?;
        let path = &decls.first()?.0;
        let name = path.rsplit("::").next().unwrap_or(path);
        let inherited = if self.copied(c, name) {
            None
        } else {
            self.inherited(c, path, caller_qn)
        };
        let Some((mut own, confidence)) = self.declared(c, &decls) else {
            return inherited;
        };
        let Some((of_base, _)) = inherited else {
            return Some((own, confidence));
        };
        own.extend(of_base);
        Some((own, Confidence::Medium))
    }

    /// The base's constructors that a `using Base::Base;` in the class
    /// `path` makes its own. The default and copy ones stay the base's.
    fn inherited(
        &self,
        c: &Construction,
        path: &str,
        caller_qn: Option<&str>,
    ) -> Option<(Vec<CallableId>, Confidence)> {
        let mut bases = self.using.iter().filter_map(|u| {
            let (base, name) = u.path.rsplit_once("::")?;
            let of_base = base.rsplit("::").next().unwrap_or(base);
            let of_base = of_base.split('<').next().unwrap_or(of_base);
            (!u.directive
                && u.block.is_none()
                && of_base == name
                && c.arity > 0
                && crate::cpp_scope::named_scopes(&u.within) == path)
                .then_some(base)
        });
        let base = bases.next()?;
        if bases.next().is_some() {
            return None;
        }
        // Looked up from the class, as its own members' names are.
        let within = format!("{path}::{}", c.type_name);
        let decls = self
            .class_of(base, Some(&within))
            .or_else(|| self.class_of(base, caller_qn))?;
        self.declared(c, &decls)
    }

    /// The constructors the class `decls` declares that `c` may run.
    fn declared(
        &self,
        c: &Construction,
        decls: &[&(String, FileId)],
    ) -> Option<(Vec<CallableId>, Confidence)> {
        let path = &decls.first()?.0;
        let name = path.rsplit("::").next().unwrap_or(path);
        let bare = name.to_string();
        let files: Vec<FileId> = decls.iter().map(|d| d.1).collect();
        // Another copy of the class keeps its constructors to itself.
        let copies: Vec<FileId> = self
            .classes
            .get(name)
            .into_iter()
            .flatten()
            .filter(|(p, f)| p == path && !files.contains(f))
            .map(|(_, f)| *f)
            .collect();
        let ctors: Vec<(CallableId, &str)> = self
            .by_owner_method
            .get(&("cpp".to_string(), bare.clone(), bare))?
            .iter()
            .filter_map(|id| {
                let n = self.graph.callables.get(id)?;
                let owner = scope_of(&n.qualified_name)?;
                let sig = self
                    .signatures
                    .get(id)
                    .copied()
                    .unwrap_or(n.signature_hint.as_str());
                let deleted = sig
                    .trim_end_matches(';')
                    .trim_end()
                    .strip_suffix("delete")
                    .is_some_and(|s| s.trim_end().ends_with('='));
                (n.kind == CallableKind::Constructor
                    && !deleted
                    && !copies.contains(&n.file)
                    && decls.iter().any(|(p, _)| self.scope.is_class(owner, p)))
                .then_some((*id, sig))
            })
            .collect();
        // A constant is no object of the class to copy or move.
        let copies_one = |sig: &str| c.literal && takes_a_reference_to(sig, name);
        // An object of the class goes to its copy or move constructor, which
        // is no callable where the class does not write it.
        let copied = self.copied(c, name);
        let fits = |sig: &str| {
            if copies_one(sig) || copied && !takes_a_reference_to(sig, name) {
                return Some(false);
            }
            crate::type_hints::accepts_arity(sig, c.arity)
        };
        let taken: Vec<CallableId> = ctors
            .iter()
            .filter(|(_, sig)| {
                fits(sig) != Some(false) || (c.braced && sig.contains("initializer_list"))
            })
            .map(|(id, _)| *id)
            .collect();
        let taken = self.one_per_declaration(taken, &ctors, &files, name);
        if taken.is_empty() {
            return None;
        }
        let sig_of = |id: CallableId| ctors.iter().find(|c| c.0 == id).map(|c| c.1);
        let certain = taken.len() == 1
            && sig_of(taken[0]).is_some_and(|sig| self.surely_takes(c, sig, name))
            && decls.iter().all(|d| d.1 == decls[0].1)
            && (self.classes.get(name).is_some_and(|c| c.len() == 1)
                || !(self.doubtful)(decls[0].1))
            && ctors
                .iter()
                .any(|(id, sig)| *id == taken[0] && fits(sig) == Some(true));
        // A copy or move constructor without a body calls nothing: it is no
        // answer beside one that converts.
        let empty_copy = |id: CallableId| {
            sig_of(id).is_some_and(|sig| takes_a_reference_to(sig, name))
                && self.is_prototype(id)
        };
        let converts = taken
            .iter()
            .any(|id| sig_of(*id).is_some_and(|sig| !takes_a_reference_to(sig, name)));
        let taken = taken
            .into_iter()
            .filter(|c| !converts || !empty_copy(*c))
            .map(|c| self.body_of(c, &ctors, name).unwrap_or(c))
            .collect();
        Some((
            taken,
            if certain {
                Confidence::High
            } else {
                Confidence::Medium
            },
        ))
    }

    /// Whether the one argument of `c` is declared as the class `name`.
    pub(crate) fn copied(&self, c: &Construction, name: &str) -> bool {
        let Some(ty) = c.argument.as_deref().filter(|_| c.arity == 1) else {
            return false;
        };
        let ty = crate::cross_file::cpp_class_name(ty);
        let aliases = self.scope.tables.aliases();
        ty == name
            || aliases
                .get(ty)
                .is_some_and(|to| to.len() == 1 && to[0] == name)
    }

    /// Whether the one argument of `c` cannot be an object of the class
    /// `name` that is copied without a constructor of the tree: `sig` copies,
    /// or the argument is of a type that no class of the tree is.
    fn surely_takes(&self, c: &Construction, sig: &str, name: &str) -> bool {
        let Some(ty) = c.argument.as_deref() else {
            return true;
        };
        if c.arity != 1 || c.literal || takes_a_reference_to(sig, name) {
            return true;
        }
        let bare = crate::cross_file::cpp_class_name(ty);
        let aliases = self.scope.tables.aliases();
        // `using Mode = enum_of_the_tree;`
        let stands_for = match aliases.get(bare).map(Vec::as_slice) {
            None => Some(bare),
            Some([one]) if !aliases.contains_key(one) => Some(one.as_str()),
            Some(_) => None,
        };
        let outside =
            !ty.is_empty() && stands_for.is_some_and(|t| !self.classes.contains_key(t));
        ty.ends_with('*')
            || outside
            || first_param_type(sig).is_some_and(|p| !bare.is_empty() && p == bare)
    }

    /// A constructor whose body did not merge with its declaration
    /// (`Status` there, `absl::Status` here) is in the graph twice. The
    /// class being visible, so is each declaration: the body stands down.
    fn one_per_declaration(
        &self,
        taken: Vec<CallableId>,
        ctors: &[(CallableId, &str)],
        files: &[FileId],
        name: &str,
    ) -> Vec<CallableId> {
        // A copy constructor's declaration is not that of another with one
        // parameter.
        let shape = |c: CallableId| {
            let sig = ctors.iter().find(|(id, _)| *id == c)?.1;
            Some((max_arity(c, ctors)?, takes_a_reference_to(sig, name)))
        };
        let declared: Vec<_> = taken
            .iter()
            .filter(|c| self.is_prototype(**c))
            .filter(|c| self.file_of(**c).is_some_and(|f| files.contains(&f)))
            .filter_map(|c| shape(*c))
            .collect();
        taken
            .iter()
            .copied()
            .filter(|c| {
                self.file_of(*c).is_some_and(|f| files.contains(&f))
                    || !shape(*c).is_some_and(|m| declared.contains(&m))
            })
            .collect()
    }

    /// The body of the constructor `c` declares, when one alone takes as
    /// many parameters, the copy and move constructors of `name` apart.
    fn body_of(
        &self,
        c: CallableId,
        ctors: &[(CallableId, &str)],
        name: &str,
    ) -> Option<CallableId> {
        let max = max_arity(c, ctors).filter(|_| self.is_prototype(c))?;
        let copies = |sig: &str| max == Some(1) && takes_a_reference_to(sig, name);
        let of_copy = ctors.iter().any(|(id, sig)| *id == c && copies(sig));
        let mut alike = ctors
            .iter()
            .filter(|(id, sig)| {
                *id != c && copies(sig) == of_copy && max_arity(*id, ctors) == Some(max)
            })
            .map(|(id, _)| *id);
        let body = alike.next().filter(|b| !self.is_prototype(*b))?;
        alike.next().is_none().then_some(body)
    }

    fn is_prototype(&self, c: CallableId) -> bool {
        self.graph
            .callables
            .get(&c)
            .is_some_and(|n| n.signature_hint.trim_end().ends_with(';'))
    }

    fn file_of(&self, c: CallableId) -> Option<FileId> {
        self.graph.callables.get(&c).map(|n| n.file)
    }

    /// The declarations of the class `written` names from `caller_qn`,
    /// among those the calling file sees.
    fn class_of(
        &self,
        written: &str,
        caller_qn: Option<&str>,
    ) -> Option<Vec<&(String, FileId)>> {
        let bare = written.rsplit("::").next().unwrap_or(written);
        let seen = |name: &str| -> Vec<&(String, FileId)> {
            self.classes
                .get(name)
                .into_iter()
                .flatten()
                .filter(|(_, f)| (self.nearness)(*f).is_some())
                .collect()
        };
        let mut decls = seen(bare);
        if decls.is_empty() {
            // `using Rect = TRect<float>; Rect r;`
            let [target] = self.scope.tables.aliases().get(bare)?.as_slice() else {
                return None;
            };
            decls = seen(target);
        } else if written.contains("::") {
            decls.retain(|(p, _)| {
                p.strip_suffix(written)
                    .is_some_and(|head| head.is_empty() || head.ends_with("::"))
            });
        } else {
            decls = self.scope.nearest(caller_qn.unwrap_or(""), decls);
        }
        // An include several files answer to is the weaker reading.
        if decls.len() > 1 && decls.iter().any(|d| !(self.doubtful)(d.1)) {
            decls.retain(|d| !(self.doubtful)(d.1));
        }
        // One class in two headers (a copied driver tree): a translation
        // unit holds one of them, the one included nearest.
        if decls.len() > 1 && decls.iter().all(|d| d.0 == decls[0].0) {
            let nearest = decls.iter().filter_map(|d| (self.nearness)(d.1)).max();
            decls.retain(|d| (self.nearness)(d.1) == nearest);
        }
        (!decls.is_empty()).then_some(decls)
    }
}

/// Whether the first parameter of `sig` is `const Name&`, `Name&` or
/// `Name&&`.
pub(crate) fn takes_a_reference_to(sig: &str, name: &str) -> bool {
    let list = crate::type_hints::param_list(sig).unwrap_or("");
    let first = list.split(',').next().unwrap_or(list);
    first.split_once('&').is_some_and(|(ty, _)| {
        let ty = ty.trim();
        let ty = ty.strip_prefix("const ").unwrap_or(ty);
        let ty = ty.strip_suffix(" const").unwrap_or(ty);
        crate::cross_file::cpp_class_name(ty.trim()) == name
    })
}

/// The class the first parameter of `sig` is of, a reference to it included.
fn first_param_type(sig: &str) -> Option<&str> {
    let list = crate::type_hints::param_list(sig)?;
    let first = list.split([',', '<', '&', '*']).next()?.trim();
    let ty = first.strip_prefix("const ").unwrap_or(first).trim();
    let ty = ty.split_whitespace().next()?;
    Some(crate::cross_file::cpp_class_name(ty))
}

/// The most arguments the constructor `c` takes (`Some(None)` when any
/// number).
fn max_arity(c: CallableId, ctors: &[(CallableId, &str)]) -> Option<Option<u32>> {
    let (_, sig) = ctors.iter().find(|(id, _)| *id == c)?;
    crate::type_hints::arity_range(sig).map(|(_, max)| max)
}
