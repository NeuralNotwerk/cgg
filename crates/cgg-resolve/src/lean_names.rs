//! Looking up the names of Lean 4 files ([`cgg_core::LeanFacts`]).
//!
//! A name is tried whole, then without its last part (which is then a member
//! of what the rest names), and each time in the namespaces around it from
//! the innermost out, then at the root and through the `open`s. A `private`
//! declaration is seen in its own file, a `protected` one not by its bare
//! name, another file's only through `import`, and one of the same file only
//! after it is declared.
//!
//! `x.f` is a member of the type `x` is written with. When nothing written
//! gives the type, the declarations named `f` that are members of something
//! are guesses.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use crate::factories::TopLevelBinding;
use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::stdlib::LEAN_COMMON_MEMBERS;
use cgg_core::{
    FileFacts, LeanDecl, LeanDeclKind, LeanExpr, LeanFacts, LeanHead, LeanScope,
    LeanSite, LeanType, LeanUse,
};

use crate::cross_file::CrossFileOutput;

/// Constructors of Lean's own types: `.some x` is `Option`'s unless the
/// type expected says otherwise.
const CORE_CONSTRUCTORS: &[&str] = &[
    "some", "none", "ok", "error", "inl", "inr", "cons", "nil", "zero", "succ", "intro",
    "refl", "mk", "isTrue", "isFalse", "true", "false", "lt", "eq", "gt", "done",
    "yield", "pure", "rfl",
];

/// How deep a chain of parents, abbreviations and result types is followed.
const MAX_STEPS: usize = 12;

#[derive(Debug)]
struct Decl<'a> {
    id: CallableId,
    file: FileId,
    path: &'a Path,
    start: u32,
    line: u32,
    full: &'a str,
    private: bool,
    protected: bool,
    signature: &'a str,
    facts: &'a LeanDecl,
}

/// The files a file's imports reach; whether each is surely the one meant.
type Reach = HashMap<FileId, bool>;

/// Every Lean declaration of the run.
#[derive(Debug, Default)]
pub(crate) struct LeanNames<'a> {
    decls: Vec<Decl<'a>>,
    by_name: HashMap<&'a str, Vec<usize>>,
    /// Members (`T.f`) by `f`.
    by_last: HashMap<&'a str, Vec<usize>>,
    tokens: HashMap<&'a str, Vec<usize>>,
    exports: HashMap<&'a str, Vec<(FileId, &'a str)>>,
    namespaces: HashSet<&'a str>,
    /// Each file's facts, and the index of its first declaration.
    files: HashMap<FileId, (&'a LeanFacts, usize)>,
    imports: HashMap<FileId, Vec<(FileId, bool)>>,
}

/// Where a name is written.
#[derive(Clone, Copy)]
struct Place<'p> {
    file: FileId,
    path: &'p Path,
    reach: &'p Reach,
    scope: &'p LeanScope,
    group: u32,
    byte: u32,
}

/// What is known of a value's type.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Ty {
    Unknown,
    /// Known, and nothing the tree could declare members of.
    Other,
    Declared(usize),
    /// A type of another library, by the name written.
    Outside(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    Sure,
    Candidates,
    NameOnly,
    /// Nothing says which of the members it is, if any: no edge.
    Refused,
    /// What a guess passed over: no edge.
    Other,
}

fn segments(path: &Path) -> Vec<String> {
    path.with_extension("")
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// The identifiers of a signature.
fn words(signature: &str) -> impl Iterator<Item = &str> {
    signature.split(|c: char| !c.is_alphanumeric() && !matches!(c, '_' | '\''))
}

/// How many leading directories two files share.
fn shared(a: &Path, b: &Path) -> usize {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .count()
}

/// `A.B.C`, `A.B`, `A`.
fn levels(ns: &str) -> impl Iterator<Item = &str> {
    std::iter::successors((!ns.is_empty()).then_some(ns), |n| {
        n.rsplit_once('.').map(|(o, _)| o)
    })
}

impl<'a> LeanNames<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        by_span: &HashMap<(FileId, u32, u32), CallableId>,
    ) -> Self {
        let mut out = Self::default();
        let lean: Vec<(&FileFacts, &LeanFacts)> = facts
            .iter()
            .filter_map(|f| Some((f, f.lean.as_deref()?)))
            .collect();
        if lean.is_empty() {
            return out;
        }
        for (f, l) in &lean {
            out.files.insert(f.file, (*l, out.decls.len()));
            for (d, decl) in f.definitions.iter().zip(&l.decls) {
                let k = out.decls.len();
                // Two definitions of one span cannot be: each has its own.
                let id = by_span
                    .get(&(f.file, d.start_byte, d.end_byte))
                    .copied()
                    .unwrap_or_default();
                out.decls.push(Decl {
                    id,
                    file: f.file,
                    path: &f.path,
                    start: d.start_byte,
                    line: d.start_line,
                    full: &d.qualified_name,
                    private: d.visibility == "private",
                    protected: d.visibility == "protected",
                    signature: &d.signature_hint,
                    facts: decl,
                });
                match decl.kind {
                    LeanDeclKind::Token => {
                        out.tokens.entry(&d.qualified_name).or_default().push(k);
                        continue;
                    }
                    LeanDeclKind::Local => continue,
                    _ => {}
                }
                out.by_name.entry(&d.qualified_name).or_default().push(k);
                if let Some((owner, last)) = d.qualified_name.rsplit_once('.') {
                    out.by_last.entry(last).or_default().push(k);
                    out.namespaces.extend(levels(owner));
                }
            }
            for (alias, target, _) in &l.exports {
                out.exports
                    .entry(alias.as_str())
                    .or_default()
                    .push((f.file, target.as_str()));
            }
        }
        out.link_imports(&lean);
        out
    }

    /// A module is a file path from some package root, which is not read:
    /// `import A.B` is the `A/B.lean` nearest the importing file.
    fn link_imports(&mut self, lean: &[(&'a FileFacts, &'a LeanFacts)]) {
        let mut by_suffix: HashMap<String, Vec<(FileId, &Path)>> = HashMap::new();
        for (f, _) in lean {
            let segs = segments(&f.path);
            for i in 0..segs.len() {
                by_suffix
                    .entry(segs[i..].join("."))
                    .or_default()
                    .push((f.file, &f.path));
            }
        }
        for (f, _) in lean {
            let mut to: Vec<(FileId, bool)> = Vec::new();
            for i in f.imports.iter().filter(|i| i.kind == "import") {
                let Some(all) = by_suffix.get(i.path.trim()) else {
                    continue;
                };
                let best = all.iter().map(|(_, p)| shared(&f.path, p)).max();
                to.extend(
                    all.iter()
                        .filter(|(_, p)| Some(shared(&f.path, p)) == best)
                        .map(|(g, _)| (*g, all.len() == 1)),
                );
            }
            to.sort();
            to.dedup_by_key(|(g, _)| *g);
            self.imports.insert(f.file, to);
        }
    }

    /// `file` and every file its imports reach.
    fn reach(&self, file: FileId) -> Reach {
        let mut seen: Reach = HashMap::from([(file, true)]);
        let mut stack = vec![file];
        while let Some(f) = stack.pop() {
            let sure = seen[&f];
            for &(g, certain) in self.imports.get(&f).map_or(&[][..], Vec::as_slice) {
                let now = sure && certain;
                match seen.get(&g) {
                    Some(old) if *old || !now => {}
                    _ => {
                        seen.insert(g, now);
                        stack.push(g);
                    }
                }
            }
        }
        seen
    }

    fn sees(&self, k: usize, at: &Place<'_>) -> bool {
        let d = &self.decls[k];
        if d.file == at.file {
            d.start < at.byte || d.facts.group == at.group || at.group == u32::MAX
        } else {
            !d.private && at.reach.contains_key(&d.file)
        }
    }

    /// The declarations with exactly this name.
    fn exact(&self, name: &str, bare: bool, at: &Place<'_>) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|k| !(bare && self.decls[*k].protected) && self.sees(*k, at))
            .collect();
        // Two libraries that both declare it: the nearer copy.
        if out.len() > 1 {
            let best = out
                .iter()
                .map(|k| shared(at.path, self.decls[*k].path))
                .max();
            out.retain(|k| Some(shared(at.path, self.decls[*k].path)) == best);
        }
        if out.is_empty() {
            for (file, target) in self.exports.get(name).into_iter().flatten() {
                if at.reach.contains_key(file) && *target != name {
                    out = self.direct(target, at);
                    if out.is_empty() {
                        // `export A (x)` inside a namespace that holds `A`.
                        out = levels(name)
                            .skip(1)
                            .map(|ns| self.direct(&format!("{ns}.{target}"), at))
                            .find(|v| !v.is_empty())
                            .unwrap_or_default();
                    }
                }
            }
        }
        out
    }

    fn direct(&self, name: &str, at: &Place<'_>) -> Vec<usize> {
        self.by_name
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|k| self.sees(*k, at))
            .collect()
    }

    /// The declarations the first parts of a path name, and how many parts.
    fn global<S: AsRef<str>>(
        &self,
        parts: &[S],
        at: &Place<'_>,
    ) -> Option<(Vec<usize>, usize)> {
        let names: Vec<&str> = parts.iter().map(AsRef::as_ref).collect();
        if names.first() == Some(&"_root_") {
            return (2..=names.len()).rev().find_map(|n| {
                let found = self.exact(&names[1..n].join("."), false, at);
                (!found.is_empty()).then_some((found, n))
            });
        }
        (1..=names.len()).rev().find_map(|n| {
            let found = self.whole(&names[..n].join("."), n == 1, at);
            (!found.is_empty()).then_some((found, n))
        })
    }

    fn whole(&self, name: &str, bare: bool, at: &Place<'_>) -> Vec<usize> {
        for ns in levels(&at.scope.namespace) {
            let found = self.exact(&format!("{ns}.{name}"), bare, at);
            if !found.is_empty() {
                return found;
            }
        }
        let mut found = self.exact(name, false, at);
        if !bare && !found.is_empty() {
            return found;
        }
        for open in &at.scope.opens {
            let Some(original) = opened(open, name) else {
                continue;
            };
            // `open B` inside `A` opens `A.B` as well.
            let inside =
                levels(&at.scope.namespace).map(|ns| format!("{ns}.{}", open.namespace));
            let through = at
                .scope
                .opens
                .iter()
                .map(|o| format!("{}.{}", o.namespace, open.namespace));
            for ns in std::iter::once(open.namespace.clone())
                .chain(inside)
                .chain(through)
            {
                if self.namespaces.contains(ns.as_str()) {
                    found.extend(self.exact(&format!("{ns}.{original}"), bare, at));
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        found
    }

    /// The place a declaration is written at, seen from `reach`.
    fn place_of<'p>(&'p self, k: usize, reach: &'p Reach) -> Option<Place<'p>> {
        let d = &self.decls[k];
        Some(Place {
            file: d.file,
            path: d.path,
            reach,
            scope: self
                .files
                .get(&d.file)?
                .0
                .scopes
                .get(d.facts.scope as usize)?,
            group: d.facts.group,
            byte: d.start,
        })
    }

    fn ty(&self, ty: &LeanType, at: &Place<'_>, steps: usize) -> Ty {
        if steps == 0 {
            return Ty::Unknown;
        }
        match ty {
            LeanType::Unknown => Ty::Unknown,
            LeanType::Other => Ty::Other,
            LeanType::Named(n) => {
                let parts: Vec<&str> = n.split('.').collect();
                match self.global(&parts, at) {
                    Some((found, n)) if n == parts.len() => match found[..] {
                        [k] => Ty::Declared(k),
                        _ => Ty::Unknown,
                    },
                    _ => Ty::Outside(n.trim_start_matches("_root_.").to_string()),
                }
            }
            LeanType::Of(e) => self.value(e, at, steps - 1),
        }
    }

    /// The type of what a declaration gives.
    fn result(&self, k: usize, reach: &Reach, steps: usize) -> Ty {
        self.place_of(k, reach).map_or(Ty::Unknown, |at| {
            self.ty(&self.decls[k].facts.result, &at, steps)
        })
    }

    fn value(&self, e: &LeanExpr, at: &Place<'_>, steps: usize) -> Ty {
        if steps == 0 {
            return Ty::Unknown;
        }
        let (mut ty, rest) = match &e.head {
            LeanHead::Def(i) => match self.files.get(&at.file) {
                Some((_, first)) => (
                    self.result(first + *i as usize, at.reach, steps - 1),
                    e.parts.get(1..).unwrap_or(&[]),
                ),
                None => return Ty::Unknown,
            },
            LeanHead::Member(t) => (self.ty(t, at, steps - 1), &e.parts[..]),
            LeanHead::Global => match self.global(&e.parts, at) {
                Some((found, n)) => {
                    let [k] = found[..] else { return Ty::Unknown };
                    let rest = &e.parts[n..];
                    if self.decls[k].facts.kind == LeanDeclKind::Type && !rest.is_empty()
                    {
                        // `P.mk x` is a `P`.
                        if rest == ["mk"] {
                            return Ty::Declared(k);
                        }
                        return Ty::Unknown;
                    }
                    (self.result(k, at.reach, steps - 1), rest)
                }
                None => return Ty::Unknown,
            },
        };
        for name in rest {
            ty = match self.member(&ty, name, at, steps - 1)[..] {
                [k] => self.result(k, at.reach, steps - 1),
                _ => return Ty::Unknown,
            };
        }
        ty
    }

    /// The declarations `name` is as a member of `ty`.
    fn member(&self, ty: &Ty, name: &str, at: &Place<'_>, steps: usize) -> Vec<usize> {
        if steps == 0 {
            return Vec::new();
        }
        match ty {
            Ty::Unknown | Ty::Other => Vec::new(),
            Ty::Outside(t) => {
                let found = levels(&at.scope.namespace)
                    .map(|ns| self.exact(&format!("{ns}.{t}.{name}"), false, at))
                    .find(|v| !v.is_empty())
                    .unwrap_or_else(|| self.exact(&format!("{t}.{name}"), false, at));
                if !found.is_empty() {
                    return found;
                }
                // `HashMap` after `open Std` is `Std.HashMap`.
                at.scope
                    .opens
                    .iter()
                    .map(|o| {
                        self.exact(&format!("{}.{t}.{name}", o.namespace), false, at)
                    })
                    .find(|v| !v.is_empty())
                    .unwrap_or_default()
            }
            Ty::Declared(k) => {
                let d = &self.decls[*k];
                let found = self.exact(&format!("{}.{name}", d.full), false, at);
                if !found.is_empty() {
                    return found;
                }
                let Some(place) = self.place_of(*k, at.reach) else {
                    return Vec::new();
                };
                let above = d.facts.parents.iter().chain(&d.facts.unfolds);
                above
                    .map(|p| {
                        let up = self.ty(&LeanType::Named(p.clone()), &place, steps - 1);
                        self.member(&up, name, at, steps - 1)
                    })
                    .find(|v| !v.is_empty())
                    .unwrap_or_default()
            }
        }
    }

    /// What `x.name` is when nothing gives the type of `x`: the one member of
    /// the name whose type the declaration around it is about, else the only
    /// one in sight, if the name is not one libraries' types have too. With
    /// it, every member of the name in sight.
    fn guess(
        &self,
        name: &str,
        about: &HashSet<usize>,
        at: &Place<'_>,
    ) -> (Option<usize>, Vec<usize>) {
        let found: Vec<usize> = self
            .by_last
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|k| self.sees(*k, at))
            .collect();
        let near: Vec<usize> = found
            .iter()
            .copied()
            .filter(|k| {
                let (owner, _) = self.decls[*k].full.rsplit_once('.').unwrap_or_default();
                about.iter().any(|t| self.decls[*t].full == owner)
            })
            .collect();
        match (&near[..], &found[..]) {
            ([k], _) => (Some(*k), found),
            ([], [k]) if LEAN_COMMON_MEMBERS.binary_search(&name).is_err() => {
                (Some(*k), found)
            }
            _ => (None, found),
        }
    }

    /// What each declaration of a file is about: the types and predicates its
    /// signature names, and those it is a member of.
    fn about(
        &self,
        lean: &LeanFacts,
        first: usize,
        at: &Place<'_>,
    ) -> Vec<HashSet<usize>> {
        let mut out: Vec<HashSet<usize>> = vec![HashSet::new(); lean.decls.len()];
        for (i, types) in out.iter_mut().enumerate() {
            let mut full = self.decls[first + i].full;
            while let Some((owner, _)) = full.rsplit_once('.') {
                let all = self.by_name.get(owner).into_iter().flatten().copied();
                types.extend(all);
                full = owner;
            }
        }
        for s in lean.sites.iter().filter(|s| s.how == LeanUse::Signature) {
            let (Some(o), Some(scope), Some((last, byte))) =
                (s.owner, lean.scopes.get(s.scope as usize), s.parts.last())
            else {
                continue;
            };
            let at = Place {
                scope,
                group: s.group,
                byte: *byte,
                ..*at
            };
            let names: Vec<&str> = s.parts.iter().map(|(n, _)| n.as_str()).collect();
            let found = match self.global(&names, &at) {
                Some((found, n)) if n == names.len() => found,
                // `t.Balanced n`: any `Balanced` in sight.
                _ if names.len() > 1 || s.head != LeanHead::Global => {
                    let all = self.by_last.get(last.as_str()).into_iter().flatten();
                    all.copied().filter(|k| self.sees(*k, &at)).collect()
                }
                _ => Vec::new(),
            };
            out[o as usize].extend(found);
        }
        out
    }

    /// What `.name` is, whose type is not written beside it: the one
    /// constructor or member of the name, or the one whose type the
    /// declaration around it mentions.
    fn dotted(
        &self,
        name: &str,
        owner: Option<usize>,
        at: &Place<'_>,
    ) -> Option<(usize, How)> {
        let found: Vec<usize> = self
            .by_last
            .get(name)
            .into_iter()
            .flatten()
            .copied()
            .filter(|k| {
                self.decls[*k].facts.kind != LeanDeclKind::Field && self.sees(*k, at)
            })
            .collect();
        let mentioned: Vec<usize> = found
            .iter()
            .copied()
            .filter(|k| {
                let ty = self.decls[*k].full.rsplit('.').nth(1).unwrap_or("");
                owner.is_some_and(|o| words(self.decls[o].signature).any(|w| w == ty))
            })
            .collect();
        match (&mentioned[..], &found[..]) {
            ([k], _) => Some((*k, How::NameOnly)),
            ([], [k]) if !CORE_CONSTRUCTORS.contains(&name) => {
                let sole = self.decls[*k].facts.kind == LeanDeclKind::Constructor
                    || LEAN_COMMON_MEMBERS.binary_search(&name).is_err();
                Some((*k, if sole { How::NameOnly } else { How::Refused }))
            }
            _ => None,
        }
    }

    /// What each part of a site names: `(byte, declarations, how sure)`.
    fn bind(
        &self,
        s: &LeanSite,
        at: &Place<'_>,
        first: usize,
        about: &[HashSet<usize>],
        cap: usize,
    ) -> Vec<(u32, Vec<usize>, How)> {
        let mut out = Vec::new();
        let sure = |found: &[usize]| {
            let one = found.len() == 1
                && at.reach.get(&self.decls[found[0]].file).copied() == Some(true);
            if one { How::Sure } else { How::Candidates }
        };
        let owner = s.owner.map(|o| first + o as usize);
        let none = HashSet::new();
        let about = s.owner.map_or(&none, |o| &about[o as usize]);
        let guess = |name: &str, byte: u32| {
            let (k, all) = self.guess(name, about, at);
            let rest: Vec<usize> = all.into_iter().filter(|x| Some(*x) != k).collect();
            let others = if k.is_some() {
                How::Other
            } else {
                How::Refused
            };
            [
                (byte, Vec::from_iter(k), How::NameOnly),
                (byte, rest, others),
            ]
            .into_iter()
            .filter(|(_, found, _)| !found.is_empty())
        };
        let names: Vec<&str> = s.parts.iter().map(|(n, _)| n.as_str()).collect();
        let Some(&(_, byte)) = s.parts.first() else {
            return out;
        };
        // The word of a `macro` or `elab` is no longer a name.
        if names.len() == 1
            && s.head == LeanHead::Global
            && !matches!(s.how, LeanUse::Dot | LeanUse::Pattern)
            && let Some(all) = self.tokens.get(names[0])
        {
            // `exact` of a `conv` block is not the tactic, nor is a tactic a
            // term.
            let fits = |k: &usize| match &self.decls[*k].facts.result {
                LeanType::Named(c) if c == "tactic" => s.how == LeanUse::Tactic,
                LeanType::Named(c) if c == "term" || c == "command" => {
                    s.how != LeanUse::Tactic
                }
                LeanType::Named(_) => false,
                _ => true,
            };
            let mut found: Vec<usize> = all
                .iter()
                .copied()
                .filter(|k| fits(k) && self.sees(*k, at))
                .collect();
            // Each section may have its own: the last one before the use.
            if let Some(k) = found
                .iter()
                .copied()
                .filter(|k| self.decls[*k].private)
                .max_by_key(|k| self.decls[*k].start)
            {
                found = vec![k];
            }
            if !found.is_empty() {
                if found.len() <= cap.max(1) {
                    let how = sure(&found);
                    out.push((byte, found, how));
                }
                return out;
            }
        }
        let (mut ty, mut next) = match (&s.head, s.how) {
            (_, LeanUse::Tactic) => return out,
            (LeanHead::Def(i), _) => {
                let k = first + *i as usize;
                out.push((byte, vec![k], How::Sure));
                (self.result(k, at.reach, MAX_STEPS), 1)
            }
            (LeanHead::Global, LeanUse::Dot) => {
                out.extend(
                    self.dotted(names[0], owner, at)
                        .map(|(k, how)| (byte, vec![k], how)),
                );
                return out;
            }
            (LeanHead::Global, how) => {
                let Some((mut found, n)) = self.global(&names, at) else {
                    // `h.trans` of an `h` that nothing binds: a variable
                    // Lean adds itself, or a library's theorem. Libraries'
                    // namespaces are capital.
                    let value = names[0].starts_with(char::is_lowercase);
                    if value && how != LeanUse::Pattern && names.len() > 1 {
                        for (name, byte) in &s.parts[1..] {
                            out.extend(guess(name, *byte));
                        }
                    }
                    return out;
                };
                if how == LeanUse::Pattern {
                    found.retain(|k| {
                        self.decls[*k].facts.kind == LeanDeclKind::Constructor
                            || names.len() > 1
                    });
                    if found.is_empty() || n < names.len() {
                        return out;
                    }
                }
                let certain = sure(&found);
                let ty = match found[..] {
                    [k] if self.decls[k].facts.kind == LeanDeclKind::Type
                        && n < names.len() =>
                    {
                        // `P.mk`; `P.rec` and the like are Lean's own.
                        if names[n] == "mk" {
                            out.push((s.parts[n].1, vec![k], certain));
                        }
                        return out;
                    }
                    [k] => self.result(k, at.reach, MAX_STEPS),
                    _ => Ty::Other,
                };
                if found.len() <= cap.max(1) {
                    out.push((s.parts[n - 1].1, found, certain));
                }
                (ty, n)
            }
            (LeanHead::Member(t), _) => (self.ty(t, at, MAX_STEPS), 0),
        };
        while let Some((name, byte)) = s.parts.get(next) {
            next += 1;
            let found = self.member(&ty, name, at, MAX_STEPS);
            if found.is_empty() {
                if ty == Ty::Unknown {
                    out.extend(guess(name, *byte));
                }
                ty = Ty::Unknown;
                continue;
            }
            ty = match found[..] {
                [k] => self.result(k, at.reach, MAX_STEPS),
                _ => Ty::Unknown,
            };
            let how = sure(&found);
            out.push((*byte, found, how));
        }
        out
    }
}

/// The name in the opened namespace that `name` stands for.
fn opened<'n>(open: &'n cgg_core::LeanOpen, name: &'n str) -> Option<&'n str> {
    if let Some((original, _)) = open.names.iter().find(|(_, w)| w == name) {
        return Some(original);
    }
    (!open.partial && !open.hiding.iter().any(|h| h == name)).then_some(name)
}

/// Bind every name of a Lean file.
pub(crate) fn resolve_file(
    facts: &FileFacts,
    names: &LeanNames<'_>,
    fanout_cap: usize,
) -> CrossFileOutput {
    let mut out = CrossFileOutput::default();
    let Some(&(lean, first)) = names.files.get(&facts.file) else {
        return out;
    };
    let reach = names.reach(facts.file);
    let about = names.about(
        lean,
        first,
        &Place {
            file: facts.file,
            path: &facts.path,
            reach: &reach,
            scope: &LeanScope::default(),
            group: 0,
            byte: 0,
        },
    );
    let live = |found: &[usize], s: &LeanSite, byte, confidence| TopLevelBinding {
        file: facts.file,
        site_byte: byte,
        site_line: s.line,
        name: s.parts.last().map(|(n, _)| n.clone()).unwrap_or_default(),
        targets: found.iter().map(|k| names.decls[*k].id).collect(),
        confidence,
        bound: true,
        exclusive: true,
    };
    for s in &lean.sites {
        let (Some(scope), Some(&(_, byte))) =
            (lean.scopes.get(s.scope as usize), s.parts.first())
        else {
            continue;
        };
        let at = Place {
            file: facts.file,
            path: &facts.path,
            reach: &reach,
            scope,
            group: s.group,
            byte,
        };
        let owner = s.owner.map(|o| first + o as usize);
        for (byte, found, how) in names.bind(s, &at, first, &about, fanout_cap) {
            let edge = match how {
                How::Sure => Some((Confidence::High, None)),
                How::Candidates => {
                    Some((Confidence::Medium, Some(Uncertainty::Candidates)))
                }
                How::NameOnly if found.len() > 1 => {
                    Some((Confidence::Medium, Some(Uncertainty::Candidates)))
                }
                How::NameOnly => Some((Confidence::Medium, Some(Uncertainty::NameOnly))),
                // One of them may be what runs: none is dead for want of an
                // edge.
                How::Refused | How::Other if found.len() <= fanout_cap => {
                    out.top_level.push(live(&found, s, byte, Confidence::Low));
                    None
                }
                How::Refused | How::Other => None,
            };
            let Some((confidence, uncertain)) = edge else {
                if how == How::Refused {
                    let at = s.parts.iter().position(|(_, b)| *b == byte).unwrap_or(0);
                    let receiver: Vec<&str> =
                        s.parts[..at].iter().map(|(n, _)| n.as_str()).collect();
                    out.unresolved.push(AuditUnresolvedCall::new(
                        owner.map(|o| names.decls[o].id),
                        facts.file,
                        s.line,
                        byte,
                        s.parts[at].0.clone(),
                        receiver.join("."),
                        UnresolvedReason::CandidatesInOtherFiles {
                            candidates: found.len() as u32,
                        },
                    ));
                }
                continue;
            };
            // A recursive type names itself, and its constructors name it.
            let itself = |k: usize| {
                let is_type = names.decls[k].facts.kind == LeanDeclKind::Type;
                is_type
                    && owner.is_some_and(|o| {
                        let d = &names.decls[o];
                        o == k
                            || d.facts.kind == LeanDeclKind::Constructor
                                && d.full
                                    .rsplit_once('.')
                                    .is_some_and(|(t, _)| t == names.decls[k].full)
                    })
            };
            let found: Vec<usize> = found.into_iter().filter(|k| !itself(*k)).collect();
            if found.is_empty() {
                continue;
            }
            match owner {
                // An attribute stands before the declaration it is on.
                Some(o) => out.edges.extend(found.iter().map(|k| CallEdge {
                    src: names.decls[o].id,
                    dst: names.decls[*k].id,
                    site_line: s.line.max(names.decls[o].line),
                    site_byte: byte.max(names.decls[o].start),
                    confidence,
                    via: if s.how == LeanUse::Attribute {
                        Via::Reference
                    } else {
                        Via::Direct
                    },
                    resolver: ResolverId::new("lean"),
                    weight: 1,
                    uncertain,
                    removed: false,
                })),
                None => out.top_level.push(live(&found, s, byte, confidence)),
            }
        }
    }
    out
}
