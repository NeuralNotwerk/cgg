//! What a Dart chain of names is a value of (`store.log`, `p.open().await`,
//! as [`cgg_lang::receiver::dart_chain`] writes it), read from the scope it
//! is written in: a local or parameter, a member of the class around it, a
//! top-level name of its library or of an import, or an import's prefix.

use super::{Members, Settled, owner_of};
use crate::scope::FileLocals;
use crate::spans::SpanIndex;
use crate::type_hints::{LocalIndex, collect_param_types, declared_as, def_type_params};
use cgg_core::{DefRecord, DefVariant, FileFacts, ScopedType, ids::FileId};
use std::collections::{HashMap, HashSet};

/// A chain read through more declarations than this stays unknown.
const MAX_STEPS: u8 = 8;

/// One top-level variable, getter or function.
#[derive(Clone, Copy)]
pub(super) enum Global<'a> {
    /// The variable's type, as its file writes it.
    Var(&'a FileFacts, &'a str),
    Function(&'a FileFacts, &'a DefRecord),
}

impl<'a> Global<'a> {
    fn file(&self) -> &'a FileFacts {
        match self {
            Global::Var(f, _) | Global::Function(f, _) => f,
        }
    }
}

/// Every top-level value and function of the tree's Dart files, by name.
#[derive(Default)]
pub(super) struct Globals<'a>(HashMap<&'a str, Vec<Global<'a>>>);

impl<'a> Globals<'a> {
    pub(super) fn build(facts: &'a [FileFacts]) -> Self {
        let mut by_name: HashMap<&'a str, Vec<Global<'a>>> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "dart") {
            for v in &f.module_types {
                let var = Global::Var(f, v.type_name.as_str());
                by_name.entry(&v.var_name).or_default().push(var);
            }
            // What a getter gives back stands among the variables, and a
            // setter gives nothing.
            let read: HashSet<&str> =
                f.module_types.iter().map(|v| v.var_name.as_str()).collect();
            for d in &f.definitions {
                if d.variant != DefVariant::InherentMethod
                    && !read.contains(d.simple_name.as_str())
                    && d.qualified_name == d.simple_name
                    && !d.is_nested_fn()
                {
                    let function = Global::Function(f, d);
                    by_name.entry(&d.simple_name).or_default().push(function);
                }
            }
        }
        Self(by_name)
    }
}

/// The scopes of one file, built when a chain of it is read.
pub(super) struct Scopes<'f> {
    locals: FileLocals,
    types: LocalIndex<'f>,
    spans: SpanIndex,
    /// The types a name has over part of a scope: a typed closure
    /// parameter's, a pattern's, a checked variable's.
    scoped: HashMap<String, Vec<ScopedType>>,
}

impl<'f> Scopes<'f> {
    pub(super) fn build(f: &'f FileFacts) -> Self {
        Self {
            locals: FileLocals::build(f),
            types: LocalIndex::build(f),
            spans: SpanIndex::build(&f.definitions),
            scoped: by_name(&f.scoped_types),
        }
    }

    /// The type a pattern, a closure's parameter or a check gives `name` at
    /// `site`, the innermost first.
    fn scoped_at(&self, name: &str, site: u32) -> Option<&str> {
        self.scoped
            .get(name)?
            .iter()
            .filter(|t| t.start_byte <= site && site < t.end_byte)
            .max_by_key(|t| t.start_byte)
            .map(|t| t.type_name.as_str())
    }

    pub(super) fn promote(&mut self, promoted: &[ScopedType]) {
        for (name, types) in by_name(promoted) {
            self.scoped.entry(name).or_default().extend(types);
        }
    }
}

fn by_name(types: &[ScopedType]) -> HashMap<String, Vec<ScopedType>> {
    let mut out: HashMap<String, Vec<ScopedType>> = HashMap::new();
    for t in types {
        out.entry(t.name.clone()).or_default().push(t.clone());
    }
    out
}

/// Where a chain is written.
#[derive(Clone, Copy)]
pub(super) struct Place<'p> {
    /// The byte, and the scopes there; `None` in a field's or a top-level
    /// variable's initializer, which sees no local.
    pub(super) site: Option<(u32, &'p Scopes<'p>)>,
    /// The class around it.
    pub(super) owner: Option<&'p str>,
}

/// What the first name of a chain is.
enum Head<'h> {
    /// A value, or for a prefixed `p.Foo` a type, and how many segments
    /// name it.
    Value(Settled, usize),
    /// A type behind an import's prefix.
    Type(&'h str, usize),
}

/// `Db` of `Future<Db>` and `FutureOr<Db>`.
fn future_of(ty: &str) -> Option<&str> {
    let ty = ty.trim().trim_end_matches('?');
    ty.strip_prefix("Future<")
        .or_else(|| ty.strip_prefix("FutureOr<"))?
        .strip_suffix('>')
}

/// `Foo` where the signature `sig` declares the parameter `name` a
/// `Future<Foo>`.
fn future_parameter<'s>(sig: &'s str, name: &str) -> Option<&'s str> {
    let (_, params) = sig.split_once('(')?;
    let mut rest = params;
    while let Some(at) = rest.find("Future") {
        let from = &rest[at..];
        rest = &from["Future".len()..];
        let Some(open) = from
            .find('<')
            .filter(|i| matches!(&from[..*i], "Future" | "FutureOr"))
        else {
            continue;
        };
        let Some((inner, after)) = from[open + 1..].split_once('>') else {
            continue;
        };
        let after = after.trim_start_matches('?');
        let end = after.trim_start();
        let named = end
            .strip_prefix(name)
            .is_some_and(|r| !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'));
        if named && end.len() < after.len() {
            let inner = inner.trim().trim_end_matches('?');
            let plain = inner.chars().all(|c| c.is_alphanumeric() || c == '_');
            let class = super::names_type("dart", inner)
                && inner.chars().count() > 1
                && !cgg_core::stdlib::is_top_type("dart", inner);
            return (plain && class).then_some(inner);
        }
    }
    None
}

/// The type `await` yields for the `Future` the Dart function `d` is declared
/// to return.
pub(super) fn future_return(d: &DefRecord) -> Option<&str> {
    let head = d.signature_hint.split('(').next()?;
    let head = head.trim_end().strip_suffix(d.simple_name.as_str())?;
    let head = head.trim_end();
    let head = head.strip_suffix(" get").unwrap_or(head);
    let at = head.find("Future<").or_else(|| head.find("FutureOr<"))?;
    let named = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.' | '<');
    if head[..at].ends_with(named) {
        return None;
    }
    let inner = future_of(&head[at..])?.trim_end_matches('?');
    let bare = inner.split('<').next().unwrap_or(inner);
    let known = bare.starts_with(char::is_uppercase)
        && bare.chars().count() > 1
        && !cgg_core::stdlib::is_top_type("dart", bare)
        && !cgg_core::stdlib::is_awaitable_type("dart", bare);
    known.then_some(bare)
}

impl<'a> Members<'a> {
    /// The type of the value the chain `written` names at `at` in `f`.
    pub(super) fn dart_value(&self, f: &FileFacts, at: Place, written: &str) -> Settled {
        self.dart_value_in(f, at, written, 0)
    }

    fn dart_value_in(
        &self,
        f: &FileFacts,
        at: Place,
        written: &str,
        depth: u8,
    ) -> Settled {
        if depth > MAX_STEPS || written.is_empty() {
            return Settled::Unknown;
        }
        let segments: Vec<&str> = written.split('.').collect();
        if super::names_type("dart", segments[0]) {
            return self.settled(f, written);
        }
        let (ty, used) = match self.dart_head(f, at, &segments, depth) {
            Some(Head::Value(Settled::Type(ty), used)) => (ty, used),
            Some(Head::Type(ty, used)) => (ty.to_string(), used),
            _ => return Settled::Unknown,
        };
        // `p.Foo.shared`: no base lends a static member.
        let of_type = used > 0 && !segments[used - 1].ends_with(')') && {
            segments[used - 1] == ty
        };
        let settled = self.walk("dart", ty, false, &segments[used..], of_type, false);
        match settled {
            Settled::Type(ty) if !self.dart_type_parameter(f, at, &ty) => {
                Settled::Type(ty)
            }
            _ => Settled::Unknown,
        }
    }

    /// Whether `ty` is a type parameter of the class or function at `at`.
    fn dart_type_parameter(&self, f: &FileFacts, at: Place, ty: &str) -> bool {
        at.owner
            .is_some_and(|o| self.type_params.contains(&(o, ty)))
            || at.site.is_some_and(|(site, scopes)| {
                scopes
                    .spans
                    .enclosing(&f.definitions, site)
                    .is_some_and(|d| {
                        def_type_params(&f.definitions[d].signature_hint).contains(&ty)
                    })
            })
    }

    fn dart_head<'h>(
        &self,
        f: &FileFacts,
        at: Place,
        segments: &[&'h str],
        depth: u8,
    ) -> Option<Head<'h>> {
        let name = segments[0].strip_suffix("()").unwrap_or(segments[0]);
        let call = segments[0].ends_with(')');
        if name == "this" {
            return Some(Head::Value(Settled::Type(at.owner?.to_string()), 1));
        }
        if name == "super" {
            // `super.x`: a base's member, whatever the class itself declares.
            let next = segments.get(1)?;
            let member = next.strip_suffix("()").unwrap_or(next);
            let m = self
                .bases
                .bases_of("dart", at.owner?)
                .find_map(|b| self.member("dart", b, member))?;
            return match &m.ty {
                super::MemberType::Of(t) if !next.ends_with(')') || m.function => {
                    Some(Head::Value(Settled::Type(t.clone()), 2))
                }
                _ => None,
            };
        }
        if let Some((site, scopes)) = at.site
            && !call
            && let Some(ty) = scopes.scoped_at(name, site)
        {
            let ty = self.settled(f, ty);
            return Some(Head::Value(ty, 1));
        }
        if let Some((site, scopes)) = at.site
            && let Some(b) = scopes.locals.binding_decl_at(name, site)
        {
            if call {
                return None;
            }
            let ty = match declared_as(&scopes.types, name, &b) {
                Some(lt) => {
                    let there = Place {
                        site: Some((lt.scope_byte, scopes)),
                        ..at
                    };
                    self.dart_value_in(f, there, &lt.type_name, depth + 1)
                }
                None if b.param => self.dart_parameter(f, scopes, name, &b)?,
                None => return None,
            };
            return Some(Head::Value(ty, 1));
        }
        let member = |m: &super::Member| match &m.ty {
            super::MemberType::Of(t) if !call || m.function => {
                Some(Head::Value(Settled::Type(t.clone()), 1))
            }
            _ => None,
        };
        if let Some(own) = at.owner.and_then(|o| self.of.get(&("dart", o, name))) {
            return member(own);
        }
        if let Some(all) = self.globals.0.get(name) {
            let files: Vec<FileId> = all.iter().map(|g| g.file().file).collect();
            if let Some(seen) = self.lib.dart_declaring(f.file, None, name, &files) {
                return Some(Head::Value(self.dart_global(all, &seen, call, depth)?, 1));
            }
        }
        if let Some(inherited) = at.owner.and_then(|o| self.member("dart", o, name)) {
            return member(inherited);
        }
        // `p.make()`, `p.db`, `p.Foo`: through an import's prefix.
        let next = segments.get(1).filter(|_| !call)?;
        if !self.lib.dart_prefix(f.file, name) {
            return None;
        }
        let bare = next.strip_suffix("()").unwrap_or(next);
        if cgg_lang::receiver::dart_type_name(bare) {
            let inside = self.lib.dart_prefix_provides(f.file, name, bare);
            return inside.then_some(Head::Type(bare, 2));
        }
        let all = self.globals.0.get(bare)?;
        let files: Vec<FileId> = all.iter().map(|g| g.file().file).collect();
        let seen = self.lib.dart_declaring(f.file, Some(name), bare, &files)?;
        let ty = self.dart_global(all, &seen, next.ends_with(')'), depth)?;
        Some(Head::Value(ty, 2))
    }

    /// The type the top-level declarations of one name in the files `seen`
    /// agree on.
    fn dart_global(
        &self,
        all: &[Global],
        seen: &[FileId],
        call: bool,
        depth: u8,
    ) -> Option<Settled> {
        let mut agreed: Option<String> = None;
        for g in all.iter().filter(|g| seen.contains(&g.file().file)) {
            let ty = match *g {
                Global::Var(f, written) if !call => {
                    let at = Place {
                        site: None,
                        owner: None,
                    };
                    self.dart_value_in(f, at, written, depth + 1)
                }
                Global::Var(..) => return None,
                Global::Function(f, d) => match self.returned(f, "dart", d) {
                    super::MemberType::Of(ty) => Settled::Type(ty),
                    _ => return None,
                },
            };
            let Settled::Type(ty) = ty else {
                return None;
            };
            if self.outside(g.file(), &ty) || agreed.as_ref().is_some_and(|a| *a != ty) {
                return None;
            }
            agreed = Some(ty);
        }
        agreed.map(Settled::Type)
    }

    /// The type the signature around the binding `b` gives the parameter
    /// `name`. A closure's own parameter of the name is another one.
    fn dart_parameter(
        &self,
        f: &FileFacts,
        scopes: &Scopes,
        name: &str,
        b: &crate::scope::Binding,
    ) -> Option<Settled> {
        let d = &f.definitions[scopes.spans.enclosing(&f.definitions, b.decl)?];
        let first = f
            .locals
            .iter()
            .filter(|l| l.decl_byte >= d.start_byte && l.name == name)
            .map(|l| l.decl_byte)
            .min();
        if first != Some(b.decl) {
            return None;
        }
        if let Some(ty) = future_parameter(&d.signature_hint, name) {
            return (!self.outside(f, ty))
                .then(|| Settled::Type(format!("Future<{ty}>")));
        }
        let (_, _, ty) = collect_param_types(d, "dart")
            .into_iter()
            .find(|(_, n, _)| n == name)?;
        let bare = ty.split('<').next().unwrap_or(&ty).trim_end_matches('?');
        let known = super::names_type("dart", bare)
            // A one-letter name is a type parameter far more often than a class.
            && (bare.chars().count() > 1 || self.types.contains(&("dart", bare)))
            && !cgg_core::stdlib::is_top_type("dart", bare)
            && !self.outside(f, bare);
        known.then(|| Settled::Type(bare.to_string()))
    }

    /// The type a receiver of `f` is, where that decides which `call` it
    /// reaches: the type has the member, or is none of the tree's.
    pub(super) fn dart_receiver(
        &self,
        f: &FileFacts,
        at: Place,
        chain: &str,
        call: &str,
        extended: bool,
    ) -> Option<String> {
        let Settled::Type(ty) = self.dart_value(f, at, chain) else {
            return None;
        };
        // Its name means another type here.
        if self.outside(f, &ty) || ty.contains('.') {
            return None;
        }
        if self.types.contains(&("dart", ty.as_str())) {
            // `p.Foo.named(…)`.
            let known = self.member("dart", &ty, call).is_some()
                || self.constructors.contains(&(ty.as_str(), call));
            return known.then_some(ty);
        }
        // A class of the tree may stand behind an outside base.
        (!extended && !self.based_on.contains(ty.as_str())).then_some(ty)
    }

    /// The checks of `f` that give a variable the type checked for: it is a
    /// local, a parameter or a private field, and what it is declared as is
    /// not known to be anything but a supertype. A nested declaration of the
    /// name ends the check's reach.
    pub(super) fn dart_promotions(
        &self,
        f: &FileFacts,
        scopes: &Scopes,
    ) -> Vec<ScopedType> {
        if f.promotions.is_empty() {
            return Vec::new();
        }
        let mut declared: HashMap<&str, Vec<u32>> = HashMap::new();
        for l in &f.locals {
            declared.entry(&l.name).or_default().push(l.decl_byte);
        }
        for d in declared.values_mut() {
            d.sort_unstable();
        }
        let mut out = Vec::new();
        for p in &f.promotions {
            let at = p.start_byte;
            let bound = scopes.locals.binding_decl_at(&p.name, at);
            let owner = Self::dart_owner(f, scopes, at);
            if bound.is_none() && !(p.name.starts_with('_') && owner.is_some()) {
                continue;
            }
            let place = Place {
                site: Some((at, scopes)),
                owner,
            };
            let segments = [p.name.as_str()];
            let from = match self.dart_head(f, place, &segments, 0) {
                Some(Head::Value(Settled::Type(ty), _)) => Some(ty),
                _ => None,
            };
            let to = p.type_name.as_str();
            // A check for a supertype, or for a type of another family.
            if let Some(from) = &from
                && self.types.contains(&("dart", from.as_str()))
                && !self.dart_derives(to, from)
            {
                continue;
            }
            let end = declared
                .get(p.name.as_str())
                .and_then(|d| d.get(d.partition_point(|b| *b < at)))
                .map_or(p.end_byte, |b| p.end_byte.min(*b));
            if at < end {
                out.push(ScopedType {
                    end_byte: end,
                    ..p.clone()
                });
            }
        }
        out
    }

    /// Whether the class `ty` has `base` among its ancestors, by name.
    fn dart_derives(&self, ty: &str, base: &str) -> bool {
        let mut frontier = vec![ty];
        let mut seen: HashSet<&str> = HashSet::new();
        for _ in 0..8 {
            let mut next = Vec::new();
            for t in frontier {
                if !seen.insert(t) {
                    continue;
                }
                for b in self.bases.bases_of("dart", t) {
                    if b == base {
                        return true;
                    }
                    next.push(b);
                }
            }
            frontier = next;
        }
        false
    }

    /// Whether the plain name `name` at `at` is a top-level name of another
    /// file.
    pub(super) fn dart_from_elsewhere(
        &self,
        f: &FileFacts,
        at: Place,
        name: &str,
    ) -> bool {
        self.globals
            .0
            .get(name)
            .is_some_and(|all| all.iter().all(|g| g.file().file != f.file))
            && !at.site.is_some_and(|(site, s)| s.locals.binds(name, site))
    }

    /// The class around `site`.
    pub(super) fn dart_owner<'f>(
        f: &'f FileFacts,
        scopes: &Scopes,
        site: u32,
    ) -> Option<&'f str> {
        let in_class = |d: &DefRecord| !d.is_nested_fn() && owner_of(d).is_some();
        let d = scopes
            .spans
            .enclosing_filtered(&f.definitions, site, &in_class)?;
        owner_of(&f.definitions[d])
    }
}
