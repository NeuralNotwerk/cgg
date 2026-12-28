//! Dart and Swift: what a value read out of a collection is.
//!
//! `cgg_lang::element_values` records the types each file declares and the
//! values it reads by one another ([`cgg_core::elements`]). This follows a
//! value through them: `b.items` by the field's written type, `[0]`, `first`,
//! a `for` loop and a closure's parameter by what the standard library says
//! of the collection's type argument
//! ([`cgg_core::stdlib::element_types`]). A step that nothing settles leaves
//! the value unknown, and the call as it was written.

use std::collections::{HashMap, HashSet};

use cgg_core::FileFacts;
use cgg_core::elements::{EL_NONE, ElDecl, ElFacts, ElType, ElValue};
use cgg_core::ids::FileId;
use cgg_core::stdlib::element_types::{Gives, Holds, gives, holds, swift_takes_two, takes};

use crate::member_types::{Extensions, Members, last_segment};
use crate::swift_values::OutsideValues;

/// Bases and aliases followed one through another.
const MAX_STEPS: u8 = 8;
/// Names in a type; a larger one is not followed.
const MAX_SIZE: usize = 48;

/// What a call is made on.
pub(crate) enum Receiver {
    /// A type, as a declaration names it.
    Typed(String),
    /// One of outside the tree, whose value has no method of the tree.
    Outside(String),
}

/// A type as it is followed.
#[derive(Clone, Debug, PartialEq)]
enum Ty<'a> {
    Unknown,
    /// Of the tree, with what it is given.
    Tree(String, Vec<Ty<'a>>),
    /// A built-in container.
    Std(Holds, &'a str, Vec<Ty<'a>>),
    /// Another one from outside the tree.
    Outside(&'a str),
    /// Swift `T?`.
    Optional(Box<Ty<'a>>),
    Tuple(Vec<(String, Ty<'a>)>),
    /// A function, by what it returns.
    Function(Box<Ty<'a>>),
    /// The type itself, not a value of it.
    Static(Box<Ty<'a>>),
    /// A member of a container, not called yet, and the type arguments
    /// written after it.
    Member(Box<Ty<'a>>, &'a str, Vec<Ty<'a>>),
}

impl Ty<'_> {
    fn size(&self) -> usize {
        1 + match self {
            Ty::Unknown | Ty::Outside(_) => 0,
            Ty::Tree(_, args) | Ty::Std(_, _, args) => args.iter().map(Ty::size).sum(),
            Ty::Optional(t) | Ty::Function(t) | Ty::Static(t) => t.size(),
            Ty::Tuple(parts) => parts.iter().map(|(_, t)| t.size()).sum(),
            Ty::Member(t, _, args) => t.size() + args.iter().map(Ty::size).sum::<usize>(),
        }
    }
}

/// `ty`, unless it has grown too large to follow.
fn kept(ty: Ty<'_>) -> Ty<'_> {
    if ty.size() > MAX_SIZE {
        Ty::Unknown
    } else {
        ty
    }
}

fn unwrapped(ty: Ty<'_>) -> Ty<'_> {
    match ty {
        Ty::Optional(t) => *t,
        ty => ty,
    }
}

type Args<'a, 't> = Vec<(&'a str, &'t Ty<'a>)>;

#[derive(Default)]
struct Lang<'a> {
    /// Each type by its full name, with the extensions of that name.
    decls: HashMap<&'a str, Vec<(FileId, &'a ElDecl)>>,
    /// The names that types, not only extensions, are declared under, and
    /// their last segments.
    types: HashSet<&'a str>,
    nested: HashSet<&'a str>,
    /// Extensions by the name of the type they are on.
    extensions: HashMap<&'a str, Vec<(FileId, &'a ElDecl)>>,
    aliases: HashMap<&'a str, Vec<Alias<'a>>>,
    globals: HashMap<&'a str, Vec<(FileId, &'a ElType)>>,
}

type Alias<'a> = (FileId, &'a [String], &'a ElType);

/// What the Dart and Swift files of a run declare.
pub(crate) struct Elements<'a> {
    dart: Lang<'a>,
    swift: Lang<'a>,
    members: &'a Members<'a>,
    outside: OutsideValues<'a>,
}

/// The file a type is written in, and the declaration around it.
#[derive(Clone, Copy)]
struct Place<'a> {
    file: FileId,
    lang: &'static str,
    within: &'a str,
}

impl<'a> Elements<'a> {
    pub(crate) fn build(facts: &'a [FileFacts], members: &'a Members<'a>) -> Self {
        let mut out = Elements {
            dart: Lang::default(),
            swift: Lang::default(),
            members,
            outside: OutsideValues::build(facts, members),
        };
        for f in facts {
            let Some(e) = &f.elements else { continue };
            let lang = match f.language.as_str() {
                "dart" => &mut out.dart,
                _ => &mut out.swift,
            };
            for d in &e.decls {
                if !d.name.is_empty() {
                    lang.decls
                        .entry(d.name.as_str())
                        .or_default()
                        .push((f.file, d));
                }
                if let ElType::Named(on, _) = &d.on {
                    lang.extensions
                        .entry(on.as_str())
                        .or_default()
                        .push((f.file, d));
                } else if d.on == ElType::Unknown && !d.name.is_empty() {
                    lang.types.insert(&d.name);
                    if d.name.contains('.') {
                        lang.nested.insert(last_segment(&d.name));
                    }
                }
            }
            for (name, params, ty) in &e.aliases {
                let alias = (f.file, params.as_slice(), ty);
                lang.aliases.entry(name).or_default().push(alias);
                if name.contains('.') {
                    lang.nested.insert(last_segment(name));
                }
            }
            for (name, ty) in &e.globals {
                lang.globals.entry(name).or_default().push((f.file, ty));
            }
        }
        out
    }

    fn lang(&self, lang: &str) -> &Lang<'a> {
        if lang == "dart" {
            &self.dart
        } else {
            &self.swift
        }
    }

    // ---- types ----

    /// The type `ty` written at `at` means, `args` standing for the type
    /// parameters around it.
    fn read(&self, at: Place<'a>, ty: &'a ElType, args: &Args<'a, '_>, n: u8) -> Ty<'a> {
        if n > MAX_STEPS {
            return Ty::Unknown;
        }
        match ty {
            ElType::Unknown => Ty::Unknown,
            ElType::Optional(t) => match self.read(at, t, args, n + 1) {
                Ty::Unknown => Ty::Unknown,
                t => Ty::Optional(Box::new(t)),
            },
            ElType::Function(t) => Ty::Function(Box::new(self.read(at, t, args, n + 1))),
            ElType::Tuple(parts) => Ty::Tuple(
                parts
                    .iter()
                    .map(|(l, t)| (l.clone(), self.read(at, t, args, n + 1)))
                    .collect(),
            ),
            ElType::Named(name, given) => {
                if let Some((_, t)) = args.iter().find(|(p, _)| p == name) {
                    return (*t).clone();
                }
                let given: Vec<Ty<'a>> = given
                    .iter()
                    .map(|t| self.read(at, t, args, n + 1))
                    .collect();
                self.named(at, name, given, n)
            }
        }
    }

    /// The type of the name `name` at `at`.
    fn named(&self, at: Place<'a>, name: &'a str, given: Vec<Ty<'a>>, n: u8) -> Ty<'a> {
        let (name, found) = if at.lang == "dart" {
            self.dart_type(at.file, name)
        } else {
            self.swift_type(at.within, name)
        };
        match found {
            Found::Alias((file, params, ty)) => {
                let place = Place {
                    file,
                    within: name.rsplit_once('.').map_or("", |(o, _)| o),
                    ..at
                };
                let unknown = Ty::Unknown;
                let args: Args<'a, '_> = params
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.as_str(), given.get(i).unwrap_or(&unknown)))
                    .collect();
                self.read(place, ty, &args, n + 1)
            }
            Found::Tree => kept(Ty::Tree(name.to_string(), given)),
            Found::Outside => match holds(at.lang, name) {
                Some((kind, args)) if given.len() == args => {
                    kept(Ty::Std(kind, name, given))
                }
                // `List` holds anything.
                Some(_) => Ty::Unknown,
                None if name == "Optional" => Ty::Unknown,
                None => Ty::Outside(name),
            },
            Found::Unclear => Ty::Unknown,
        }
    }

    fn dart_type(&self, file: FileId, written: &'a str) -> (&'a str, Found<'a>) {
        let lib = &self.members.lib;
        let name = last_segment(written);
        let types = &self.dart;
        let alias = types.aliases.get(name);
        let class = types.types.contains(name);
        if !class && alias.is_none() {
            return (name, Found::Outside);
        }
        let outside = match written.split_once('.') {
            Some((prefix, _)) => {
                class && !lib.dart_prefix_provides(file, prefix, name)
                    || lib.type_outside(file, "dart", written)
            }
            None => lib.type_outside(file, "dart", name),
        };
        if outside {
            return (name, Found::Outside);
        }
        match alias.map(Vec::as_slice) {
            None => (name, Found::Tree),
            Some([one]) if !class => (name, Found::Alias(*one)),
            Some(_) => (name, Found::Unclear),
        }
    }

    /// The Swift type `written` in the type `within`: one nested in it or in
    /// a type around it, else one of the module.
    fn swift_type(&self, within: &'a str, written: &'a str) -> (&'a str, Found<'a>) {
        let types = &self.swift;
        if !types.types.is_empty() || !types.aliases.is_empty() {
            let mut around = within;
            loop {
                let path;
                let full = if around.is_empty() {
                    written
                } else {
                    path = format!("{around}.{written}");
                    path.as_str()
                };
                let class = types.types.get(full);
                let alias = types.aliases.get_key_value(full);
                match (class, alias) {
                    (Some(name), None) => return (name, Found::Tree),
                    (None, Some((name, of))) => {
                        let one = of.iter().all(|a| (a.1, a.2) == (of[0].1, of[0].2));
                        let found = if one {
                            Found::Alias(of[0])
                        } else {
                            Found::Unclear
                        };
                        return (name, found);
                    }
                    (Some(name), Some(_)) => return (name, Found::Unclear),
                    (None, None) if around.is_empty() => break,
                    (None, None) => {
                        around = around.rsplit_once('.').map_or("", |(o, _)| o);
                    }
                }
            }
        }
        // One nested elsewhere may be a base's.
        let head = written.split('.').next().unwrap_or(written);
        let last = last_segment(written);
        if types.nested.contains(head)
            || head != written && (types.nested.contains(last) || types.types.contains(last))
        {
            return (written, Found::Unclear);
        }
        (written, Found::Outside)
    }

    // ---- members ----

    /// What the member `name` of a value of `on` is; `Unknown` too when its
    /// declaration does not say.
    fn member(&self, lang: &'static str, on: &Ty<'a>, name: &'a str, n: u8) -> Ty<'a> {
        self.find(lang, on, name, n).unwrap_or(Ty::Unknown)
    }

    /// The same; `None` when no declaration of it was found.
    fn find(
        &self,
        lang: &'static str,
        on: &Ty<'a>,
        name: &'a str,
        n: u8,
    ) -> Option<Ty<'a>> {
        if n > MAX_STEPS {
            return Some(Ty::Unknown);
        }
        match on {
            Ty::Unknown | Ty::Function(_) | Ty::Member(..) | Ty::Outside(_) => None,
            Ty::Optional(t) => match name {
                "map" | "flatMap" => {
                    Some(Ty::Member(Box::new(on.clone()), name, Vec::new()))
                }
                _ => self.find(lang, t, name, n + 1),
            },
            Ty::Tuple(parts) => {
                let place = name.strip_prefix('$').and_then(|p| p.parse::<usize>().ok());
                let part = match place.filter(|_| lang == "dart") {
                    Some(at) => parts.iter().filter(|(l, _)| l.is_empty()).nth(at - 1),
                    None => parts.iter().find(|(l, _)| l == name),
                };
                part.map(|(_, t)| t.clone())
            }
            Ty::Static(t) => match &**t {
                Ty::Tree(ty, _) => self.declared(lang, ty, &[], t, name).or_else(|| {
                    // `Foo.named()`, `Foo.init()`.
                    let builds = match lang {
                        "dart" => {
                            self.members.constructors(last_segment(ty), name)
                                || self
                                    .members
                                    .member(lang, last_segment(ty), name)
                                    .is_none()
                        }
                        _ => name == "init",
                    };
                    builds.then(|| Ty::Function(t.clone()))
                }),
                Ty::Std(..) => Some(Ty::Member(Box::new(on.clone()), name, Vec::new())),
                _ => None,
            },
            Ty::Std(kind, std, args) => {
                if gives(lang, *kind, name).is_some()
                    || takes(lang, *kind, name, 0).is_some()
                    || takes(lang, *kind, name, 1).is_some()
                {
                    return Some(Ty::Member(Box::new(on.clone()), name, Vec::new()));
                }
                self.extended(lang, std, args, on, name)
            }
            Ty::Tree(ty, args) => {
                if let Some(found) = self.declared(lang, ty, args, on, name) {
                    return Some(found);
                }
                for base in self.bases(lang, ty, args, n) {
                    if let Some(found) = self.find(lang, &base, name, n + 1) {
                        return Some(found);
                    }
                }
                None
            }
        }
    }

    /// The types `ty<args>` is declared with.
    fn bases(&self, lang: &'static str, ty: &str, args: &[Ty<'a>], n: u8) -> Vec<Ty<'a>> {
        let mut out: Vec<Ty<'a>> = Vec::new();
        for (file, d) in self.lang(lang).decls.get(ty).into_iter().flatten() {
            let at = Place {
                file: *file,
                lang,
                within: &d.name,
            };
            let args = Self::args(d, args);
            for b in &d.bases {
                let b = self.read(at, b, &args, n + 1);
                if !out.contains(&b) {
                    out.push(b);
                }
            }
        }
        out
    }

    fn args<'t>(d: &'a ElDecl, given: &'t [Ty<'a>]) -> Args<'a, 't> {
        const UNKNOWN: &Ty<'static> = &Ty::Unknown;
        d.params
            .iter()
            .enumerate()
            .map(|(i, (p, _))| (p.as_str(), given.get(i).unwrap_or(UNKNOWN)))
            .collect()
    }

    /// The member `name` that the declarations of the type `ty` or its
    /// extensions agree on.
    fn declared(
        &self,
        lang: &'static str,
        ty: &str,
        args: &[Ty<'a>],
        this: &Ty<'a>,
        name: &str,
    ) -> Option<Ty<'a>> {
        let decls = self.lang(lang).decls.get(ty).into_iter().flatten();
        let own = self.agreed(lang, decls, args, this, name);
        own.or_else(|| self.extended(lang, ty, args, this, name))
    }

    /// The same of the extensions of `ty`.
    fn extended(
        &self,
        lang: &'static str,
        ty: &str,
        args: &[Ty<'a>],
        this: &Ty<'a>,
        name: &str,
    ) -> Option<Ty<'a>> {
        let on = self.lang(lang).extensions.get(ty).into_iter().flatten();
        self.agreed(lang, on, args, this, name)
    }

    fn agreed<'d>(
        &self,
        lang: &'static str,
        decls: impl Iterator<Item = &'d (FileId, &'a ElDecl)>,
        args: &[Ty<'a>],
        this: &Ty<'a>,
        name: &str,
    ) -> Option<Ty<'a>>
    where
        'a: 'd,
    {
        let mut found: Option<Ty<'a>> = None;
        for (file, d) in decls {
            // An extension's parameters stand for parts of what it is on.
            let mut named = match d.on {
                ElType::Unknown => Self::args(d, args),
                _ => Self::args(d, &[]),
            };
            if lang == "swift"
                && let Ty::Std(Holds::Elements, _, of) = this
            {
                named.push(("Element", &of[0]));
            }
            let at = Place {
                file: *file,
                lang,
                within: &d.name,
            };
            for (_, ty) in d.members.iter().filter(|(n, _)| n == name) {
                let ty = match ty {
                    ElType::Named(n, _) if n == "Self" => this.clone(),
                    ElType::Function(r) if matches!(&**r, ElType::Named(n, _) if n == "Self") => {
                        Ty::Function(Box::new(this.clone()))
                    }
                    ty => self.read(at, ty, &named, 0),
                };
                match &found {
                    None => found = Some(ty),
                    Some(was) if *was == ty => {}
                    Some(_) => return Some(Ty::Unknown),
                }
            }
        }
        found
    }

    /// `ty` as a built-in container: itself, or the base of a type of the
    /// tree that is one.
    fn container(&self, lang: &'static str, ty: &Ty<'a>, n: u8) -> Option<Ty<'a>> {
        match ty {
            Ty::Std(..) => Some(ty.clone()),
            Ty::Tree(name, args) if n < MAX_STEPS => self
                .bases(lang, name, args, n)
                .iter()
                .find_map(|b| self.container(lang, b, n + 1)),
            _ => None,
        }
    }

    /// What a `for` loop over `ty` gives.
    fn element(&self, lang: &'static str, ty: &Ty<'a>, waits: bool) -> Ty<'a> {
        let Some(Ty::Std(kind, _, args)) = self.container(lang, ty, 0) else {
            return Ty::Unknown;
        };
        match kind {
            Holds::Elements if !waits => args[0].clone(),
            Holds::Stream if waits => args[0].clone(),
            Holds::Pairs if lang == "swift" && !waits => pair(&args),
            _ => Ty::Unknown,
        }
    }

    /// What the member `name` of the container `on` gives: `called` with
    /// what the closure handed to it returns, or read.
    fn given(
        &self,
        lang: &'static str,
        on: &Ty<'a>,
        name: &str,
        types: &[Ty<'a>],
        called: Option<(&Ty<'a>, &Ty<'a>)>,
    ) -> Ty<'a> {
        let closure = called.map_or(Ty::Unknown, |(c, _)| c.clone());
        let list = |name: &'a str, of: Ty<'a>| match of {
            Ty::Unknown => Ty::Unknown,
            of => kept(Ty::Std(Holds::Elements, name, vec![of])),
        };
        let array = if lang == "dart" { "Iterable" } else { "Array" };
        let (kind, std, args) = match on {
            Ty::Std(kind, std, args) => (*kind, *std, args),
            Ty::Optional(_) => {
                return match unwrapped(closure) {
                    Ty::Unknown => Ty::Unknown,
                    t => Ty::Optional(Box::new(t)),
                };
            }
            Ty::Static(t) => {
                let Ty::Std(kind, std, args) = &**t else {
                    return Ty::Unknown;
                };
                let first = called.map_or(&Ty::Unknown, |(_, f)| f);
                return self.built(lang, (*kind, std, args), name, &closure, first);
            }
            _ => return Ty::Unknown,
        };
        let Some(what) = gives(lang, kind, name) else {
            return Ty::Unknown;
        };
        let swift = lang == "swift";
        let element = match kind {
            Holds::Pairs if swift => pair(args),
            _ => args[0].clone(),
        };
        let maybe = |ty: Ty<'a>| match ty {
            Ty::Unknown => Ty::Unknown,
            ty if swift && !matches!(name, "removeFirst" | "removeLast" | "remove") => {
                Ty::Optional(Box::new(ty))
            }
            ty => ty,
        };
        let future =
            |ty: Ty<'a>| match ty {
                Ty::Unknown => Ty::Unknown,
                ty => kept(Ty::Std(Holds::Future, "Future", vec![ty])),
            };
        match what {
            Gives::Element => maybe(element),
            Gives::Same if kind == Holds::Elements && name.starts_with("to") => {
                let to = if name == "toSet" { "Set" } else { "List" };
                list(to, element)
            }
            // A dictionary sorted or filtered; its pairs either way.
            Gives::Same if swift && kind == Holds::Pairs && name != "filter" => {
                list(array, element)
            }
            Gives::Same if swift || kind != Holds::Elements => {
                Ty::Std(kind, std, args.clone())
            }
            Gives::Same => list(array, element),
            Gives::Key => args[0].clone(),
            Gives::Value if kind == Holds::Pairs => maybe(args[1].clone()),
            Gives::Value => args[1].clone(),
            Gives::Keys => list(array, args[0].clone()),
            Gives::Values => list(array, args[1].clone()),
            Gives::Entries => {
                list(array, Ty::Std(Holds::Entry, "MapEntry", args.clone()))
            }
            Gives::Numbered => {
                let label = |l: &str| if swift { l.to_string() } else { String::new() };
                let number = Ty::Outside(if swift { "Int" } else { "int" });
                let parts = vec![(label("offset"), number), (label("element"), element)];
                list(array, Ty::Tuple(parts))
            }
            Gives::FutureElement => future(element),
            Gives::FutureList => future(list("List", element)),
            Gives::Mapped | Gives::Flattened => {
                let of = match (&closure, types) {
                    (_, [ty]) => ty.clone(),
                    _ if what == Gives::Flattened => {
                        self.element(lang, &unwrapped(closure), false)
                    }
                    _ if swift && name == "compactMap" => unwrapped(closure),
                    _ => closure,
                };
                match (kind, of) {
                    (_, Ty::Unknown) => Ty::Unknown,
                    (Holds::Stream, of) if !swift => {
                        kept(Ty::Std(kind, "Stream", vec![of]))
                    }
                    (Holds::Stream, _) => Ty::Unknown,
                    (_, of) => list(array, of),
                }
            }
            Gives::MappedValues => match closure {
                Ty::Unknown => Ty::Unknown,
                of => kept(Ty::Std(
                    kind,
                    std,
                    vec![
                        args[0].clone(),
                        if name == "mapValues" {
                            of
                        } else {
                            unwrapped(of)
                        },
                    ],
                )),
            },
            Gives::Named => match types {
                [ty] => kept(Ty::Std(kind, std, vec![ty.clone()])),
                _ => Ty::Unknown,
            },
            Gives::Then => match (closure, types) {
                (_, [ty]) => future(ty.clone()),
                (Ty::Std(Holds::Future, _, of), _) => future(of[0].clone()),
                (of, _) => future(of),
            },
            Gives::Iterator => match element {
                Ty::Unknown => Ty::Unknown,
                of => Ty::Std(Holds::Iterator, "Iterator", vec![of]),
            },
        }
    }

    /// `List<A>.of(xs)`, `Future.value(a)`, `Set(xs)` (whose `name` is
    /// empty).
    fn built(
        &self,
        lang: &'static str,
        (kind, std, args): (Holds, &'a str, &[Ty<'a>]),
        name: &str,
        closure: &Ty<'a>,
        first: &Ty<'a>,
    ) -> Ty<'a> {
        if args.iter().any(|a| *a != Ty::Unknown) {
            return Ty::Std(kind, std, args.to_vec());
        }
        let of = match (lang, kind, name) {
            ("swift", Holds::Elements, "" | "init") => self.element(lang, first, false),
            (
                "dart",
                Holds::Elements,
                "" | "of" | "from" | "unmodifiable" | "identity",
            ) => self.element(lang, first, false),
            ("dart", Holds::Elements, "generate") => closure.clone(),
            ("dart", Holds::Future | Holds::Stream, "value") => first.clone(),
            ("dart", Holds::Pairs, "" | "of" | "from" | "unmodifiable") => {
                return match self.container(lang, first, 0) {
                    Some(Ty::Std(Holds::Pairs, _, args)) => Ty::Std(kind, std, args),
                    _ => Ty::Unknown,
                };
            }
            _ => Ty::Unknown,
        };
        match of {
            Ty::Unknown => Ty::Unknown,
            of => kept(Ty::Std(kind, std, vec![of])),
        }
    }

    /// What a parameter of a closure handed to `callee` is.
    fn parameter(&self, lang: &'static str, callee: &Ty<'a>, at: u32, n: u32) -> Ty<'a> {
        let Ty::Member(on, name, _) = callee else {
            return Ty::Unknown;
        };
        let (kind, args) = match &**on {
            Ty::Optional(t) if at == 0 => return (**t).clone(),
            Ty::Std(kind, _, args) => (*kind, args),
            Ty::Static(_) | Ty::Optional(_) => return Ty::Unknown,
            _ => return Ty::Unknown,
        };
        let swift = lang == "swift";
        let of = |what: Gives| match what {
            Gives::Key => args[0].clone(),
            Gives::Value if kind == Holds::Pairs => args[1].clone(),
            _ if swift && kind == Holds::Pairs => pair(args),
            _ => args[0].clone(),
        };
        if swift && n > 1 && !swift_takes_two(name) {
            // `{ key, value in … }` takes the pair apart.
            return match takes(lang, kind, name, 0).map(of) {
                Some(Ty::Tuple(parts)) if parts.len() == n as usize => {
                    parts[at as usize].1.clone()
                }
                _ => Ty::Unknown,
            };
        }
        takes(lang, kind, name, at).map_or(Ty::Unknown, of)
    }

    // ---- the values of a file ----

    /// What each call of `f` on a value out of a collection is made on, by
    /// its place among the references.
    pub(crate) fn receivers(
        &self,
        f: &'a FileFacts,
        extensions: &Extensions,
    ) -> Vec<(usize, Receiver)> {
        let Some(e) = f.elements.as_deref().filter(|e| !e.sites.is_empty()) else {
            return Vec::new();
        };
        let lang = if f.language == "dart" { "dart" } else { "swift" };
        let (values, taken) = self.values(f, lang, e);
        let mut calls: HashMap<(u32, &str), Vec<usize>> = HashMap::new();
        let sites: HashSet<u32> = e.sites.iter().map(|s| s.site_byte).collect();
        for (j, r) in f.references.iter().enumerate() {
            if !r.receiver_hint.is_empty() && sites.contains(&r.site_byte) {
                calls.entry((r.site_byte, &r.name)).or_default().push(j);
            }
        }
        let mut out = Vec::new();
        for s in &e.sites {
            let ty = &values[s.on as usize];
            if !taken[s.on as usize] || *ty == Ty::Unknown {
                continue;
            }
            // The outermost call of the name is recorded first.
            let j = calls
                .get(&(s.site_byte, s.name.as_str()))
                .and_then(|c| c.get(c.len().checked_sub(1 + s.inner as usize)?));
            let Some(&j) = j.filter(|j| !f.references[**j].typed_receiver) else {
                continue;
            };
            let receiver = match lang {
                "dart" => self.dart_receiver(f, j, ty, extensions),
                _ => self.swift_receiver(f, j, ty, extensions),
            };
            out.extend(receiver.map(|r| (j, r)));
        }
        out
    }

    fn dart_receiver(
        &self,
        f: &FileFacts,
        j: usize,
        ty: &Ty<'a>,
        extensions: &Extensions,
    ) -> Option<Receiver> {
        let r = &f.references[j];
        let name = match ty {
            Ty::Tree(name, _) => name.as_str(),
            Ty::Std(_, name, _) | Ty::Outside(name) => name,
            _ => return None,
        };
        // A check may have given the variable another type.
        let root = r.receiver_hint.split(['.', '?', '!', '[']).next();
        let checked = f.promotions.iter().any(|p| {
            Some(p.name.as_str()) == root
                && (p.start_byte..p.end_byte).contains(&r.site_byte)
        });
        if checked || self.members.outside(f, name) && matches!(ty, Ty::Tree(..)) {
            return None;
        }
        let extended = extensions.declare("dart", &r.name);
        if matches!(ty, Ty::Tree(..)) {
            let known = self.members.member("dart", name, &r.name).is_some();
            return (known || !extended).then(|| Receiver::Typed(name.to_string()));
        }
        let ours = self.members.types.contains(&("dart", name));
        let free = !extended && !ours && !self.members.based_on(name);
        free.then(|| Receiver::Typed(name.to_string()))
    }

    fn swift_receiver(
        &self,
        f: &FileFacts,
        j: usize,
        ty: &Ty<'a>,
        extensions: &Extensions,
    ) -> Option<Receiver> {
        let call = &f.references[j].name;
        match ty {
            // `a.first.run()` is one of `Optional`'s own.
            Ty::Tree(name, _) => {
                let known = self
                    .members
                    .member("swift", last_segment(name), call)
                    .is_some();
                (known || !extensions.may_declare("swift", name, call))
                    .then(|| Receiver::Typed(name.clone()))
            }
            Ty::Std(_, name, _) => (!self.outside.exposes(call))
                .then(|| Receiver::Outside((*name).to_string())),
            Ty::Outside(name) => (!self.outside.exposes(call)
                && self.outside.is_outside(name))
            .then(|| Receiver::Outside(last_segment(name).to_string())),
            _ => None,
        }
    }

    /// The type of each value of `f`, and whether it came out of a container.
    fn values(
        &self,
        f: &'a FileFacts,
        lang: &'static str,
        e: &'a ElFacts,
    ) -> (Vec<Ty<'a>>, Vec<bool>) {
        let mut out: Vec<Ty<'a>> = Vec::with_capacity(e.values.len());
        let mut taken: Vec<bool> = Vec::with_capacity(e.values.len());
        let mut names: HashMap<(&str, u32), Ty<'a>> = HashMap::new();
        for v in &e.values {
            let get = |i: u32| match i {
                EL_NONE => (Ty::Unknown, false),
                i => (self.rested(lang, &out[i as usize]), taken[i as usize]),
            };
            let raw = |i: u32| match i {
                EL_NONE => (&Ty::Unknown, false),
                i => (&out[i as usize], taken[i as usize]),
            };
            let place = |decl: u32| Place {
                file: f.file,
                lang,
                within: match decl {
                    EL_NONE => "",
                    d => &e.decls[d as usize].name,
                },
            };
            let (ty, from) = match v {
                ElValue::Of(ty) => (self.read(place(EL_NONE), ty, &vec![], 0), false),
                ElValue::Given(ty) => (self.read(place(EL_NONE), ty, &vec![], 0), true),
                ElValue::Name(name, decl) => {
                    let ty = names
                        .entry((name, *decl))
                        .or_insert_with(|| self.name(e, place(*decl), *decl, name));
                    (ty.clone(), false)
                }
                ElValue::This(decl) => (self.this(place(*decl), e, *decl), false),
                ElValue::Member(on, name) => {
                    let (on, from) = get(*on);
                    let ty = self.member(lang, &on, name, 0);
                    let std = matches!(&ty, Ty::Member(on, ..) if !matches!(**on, Ty::Static(_)));
                    (ty, from || std)
                }
                ElValue::Index(on, slice) => {
                    let (on, _) = get(*on);
                    (self.index(lang, &on, *slice), true)
                }
                ElValue::Element(on, waits) => {
                    (self.element(lang, &get(*on).0, *waits), true)
                }
                ElValue::Part(on, at) => {
                    let (on, from) = get(*on);
                    let ty = match on {
                        Ty::Tuple(parts) => match lang {
                            "dart" => parts
                                .into_iter()
                                .filter(|(l, _)| l.is_empty())
                                .nth(*at as usize),
                            _ => parts.into_iter().nth(*at as usize),
                        },
                        _ => None,
                    };
                    (ty.map_or(Ty::Unknown, |(_, t)| t), from)
                }
                ElValue::Await(on) => {
                    let (on, from) = get(*on);
                    match self.container(lang, &on, 0) {
                        Some(Ty::Std(Holds::Future, _, args)) => (args[0].clone(), from),
                        _ => (on, from),
                    }
                }
                ElValue::Call(callee, closure, first) => {
                    let (on, from) = raw(*callee);
                    let ty = match on {
                        Ty::Function(t) => (**t).clone(),
                        Ty::Static(t) => match &**t {
                            Ty::Std(kind, std, args) => self.built(
                                lang,
                                (*kind, std, args),
                                "",
                                &get(*closure).0,
                                &get(*first).0,
                            ),
                            t => t.clone(),
                        },
                        Ty::Member(on, name, types) => {
                            let (closure, first) = (get(*closure).0, get(*first).0);
                            self.given(lang, on, name, types, Some((&closure, &first)))
                        }
                        _ => Ty::Unknown,
                    };
                    (ty, from)
                }
                ElValue::Applied(on, args) => {
                    let (on, from) = raw(*on);
                    let at = place(EL_NONE);
                    let given = args.iter().map(|a| self.read(at, a, &vec![], 0));
                    let ty = match on {
                        Ty::Member(on, name, _) => {
                            kept(Ty::Member(on.clone(), name, given.collect()))
                        }
                        Ty::Static(t) => match &**t {
                            Ty::Tree(name, _) => kept(Ty::Static(Box::new(Ty::Tree(
                                name.clone(),
                                given.collect(),
                            )))),
                            Ty::Std(kind, name, old) if old.len() == args.len() => {
                                kept(Ty::Static(Box::new(Ty::Std(
                                    *kind,
                                    name,
                                    given.collect(),
                                ))))
                            }
                            _ => Ty::Unknown,
                        },
                        _ => Ty::Unknown,
                    };
                    (ty, from)
                }
                ElValue::Unwrap(on) => {
                    let (on, from) = get(*on);
                    (unwrapped(on), from)
                }
                ElValue::Either(a, b) => {
                    let (a, b) = (get(*a), get(*b));
                    let same = unwrapped(a.0.clone()) == unwrapped(b.0);
                    (if same { a.0 } else { Ty::Unknown }, a.1 || b.1)
                }
                ElValue::Spread(on) => (get(*on).0, false),
                ElValue::List(parts, set) => {
                    let mut of: Option<Ty<'a>> = None;
                    for p in parts {
                        let mut ty = get(*p).0;
                        let spreads = matches!(
                            e.values.get(*p as usize),
                            Some(ElValue::Spread(_))
                        );
                        if spreads {
                            ty = self.element(lang, &ty, false);
                        }
                        match &of {
                            None => of = Some(ty),
                            Some(was) if *was == ty => {}
                            Some(_) => of = Some(Ty::Unknown),
                        }
                    }
                    let name = match (lang, set) {
                        ("dart", false) => "List",
                        ("dart", true) => "Set",
                        _ => "Array",
                    };
                    let ty = match of {
                        None | Some(Ty::Unknown) => Ty::Unknown,
                        Some(of) => kept(Ty::Std(Holds::Elements, name, vec![of])),
                    };
                    (ty, false)
                }
                ElValue::Dict(k, v) => {
                    let name = if lang == "dart" { "Map" } else { "Dictionary" };
                    let args = vec![get(*k).0, get(*v).0];
                    (kept(Ty::Std(Holds::Pairs, name, args)), false)
                }
                ElValue::Tuple(parts) => {
                    let parts = parts.iter().map(|(l, v)| (l.clone(), get(*v).0));
                    (kept(Ty::Tuple(parts.collect())), false)
                }
                ElValue::Param(callee, at, n) => {
                    (self.parameter(lang, raw(*callee).0, *at, *n), true)
                }
            };
            out.push(ty);
            taken.push(from);
        }
        for ty in &mut out {
            *ty = unwrapped(self.rested(lang, ty));
        }
        (out, taken)
    }

    /// A member of a container that nothing calls, as the value it is.
    fn rested(&self, lang: &'static str, ty: &Ty<'a>) -> Ty<'a> {
        match ty {
            Ty::Member(on, name, types) => self.given(lang, on, name, types, None),
            ty => ty.clone(),
        }
    }

    fn index(&self, lang: &'static str, on: &Ty<'a>, slice: bool) -> Ty<'a> {
        if let Ty::Tree(ty, args) = on
            && let Some(Ty::Function(t)) = self.declared(lang, ty, args, on, "[]")
        {
            return *t;
        }
        match self.container(lang, &unwrapped(on.clone()), 0) {
            Some(ty @ Ty::Std(Holds::Elements, ..)) if slice => ty,
            Some(Ty::Std(Holds::Elements, _, args)) => args[0].clone(),
            Some(Ty::Std(Holds::Pairs, _, args)) if !slice => match args[1].clone() {
                Ty::Unknown => Ty::Unknown,
                t if lang == "swift" => Ty::Optional(Box::new(t)),
                t => t,
            },
            _ => Ty::Unknown,
        }
    }

    /// What `this` is in the declaration `decl`.
    fn this(&self, at: Place<'a>, e: &'a ElFacts, decl: u32) -> Ty<'a> {
        let Some(d) = e.decls.get(decl as usize) else {
            return Ty::Unknown;
        };
        let bounds: Vec<Ty<'a>> = d
            .params
            .iter()
            .map(|(_, b)| self.read(at, b, &vec![], 0))
            .collect();
        match &d.on {
            ElType::Unknown => kept(Ty::Tree(d.name.clone(), bounds)),
            on => self.read(
                Place {
                    within: "",
                    ..at
                },
                on,
                &vec![],
                0,
            ),
        }
    }

    /// The value or type of the name `name`, which no scope of its function
    /// binds, at `at`.
    fn name(&self, e: &'a ElFacts, at: Place<'a>, decl: u32, name: &'a str) -> Ty<'a> {
        let lang = at.lang;
        let this = match decl {
            EL_NONE => None,
            d => Some(self.this(at, e, d)),
        };
        if let Some(this) = &this {
            let own = &e.decls[decl as usize];
            let found = match this {
                Ty::Tree(ty, args) if lang == "swift" => {
                    self.declared(lang, ty, args, this, name)
                }
                Ty::Tree(_, args) => {
                    self.agreed(lang, [(at.file, own)].iter(), args, this, name)
                }
                _ => self.agreed(lang, [(at.file, own)].iter(), &[], this, name),
            };
            if let Some(found) = found {
                return found;
            }
        }
        if let Some(all) = self.lang(lang).globals.get(name) {
            let files: Vec<FileId> = all.iter().map(|(f, _)| *f).collect();
            let seen = match lang {
                "dart" => self.members.lib.dart_declaring(at.file, None, name, &files),
                _ => Some(files),
            };
            if let Some(seen) = seen {
                let mut found: Option<Ty<'a>> = None;
                for (file, ty) in all.iter().filter(|(f, _)| seen.contains(f)) {
                    let place = Place {
                        file: *file,
                        lang,
                        within: "",
                    };
                    let ty = self.read(place, ty, &vec![], 0);
                    match &found {
                        None => found = Some(ty),
                        Some(was) if *was == ty => {}
                        Some(_) => return Ty::Unknown,
                    }
                }
                return found.unwrap_or(Ty::Unknown);
            }
        }
        if let Some(this) = &this
            && let Some(found) = self.find(lang, this, name, 0)
        {
            return found;
        }
        let type_name = match lang {
            "dart" => cgg_lang::receiver::dart_type_name(name),
            _ => name.starts_with(char::is_uppercase),
        };
        if !type_name {
            return Ty::Unknown;
        }
        let args = holds(lang, name).map_or(0, |(_, n)| n);
        match self.named(at, name, vec![Ty::Unknown; args], 0) {
            Ty::Unknown => Ty::Unknown,
            ty => Ty::Static(Box::new(ty)),
        }
    }
}

/// The pair a Swift dictionary gives.
fn pair<'a>(args: &[Ty<'a>]) -> Ty<'a> {
    Ty::Tuple(vec![
        ("key".to_string(), args[0].clone()),
        ("value".to_string(), args[1].clone()),
    ])
}

/// What a written name stands for.
enum Found<'a> {
    Tree,
    Alias(Alias<'a>),
    Outside,
    Unclear,
}
