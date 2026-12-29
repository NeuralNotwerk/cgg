//! Types read off a member of a type (`Db.shared()`, `App.main.store`,
//! `Foo.apply()`), and names a Swift module shares between its files.
//!
//! The Dart, Scala and Swift plugins write the type of a variable or field
//! declared without one as what its value says
//! (`cgg_lang::receiver::value_type`). Where that is a member of a type,
//! what the member is declared to return is known only once every file is
//! read: [`settle_type_members`] replaces each such entry by that type, or
//! drops it.

use crate::element_values::{Elements, Receiver};
use crate::type_hints::ClassBases;
use cgg_core::{DefRecord, DefVariant, FileFacts, Graph, RefRecord, ids::FileId};
use rayon::prelude::*;
use std::collections::{BTreeMap, HashMap, HashSet};

mod dart;

/// Whether `lang`'s plugin writes types [`settle_type_members`] settles.
pub(crate) fn typed_by_value(lang: &str) -> bool {
    matches!(lang, "dart" | "scala" | "swift")
}

/// What the declarations of one member agree it is.
#[derive(Clone, PartialEq)]
enum MemberType {
    /// A value of the class it names.
    Of(String),
    /// A value of a type its file imports from outside the tree.
    Outside,
    /// They disagree, or one names no class.
    Unknown,
}

pub(crate) struct Member {
    ty: MemberType,
    /// Declared by a function, not a field.
    function: bool,
}

impl Member {
    /// The class of the value it is, read (`call`: called).
    pub(crate) fn class(&self, call: bool) -> Option<&str> {
        match &self.ty {
            MemberType::Of(ty) if self.function == call => Some(ty),
            _ => None,
        }
    }
}

pub(crate) struct Members<'a> {
    /// (language, type, member) → its declared type.
    of: HashMap<(&'a str, &'a str, &'a str), Member>,
    /// (language, type) the tree declares.
    pub(crate) types: HashSet<(&'a str, &'a str)>,
    /// (language, name) of every function that is no constructor.
    functions: HashSet<(&'a str, &'a str)>,
    pub(crate) bases: ClassBases,
    aliases: &'a HashMap<String, String>,
    pub(crate) lib: crate::libscope::LibIndex<'a>,
    /// Dart's top-level names.
    globals: dart::Globals<'a>,
    scala_aliases: crate::scala_values::Aliases<'a>,
    /// (class, constructor) of Dart's named constructors, which may share
    /// their name with a field.
    constructors: HashSet<(&'a str, &'a str)>,
    /// (class, type parameter) of the Dart classes.
    type_params: HashSet<(&'a str, &'a str)>,
    /// Every type some Dart class extends, implements or mixes in.
    based_on: HashSet<String>,
}

pub(crate) fn last_segment(path: &str) -> &str {
    path.rsplit(['.', ':']).next().unwrap_or(path)
}

/// The type `qualified_name` is a member of, by its last segment.
pub(crate) fn owner_of(d: &DefRecord) -> Option<&str> {
    let head = d.qualified_name.strip_suffix(d.simple_name.as_str())?;
    let head = head.trim_end_matches(['.', ':']);
    (!head.is_empty()).then(|| last_segment(head))
}

/// Whether `written` is a Dart chain starting at a name in scope rather than
/// at a type.
fn dart_chained(written: &str) -> bool {
    !names_type("dart", written) && written.contains('.')
}

/// Whether `written` starts with a type's name (Dart's may be a `_Foo`).
fn names_type(lang: &str, written: &str) -> bool {
    written.starts_with(char::is_uppercase)
        || lang == "dart" && cgg_lang::receiver::dart_type_name(written)
}

/// Whether `d` is the Dart constructor `Db.named(…)` of `owner`.
fn names_constructor(lang: &str, owner: &str, d: &DefRecord) -> bool {
    lang == "dart"
        && dart_named_constructor(&d.signature_hint)
        && owner_of(d) == Some(owner)
}

/// Whether the Dart signature `sig` is a named constructor's: `const
/// Db.named(…)`, `factory Db.of(…)`, or without the class `const new
/// named(…)`, `factory of(…)`.
pub(crate) fn dart_named_constructor(sig: &str) -> bool {
    // `Foo get shared => Foo.make(…)` has its first bracket in the body.
    let Some((head, _)) = sig.split_once('(').filter(|(h, _)| !h.contains(['=', '{']))
    else {
        return false;
    };
    let mut words = head.split_whitespace().rev();
    words.next().is_some_and(|name| name.contains('.'))
        || words.next().is_some_and(|w| matches!(w, "new" | "factory"))
}

/// The simple names of the types `f` declares.
pub(crate) fn declared_types(f: &FileFacts) -> impl Iterator<Item = &str> {
    let spans = f.type_spans.iter().map(|t| t.name.as_str());
    let based = f
        .view_refs
        .iter()
        .filter(|v| v.kind == cgg_lang::plugins::CLASS_BASES_KIND)
        .map(|v| v.name.as_str());
    spans.chain(based).map(last_segment)
}

impl<'a> Members<'a> {
    pub(crate) fn build(
        graph: &'a Graph,
        facts: &'a [FileFacts],
        aliases: &'a HashMap<String, String>,
    ) -> Self {
        let mut m = Self {
            of: HashMap::new(),
            types: HashSet::new(),
            functions: HashSet::new(),
            bases: crate::type_hints::class_base_index(facts),
            aliases,
            lib: crate::libscope::LibIndex::of_types(graph, facts),
            globals: dart::Globals::build(facts),
            scala_aliases: crate::scala_values::Aliases::build(facts),
            constructors: HashSet::new(),
            type_params: HashSet::new(),
            based_on: HashSet::new(),
        };
        m.based_on = m.bases.all_of("dart").map(str::to_string).collect();
        for ft in facts
            .iter()
            .filter(|f| f.language == "dart")
            .flat_map(|f| &f.field_types)
        {
            if let Some(param) = cgg_lang::plugins::dart_type_parameter(ft) {
                m.type_params.insert((last_segment(&ft.owner), param));
            }
        }
        for f in facts.iter().filter(|f| typed_by_value(&f.language)) {
            let owners = f.definitions.iter().filter_map(owner_of);
            for name in declared_types(f).chain(owners) {
                m.types.insert((f.language.as_str(), name));
            }
        }
        for f in facts.iter().filter(|f| typed_by_value(&f.language)) {
            let lang = f.language.as_str();
            for d in &f.definitions {
                let owner = owner_of(d);
                // What a case class generates is the class's own.
                if d.variant == DefVariant::Constructor
                    || d.attributes.iter().any(|a| a.starts_with("derive:"))
                {
                    continue;
                }
                m.functions.insert((lang, d.simple_name.as_str()));
                if let Some(o) = owner.filter(|o| names_constructor(lang, o, d)) {
                    m.constructors.insert((o, d.simple_name.as_str()));
                } else if let Some(o) = owner.filter(|_| !d.is_nested_fn()) {
                    let ty = m.returned(f, lang, d);
                    m.add((lang, o, &d.simple_name), ty, true);
                }
            }
        }
        // A field may itself be typed by another's (`static let main =
        // Pool.shared`): two rounds.
        for last in [false, true] {
            let mut found = Vec::new();
            for f in facts.iter().filter(|f| typed_by_value(&f.language)) {
                let lang = f.language.as_str();
                for ft in &f.field_types {
                    if lang == "dart"
                        && cgg_lang::plugins::dart_type_parameter(ft).is_some()
                    {
                        continue;
                    }
                    let owner = Some(last_segment(&ft.owner));
                    let ty = match m.declared(f, owner, &ft.type_name) {
                        Settled::Type(ty) => m.read(f, &ft.owner, &ty),
                        Settled::Outside(_) => MemberType::Outside,
                        Settled::Unknown if last => MemberType::Unknown,
                        Settled::Unknown => continue,
                    };
                    found.push(((lang, last_segment(&ft.owner), ft.field.as_str()), ty));
                }
            }
            for (key, ty) in found {
                m.types.insert((key.0, key.1));
                m.add(key, ty, false);
            }
        }
        m
    }

    /// What `d`, a function of `f`, is declared to return.
    fn returned(&self, f: &FileFacts, lang: &str, d: &DefRecord) -> MemberType {
        let own = |ty: &str| {
            lang == "dart"
                && !self.types.contains(&(lang, ty))
                && (crate::type_hints::def_type_params(&d.signature_hint).contains(&ty)
                    || owner_of(d).is_some_and(|o| self.type_params.contains(&(o, ty))))
        };
        if let Some(ty) = crate::type_hints::declared_return(lang, d) {
            if own(ty) {
                return MemberType::Unknown;
            }
            return self.read(f, &d.qualified_name, ty);
        }
        if lang == "dart"
            && let Some(ty) = dart::future_return(d).filter(|ty| !own(ty))
        {
            return match self.read(f, "", ty) {
                MemberType::Of(ty) => MemberType::Of(format!("Future<{ty}>")),
                other => other,
            };
        }
        MemberType::Unknown
    }

    /// The type a field or top-level variable of `f` is `written` with, in
    /// the class `owner`.
    fn declared(&self, f: &FileFacts, owner: Option<&str>, written: &str) -> Settled {
        if written.is_empty() {
            return Settled::Unknown;
        }
        if f.language == "dart" && !names_type("dart", written) {
            return self.dart_value(f, dart::Place { site: None, owner }, written);
        }
        self.settled(f, written)
    }

    /// Whether `ty`, as `f` writes it, comes from outside the tree although
    /// the tree declares a type of the name.
    pub(crate) fn outside(&self, f: &FileFacts, ty: &str) -> bool {
        self.types
            .contains(&(f.language.as_str(), last_segment(ty)))
            && self.lib.type_outside(f.file, &f.language, ty)
    }

    /// Whether `name` is a named constructor of the Dart class `ty`.
    pub(crate) fn constructors(&self, ty: &str, name: &str) -> bool {
        self.constructors.contains(&(ty, name))
    }

    /// Whether some Dart class of the tree is derived from `ty`.
    pub(crate) fn based_on(&self, ty: &str) -> bool {
        self.based_on.contains(ty)
    }

    /// `ty`, as a declaration of the type `within` in `f` writes it.
    fn read(&self, f: &FileFacts, within: &str, ty: &str) -> MemberType {
        if self.outside(f, ty) {
            return MemberType::Outside;
        }
        if f.language != "scala" {
            return MemberType::Of(ty.to_string());
        }
        let (ty, file) = self
            .scala_aliases
            .target(f, None, ty)
            .unwrap_or((ty, f.file));
        let path = self.lib.scala_type_path(file, within, ty);
        MemberType::Of(path.unwrap_or_else(|| ty.to_string()))
    }

    fn add(&mut self, key: (&'a str, &'a str, &'a str), ty: MemberType, function: bool) {
        let m = self.of.entry(key).or_insert_with(|| Member {
            ty: ty.clone(),
            function,
        });
        if m.ty != ty {
            // Two classes of one name, each with its own `Op`: an `Op`.
            let bare = match (&m.ty, &ty) {
                (MemberType::Of(a), MemberType::Of(b))
                    if key.0 == "scala" && last_segment(a) == last_segment(b) =>
                {
                    Some(last_segment(a).to_string())
                }
                _ => None,
            };
            m.ty = bare.map_or(MemberType::Unknown, MemberType::Of);
        }
        m.function &= function;
    }

    /// The member `name` of `ty`, its own or the nearest base's. Of several
    /// types of the name, one that has the member is meant.
    pub(crate) fn member<'s>(
        &'s self,
        lang: &'s str,
        ty: &'s str,
        name: &'s str,
    ) -> Option<&'s Member> {
        let mut frontier = vec![last_segment(ty)];
        let mut seen: HashSet<&str> = HashSet::new();
        for _ in 0..8 {
            let mut next = Vec::new();
            for t in frontier {
                if !seen.insert(t) {
                    continue;
                }
                if let Some(m) = self.of.get(&(lang, t, name)) {
                    return Some(m);
                }
                next.extend(self.bases.bases_of(lang, t));
            }
            frontier = next;
        }
        None
    }

    /// Whether a Dart value of `ty` is a `Future` of something unsaid.
    fn dart_awaitable(&self, ty: &str) -> bool {
        cgg_core::stdlib::is_awaitable_type("dart", ty)
            || self
                .bases
                .bases_of("dart", ty)
                .any(|b| cgg_core::stdlib::is_awaitable_type("dart", b))
    }

    /// The class a Swift `typealias` names, unless an `extension` of the
    /// alias declares members under its own name.
    fn named(&self, lang: &str, ty: String) -> String {
        match self.aliases.get(&ty) {
            Some(class)
                if lang == "swift"
                    && !self.types.contains(&(lang, last_segment(&ty))) =>
            {
                class.clone()
            }
            _ => ty,
        }
    }

    /// The type of what `written` names in `f`: a class, or a chain of
    /// members starting at one ([`cgg_lang::receiver::member_chain`]).
    pub(crate) fn settled(&self, f: &FileFacts, written: &str) -> Settled {
        let lang = f.language.as_str();
        if written.is_empty() {
            return Settled::Unknown;
        }
        let segments: Vec<&str> = written.split('.').collect();
        let is_type = |s: &&&str| names_type(lang, s);
        // `NS.Db.shared`: the type is written by its path.
        let path = segments.iter().take_while(is_type).count();
        let called = segments.iter().position(|s| s.ends_with(')'));
        if path == 0 || path == segments.len() && called.is_none() {
            return Settled::Type(written.to_string());
        }
        // `NS.Db()`: a construction ends the path.
        let path = called.map_or(path, |c| path.min(c + 1));
        let built = segments[path - 1].ends_with(')');
        let head = segments[..path].join(".");
        let head = head.trim_end_matches("()");
        let mut members = &segments[path..];
        if built && lang == "scala" {
            members = &segments[path - 1..];
        }
        let outside = self.outside(f, head);
        self.walk(lang, head.to_string(), outside, members, !built, built)
    }

    /// The type of the `members` read one off another from a value of `ty`,
    /// or from the type itself (`of_type`). `built`: the value is a `ty(…)`.
    fn walk(
        &self,
        lang: &str,
        mut ty: String,
        mut outside: bool,
        members: &[&str],
        of_type: bool,
        built: bool,
    ) -> Settled {
        for (i, segment) in members.iter().enumerate() {
            // `Foo(…)` is `Foo.apply(…)`.
            let constructed = i == 0 && built && lang == "scala";
            let segment = if constructed { "apply()" } else { segment };
            if lang == "dart" {
                let future = ty.strip_prefix("Future<").and_then(|t| t.strip_suffix('>'));
                if let Some(value) = future.filter(|_| segment == "await") {
                    ty = value.to_string();
                    continue;
                }
                // A `Future`'s own members, and a type that says not of what.
                if future.is_some()
                    || segment == "await" && self.dart_awaitable(&ty)
                    // `Db.all.first`: a member of an outside type may be
                    // a value of the tree's.
                    || (i > 0 || !of_type)
                        && segment != "await"
                        && (outside || !self.types.contains(&(lang, ty.as_str())))
                {
                    return Settled::Unknown;
                }
                if segment == "await" {
                    continue;
                }
            }
            let name = segment.strip_suffix("()").unwrap_or(segment);
            let call = segment.ends_with(')');
            let applied = i == 0 && lang == "scala" && call && name == "apply";
            let in_tree = !outside
                && (self.types.contains(&(lang, last_segment(&ty)))
                    || lang == "swift" && self.aliases.contains_key(&ty));
            if !in_tree {
                // `Logger(…)`: the class, as below.
                if applied && !self.functions.contains(&(lang, last_segment(&ty))) {
                    if outside {
                        ty = format!("{ty}.{name}");
                    }
                    continue;
                }
                // A property of an outside type's value is one too; what a
                // call of it returns may be anything the caller hands it.
                if call {
                    return Settled::Unknown;
                }
                return Settled::Outside(format!("{ty}.{name}"));
            }
            // A base's companion lends no `apply`, and Dart inherits no
            // static member: `Db.named()` is `Db`'s constructor, whatever a
            // base calls `named`.
            let own = applied || lang == "dart" && i == 0 && of_type;
            if own && call && self.constructors.contains(&(last_segment(&ty), name)) {
                continue;
            }
            let found = if own {
                self.of.get(&(lang, last_segment(&ty), name))
            } else {
                let aliased = self.aliases.get(&ty).filter(|_| lang == "swift");
                self.member(lang, &ty, name)
                    .or_else(|| self.member(lang, aliased?, name))
            };
            let next = match found {
                // A closure or an `apply` of the field's value.
                Some(m) if call && !m.function => return Settled::Unknown,
                Some(m) => match &m.ty {
                    MemberType::Of(t) if t == "Self" => ty,
                    MemberType::Of(t) => t.clone(),
                    MemberType::Outside => {
                        outside = true;
                        format!("{ty}.{name}")
                    }
                    MemberType::Unknown => return Settled::Unknown,
                },
                // `Foo(…)`: the class, unless a function has the name.
                None if applied => {
                    let last = last_segment(&ty);
                    if self.functions.contains(&(lang, last)) {
                        return Settled::Unknown;
                    }
                    ty
                }
                None if lang == "swift" && call && name == "init" => ty,
                // `Db.named(…)`: a named constructor.
                None if lang == "dart" && call && i == 0 && of_type => ty,
                None => return Settled::Unknown,
            };
            ty = next;
        }
        // An un-awaited `Future`.
        if lang == "dart" && ty.contains('<') {
            return Settled::Unknown;
        }
        if outside {
            Settled::Outside(ty)
        } else {
            Settled::Type(ty)
        }
    }

    /// The type of the receiver `chain` of the call `j` of `f`; `None` too
    /// where an extension of the tree may declare what is called.
    fn receiver(
        &self,
        f: &FileFacts,
        j: usize,
        chain: &str,
        extensions: &Extensions,
    ) -> Option<String> {
        let Settled::Type(ty) = self.settled(f, chain) else {
            return None;
        };
        // An extension of the tree may declare it.
        let name = &f.references[j].name;
        let known = self.member(&f.language, &ty, name).is_some();
        (known || !extensions.may_declare(&f.language, &ty, name)).then_some(ty)
    }
}

/// What [`Members::settled`] reads a written value as.
pub(crate) enum Settled {
    Type(String),
    /// A value from outside the tree, by the member it was read off
    /// (`URLSession.shared`): a receiver written so reaches nothing in it.
    Outside(String),
    Unknown,
}

/// Replace each type written as a member of a type by the type that member
/// is declared to have, and a Swift `typealias` by what it names. An entry
/// no declaration types is dropped: the variable is then an untyped one.
/// A receiver written as such a chain (`App.shared.store.save()`) is read the
/// same way.
pub fn settle_type_members(
    graph: &Graph,
    facts: &mut [FileFacts],
    aliases: &HashMap<String, String>,
) {
    if !facts.iter().any(|f| typed_by_value(&f.language)) {
        return;
    }
    for f in facts.iter_mut() {
        if typed_by_value(&f.language) && f.language != "swift" {
            f.written_types = written_types(f);
        }
    }
    let _s = cgg_core::profile::span("resolve::member-types");
    crate::dart_aliases::settle(graph, facts);
    let extensions = extension_members(facts);
    type Edits = (
        [Vec<Option<String>>; 3],
        Vec<(usize, String)>,
        Vec<cgg_core::ScopedType>,
        (Vec<(usize, Receiver)>, Vec<RefRecord>),
    );
    let edits: Vec<(usize, Edits)> = {
        let members = Members::build(graph, facts, aliases);
        let elements = Elements::build(facts, &members);
        facts
            .par_iter()
            .enumerate()
            .filter(|(_, f)| typed_by_value(&f.language))
            .map(|(i, f)| {
                let typed = |ty: Settled| match ty {
                    // Only `await` opens a `Future<Db>`.
                    Settled::Type(ty) if f.language == "dart" && ty.contains('<') => {
                        ty.split('<').next().map(str::to_string)
                    }
                    Settled::Type(ty) => Some(members.named(&f.language, ty)),
                    Settled::Outside(ty) => Some(ty),
                    Settled::Unknown => None,
                };
                let settle = |ty: &str| typed(members.settled(f, ty));
                let dart = f.language == "dart";
                let mut scopes = dart.then(|| dart::Scopes::build(f));
                let promoted = scopes
                    .as_ref()
                    .map_or_else(Vec::new, |s| members.dart_promotions(f, s));
                if let Some(s) = &mut scopes {
                    s.promote(&promoted);
                }
                let scopes = scopes;
                let at = |site: u32| dart::Place {
                    site: scopes.as_ref().map(|s| (site, s)),
                    owner: scopes
                        .as_ref()
                        .and_then(|s| Members::dart_owner(f, s, site)),
                };
                // Fields a class records once per method.
                let mut fields: HashMap<(Option<&str>, String), Option<String>> =
                    HashMap::new();
                let mut local = |t: &cgg_core::LocalType| {
                    if !dart || !dart_chained(&t.type_name) {
                        return settle(&t.type_name);
                    }
                    let place = at(t.scope_byte);
                    if !t.var_name.starts_with("this.") {
                        return typed(members.dart_value(f, place, &t.type_name));
                    }
                    let place = dart::Place {
                        site: None,
                        ..place
                    };
                    fields
                        .entry((place.owner, t.type_name.clone()))
                        .or_insert_with(|| {
                            typed(members.dart_value(f, place, &t.type_name))
                        })
                        .clone()
                };
                let mut receivers: Vec<(usize, String)> = f
                    .references
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| {
                        names_type(&f.language, &r.receiver_hint)
                            && r.receiver_hint.contains('.')
                            && !r.typed_receiver
                    })
                    .filter_map(|(j, r)| {
                        let chain = cgg_lang::receiver::member_chain(&r.receiver_hint)?;
                        // `NS.Db.make()`: the receiver is a type itself.
                        let value =
                            |s: &str| s.ends_with(')') || !names_type(&f.language, s);
                        if !chain.split('.').any(value) {
                            return None;
                        }
                        let ty = members.receiver(f, j, &chain, &extensions)?;
                        Some((j, ty))
                    })
                    .collect();
                if dart {
                    let done: HashSet<usize> =
                        receivers.iter().map(|(j, _)| *j).collect();
                    let chains: HashMap<(u32, u32), &str> = f
                        .receiver_chains
                        .iter()
                        .map(|(site, len, c)| ((*site, *len), c.as_str()))
                        .collect();
                    receivers.extend(f.references.iter().enumerate().filter_map(
                        |(j, r)| {
                            let plain = r.receiver_hint.as_str();
                            if r.typed_receiver || plain.is_empty() || done.contains(&j) {
                                return None;
                            }
                            let place = || at(r.site_byte);
                            let chain =
                                match chains.get(&(r.site_byte, plain.len() as u32)) {
                                    Some(c) if dart_chained(c) => c,
                                    // `(await Db.open()).put()`.
                                    Some(c) if c.contains(".await") => {
                                        return members
                                            .receiver(f, j, c, &extensions)
                                            .map(|ty| (j, ty));
                                    }
                                    Some(_) => return None,
                                    None if members.dart_from_elsewhere(
                                        f,
                                        place(),
                                        plain,
                                    ) =>
                                    {
                                        plain
                                    }
                                    None => return None,
                                };
                            let extended = extensions.declare(&f.language, &r.name);
                            members
                                .dart_receiver(f, place(), chain, &r.name, extended)
                                .map(|ty| (j, ty))
                        },
                    ));
                }
                let types = [
                    f.local_types.iter().map(&mut local).collect(),
                    f.field_types
                        .iter()
                        .map(|t| {
                            let owner = Some(last_segment(&t.owner));
                            typed(members.declared(f, owner, &t.type_name))
                        })
                        .collect(),
                    f.module_types
                        .iter()
                        .map(|t| {
                            typed(members.declared(f, None, &t.type_name)).or_else(|| {
                                let call = dart && !dart_chained(&t.type_name);
                                settle(&t.type_name).filter(|_| call)
                            })
                        })
                        .collect(),
                ];
                let taken = elements.receivers(f, &extensions);
                (i, (types, receivers, promoted, taken))
            })
            .collect()
    };
    fn apply<T>(
        entries: &mut Vec<T>,
        types: Vec<Option<String>>,
        slot: impl Fn(&mut T) -> &mut String,
    ) {
        let mut types = types.into_iter();
        entries.retain_mut(|e| match types.next().flatten() {
            Some(ty) => {
                *slot(e) = ty;
                true
            }
            None => false,
        });
    }
    for (i, ([locals, fields, modules], receivers, promoted, (taken, made))) in edits {
        let f = &mut facts[i];
        f.promotions = Vec::new();
        f.scoped_types.extend(promoted);
        f.receiver_chains = Vec::new();
        apply(&mut f.local_types, locals, |t| &mut t.type_name);
        apply(&mut f.field_types, fields, |t| &mut t.type_name);
        apply(&mut f.module_types, modules, |t| &mut t.type_name);
        for (j, ty) in receivers {
            type_receiver(f, j, ty);
        }
        for (j, on) in taken {
            match on {
                _ if f.references[j].typed_receiver => {}
                Receiver::Typed(ty) => type_receiver(f, j, ty),
                Receiver::Outside(ty) => {
                    f.dep_receivers.insert(j, ty);
                }
            }
        }
        f.references.extend(made);
        f.elements = None;
    }
}

/// The name of a probe reference; no call has it.
pub(crate) const PROBE: &str = "\u{0}member-chain";

/// The calls of one file whose receiver is a chain starting at a value.
#[derive(Debug, Default)]
pub struct ValueChains {
    /// The reference count before the probes.
    before: usize,
    calls: Vec<ValueChain>,
}

/// `a.store.log` in `a.store.log.put()`.
#[derive(Debug)]
struct ValueChain {
    call: usize,
    head: ChainHead,
    /// `store.log`.
    members: String,
    /// Scala: the receiver as the source has it, or the value of the local
    /// it is.
    written: String,
}

#[derive(Debug)]
enum ChainHead {
    /// `self`: the type the call is in.
    Within(String),
    /// A variable or a call, typed by the propagation as the receiver of
    /// this probe.
    Probe(usize),
}

/// Finds the Swift and Scala calls whose receiver is a chain of members of a
/// value (`a.store.log.put()`, `self.store.log.put()`), and adds a probe reference
/// for the value, so that the type propagation reads it as any receiver.
/// [`settle_value_chains`] follows the members and takes the probes away.
pub fn open_value_chains(facts: &mut [FileFacts]) -> Vec<ValueChains> {
    facts.par_iter_mut().map(open_chains).collect()
}

fn open_chains(f: &mut FileFacts) -> ValueChains {
    let mut out = ValueChains {
        before: f.references.len(),
        calls: Vec::new(),
    };
    let scala = f.language == "scala";
    if !scala && f.language != "swift" {
        return out;
    }
    let spans = crate::spans::SpanIndex::build(&f.definitions);
    let copies = scala
        .then(|| crate::scala_values::Copies::build(f))
        .flatten();
    let mut probes: Vec<RefRecord> = Vec::new();
    for (call, r) in f.references.iter().enumerate() {
        let mut site = r.site_byte;
        let mut hint = std::borrow::Cow::Borrowed(r.receiver_hint.as_str());
        if !r.typed_receiver
            && let Some(copies) = &copies
            && let Some((chain, at)) = copies.through(f, &spans, &hint, site)
        {
            (hint, site) = (chain.into(), at);
        }
        let hint = &*hint;
        if r.typed_receiver
            || !hint.contains('.')
            || !hint.starts_with(|c: char| c.is_lowercase() || c == '_')
        {
            continue;
        }
        let chain = match scala {
            true => cgg_lang::receiver::member_chain(hint),
            false => cgg_lang::receiver::swift_member_chain(hint),
        };
        let Some(chain) = chain else {
            continue;
        };
        let split = if scala {
            crate::scala_chains::split_head(&chain)
        } else {
            chain.split_once('.')
        };
        let Some((head, members)) = split else {
            continue;
        };
        // The propagation reads `self.store` itself.
        if head == "self" && !members.contains('.') && !members.ends_with(')')
            || head == "super"
        {
            continue;
        }
        let head = if head == "self" {
            let within = crate::type_hints::enclosing_def(f, &spans, r.site_byte)
                .and_then(owner_of);
            let Some(ty) = within else { continue };
            ChainHead::Within(ty.to_string())
        } else {
            probes.push(RefRecord {
                name: PROBE.to_string(),
                receiver_hint: head.to_string(),
                site_line: r.site_line,
                site_byte: site,
                ..RefRecord::default()
            });
            ChainHead::Probe(probes.len() - 1)
        };
        let members = members.to_string();
        out.calls.push(ValueChain {
            call,
            head,
            members,
            written: if scala {
                hint.to_string()
            } else {
                String::new()
            },
        });
    }
    f.references.extend(probes);
    out
}

/// Types the receivers [`open_value_chains`] found whose members can be
/// followed. The others are left as written.
pub fn settle_value_chains(
    graph: &Graph,
    facts: &mut [FileFacts],
    aliases: &HashMap<String, String>,
    chains: Vec<ValueChains>,
) {
    /// The calls of a file with their chains, and what Scala ones wrote.
    type Typed = (usize, Vec<(usize, String)>, HashMap<usize, String>);
    let mut typed: Vec<Typed> = Vec::new();
    for (i, (f, chains)) in facts.iter_mut().zip(chains).enumerate() {
        if chains.calls.is_empty() {
            continue;
        }
        let probes = f.references.split_off(chains.before);
        if !probes.is_empty() {
            f.untyped_receivers.retain(|(_, n, _)| n != PROBE);
            f.written_receivers.retain(|(_, n, _)| n != PROBE);
        }
        let scala = f.language == "scala";
        let mut calls = Vec::new();
        let mut written = HashMap::new();
        for c in chains.calls {
            let ty = match &c.head {
                ChainHead::Within(ty) => ty.as_str(),
                ChainHead::Probe(p) => {
                    let p = &probes[*p];
                    if p.weak_receiver_type {
                        continue;
                    }
                    p.receiver_hint.trim_end_matches(['?', '!'])
                }
            };
            let path = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
            if scala {
                // One left as written may be a package.
                calls.push((c.call, format!("{ty}.{}", c.members)));
                written.insert(c.call, c.written);
            } else if ty.starts_with(char::is_uppercase) && ty.chars().all(path) {
                calls.push((c.call, format!("{ty}().{}", c.members)));
            }
        }
        if !calls.is_empty() {
            typed.push((i, calls, written));
        }
    }
    if typed.is_empty() {
        return;
    }
    let _s = cgg_core::profile::span("resolve::member-types");
    let extensions = extension_members(facts);
    type Read = (usize, Result<String, String>);
    let settled: Vec<(usize, Vec<Read>)> = {
        let members = Members::build(graph, facts, aliases);
        let scala = crate::scala_chains::Reader::new(&members, facts);
        let swift = crate::swift_values::OutsideValues::build(facts, &members);
        typed
            .into_par_iter()
            .map(|(i, calls, written)| {
                let f = &facts[i];
                if f.language == "scala" {
                    let read =
                        scala.receivers(f, calls, &written, &extensions).into_iter();
                    return (i, read.map(|(j, ty)| (j, Ok(ty))).collect());
                }
                let read = |(j, chain): (usize, String)| {
                    let ty = members.receiver(f, j, &chain, &extensions).map(Ok);
                    let outside = || swift.owner(&f.references[j], &chain).map(Err);
                    Some((j, ty.or_else(outside)?))
                };
                (i, calls.into_iter().filter_map(read).collect())
            })
            .collect()
    };
    for (i, calls) in settled {
        for (j, ty) in calls {
            match ty {
                Ok(ty) => type_receiver(&mut facts[i], j, ty),
                Err(outside) => {
                    facts[i].dep_receivers.insert(j, outside);
                }
            }
        }
    }
}

/// Makes `ty` the receiver of the call `j`, keeping what was written.
fn type_receiver(f: &mut FileFacts, j: usize, ty: String) {
    let r = &mut f.references[j];
    let written = std::mem::replace(&mut r.receiver_hint, ty);
    r.typed_receiver = true;
    f.written_receivers
        .push((r.site_byte, r.name.clone(), written));
}

/// The type names a Dart or Scala file writes: for a variable or a field, in a
/// signature, or as the receiver of a call.
fn written_types(f: &FileFacts) -> Vec<String> {
    fn head(ty: &str) -> &str {
        let end = ty.find(|c: char| !(c.is_alphanumeric() || c == '_'));
        &ty[..end.unwrap_or(ty.len())]
    }
    let named = f
        .local_types
        .iter()
        .map(|t| t.type_name.as_str())
        .chain(f.field_types.iter().map(|t| t.type_name.as_str()))
        .chain(f.module_types.iter().map(|t| t.type_name.as_str()))
        .chain(f.references.iter().map(|r| r.receiver_hint.as_str()))
        .map(head);
    // `api.Foo` is no `Foo` of an unprefixed import.
    let signed = f.definitions.iter().flat_map(|d| {
        d.signature_hint
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.')))
            .filter(|t| !t.contains('.'))
    });
    let mut out: Vec<String> = named
        .chain(signed)
        .filter(|t| t.starts_with(char::is_uppercase))
        .map(str::to_string)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// One Scala `object` declaring its own `apply`.
struct ScalaApplies {
    file: FileId,
    package: String,
    /// `a.b.Foo`.
    path: String,
    /// The parameter lists of its `apply`s.
    signatures: Vec<String>,
    /// Those of the case class it accompanies, whose generated `apply` the
    /// call may be of instead.
    generated: Vec<String>,
}

/// What the wildcard imports of `f` in scope at `site` import from.
fn wildcards(f: &FileFacts, site: u32) -> impl Iterator<Item = &str> {
    let imports = f
        .imports
        .iter()
        .filter(move |i| i.kind == "import" && i.alias.is_empty() && i.visible_at(site));
    imports.filter_map(|i| {
        let path = i.path.trim();
        path.strip_suffix("._").or_else(|| path.strip_suffix(".*"))
    })
}

/// Scala `Foo(…)` where an `object Foo` in scope declares an `apply` taking
/// that many arguments is a call of it, not of the class's constructor,
/// which only `new Foo(…)` names: read as the `Foo.apply(…)` it is. Where
/// a case class's generated `apply` takes that many too, the argument types
/// decide, which cgg does not read: the call keeps naming the class. The
/// object is the calling file's, else one an import names, else one of the
/// calling file's package, else the one a wildcard import brings.
pub fn settle_scala_applies(facts: &mut [FileFacts]) {
    let mut by_name: HashMap<String, Vec<ScalaApplies>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "scala") {
        let case_classes: HashSet<&str> = f
            .definitions
            .iter()
            .filter(|d| {
                crate::intra_file::scala_companion_synthesized(
                    &d.simple_name,
                    &d.attributes,
                )
            })
            .filter_map(owner_of)
            .collect();
        for d in &f.definitions {
            if d.simple_name != "apply"
                || d.attributes.iter().any(|a| a.starts_with("derive:"))
            {
                continue;
            }
            let object = f
                .type_spans
                .iter()
                .filter(|t| t.start_byte <= d.start_byte && d.end_byte <= t.end_byte)
                .min_by_key(|t| t.end_byte - t.start_byte)
                .filter(|t| t.kind == "object" && !t.name.is_empty());
            let Some(object) = object else { continue };
            let path = if object.package.is_empty() {
                object.name.clone()
            } else {
                format!("{}.{}", object.package, object.name)
            };
            let objects = by_name
                .entry(last_segment(&object.name).to_string())
                .or_default();
            let signature = d.arity_signature().to_string();
            match objects
                .iter_mut()
                .find(|o| o.file == f.file && o.path == path)
            {
                Some(o) => o.signatures.push(signature),
                None => objects.push(ScalaApplies {
                    file: f.file,
                    package: object.package.clone(),
                    path,
                    signatures: vec![signature],
                    generated: f
                        .definitions
                        .iter()
                        .filter(|c| {
                            c.variant == DefVariant::Constructor
                                && c.simple_name == last_segment(&object.name)
                                && case_classes.contains(c.simple_name.as_str())
                        })
                        .map(|c| c.arity_signature().to_string())
                        .collect(),
                }),
            }
        }
    }
    if by_name.is_empty() {
        return;
    }
    // The packages declaring a type of each such name, and the names a `def`
    // has too: inherited, it hides what a wildcard import brings.
    let mut declared: HashSet<(String, String)> = HashSet::new();
    let mut defs: HashSet<String> = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "scala") {
        for d in &f.definitions {
            if d.variant != DefVariant::Constructor
                && by_name.contains_key(&d.simple_name)
            {
                defs.insert(d.simple_name.clone());
            }
        }
        for t in f
            .type_spans
            .iter()
            .filter(|t| by_name.contains_key(&t.name))
        {
            declared.insert((t.package.clone(), t.name.clone()));
        }
    }
    for f in facts.iter_mut().filter(|f| f.language == "scala") {
        let here: HashSet<&str> = f
            .type_spans
            .iter()
            .map(|t| t.package.as_str())
            .chain(
                f.imports
                    .iter()
                    .filter(|i| i.kind == "scala-package")
                    .map(|i| i.path.as_str()),
            )
            .collect();
        let functions: HashSet<&str> = f
            .definitions
            .iter()
            .filter(|d| d.variant != DefVariant::Constructor)
            .map(|d| d.simple_name.as_str())
            .collect();
        let locals = crate::scope::FileLocals::build(f);
        let mut calls: Vec<usize> = Vec::new();
        for (i, r) in f.references.iter().enumerate() {
            let Some(objects) = by_name.get(&r.name) else {
                // A renamed import of the object is not followed.
                continue;
            };
            if !r.receiver_hint.is_empty()
                || r.paren_less
                || r.value_ref
                || r.not_def.is_some()
                || locals.binding_decl_at(&r.name, r.site_byte).is_some()
                || functions.contains(r.name.as_str())
            {
                continue;
            }
            let imported: Vec<&str> = f
                .imports
                .iter()
                .filter(|i| i.kind == "import" && i.visible_at(r.site_byte))
                .filter_map(|i| {
                    let local = if i.alias.is_empty() {
                        last_segment(&i.path)
                    } else {
                        i.alias.as_str()
                    };
                    (local == r.name).then_some(i.path.as_str())
                })
                .collect();
            let object = objects.iter().find(|o| o.file == f.file).or_else(|| {
                if imported.is_empty() {
                    objects
                        .iter()
                        .find(|o| here.contains(o.package.as_str()))
                        .or_else(|| {
                            let own = defs.contains(&r.name)
                                || here.iter().any(|p| {
                                    declared.contains(&(p.to_string(), r.name.clone()))
                                });
                            let mut brought = objects.iter().filter(|o| {
                                !own && wildcards(f, r.site_byte).any(|w| {
                                    o.path
                                        .strip_suffix(r.name.as_str())
                                        .and_then(|h| h.strip_suffix('.'))
                                        == Some(w)
                                })
                            });
                            let one = brought.next();
                            one.filter(|_| brought.next().is_none())
                        })
                } else {
                    objects.iter().find(|o| {
                        imported.iter().any(|p| {
                            o.path
                                .strip_suffix(p)
                                .is_some_and(|h| h.is_empty() || h.ends_with('.'))
                        })
                    })
                }
            });
            let takes = |signatures: &[String]| {
                signatures.iter().any(|s| {
                    r.arity.is_none_or(|n| {
                        crate::type_hints::accepts_arity(s, n) != Some(false)
                    })
                })
            };
            if object.is_some_and(|o| takes(&o.signatures) && !takes(&o.generated)) {
                calls.push(i);
            }
        }
        for i in calls {
            let r = &mut f.references[i];
            r.receiver_hint = std::mem::replace(&mut r.name, "apply".to_string());
        }
    }
}

impl Extensions {
    /// Whether an extension of the tree may be what declares `member` of
    /// `ty`, which no lookup by the type would find. In Scala one would, for
    /// a type of the tree or a final one of the standard library.
    pub(crate) fn may_declare(&self, language: &str, ty: &str, member: &str) -> bool {
        !self.read_by_type(language, ty) && self.declare(language, member)
    }

    /// Whether an extension declares `member`, and a lookup by `ty` tells
    /// if it is one `ty` takes.
    pub(crate) fn settle(&self, language: &str, ty: &str, member: &str) -> bool {
        self.read_by_type(language, ty) && self.declare(language, member)
    }

    fn read_by_type(&self, language: &str, ty: &str) -> bool {
        language == "scala"
            && (self.scala_types.contains(last_segment(ty))
                || crate::libscope::scala_final(ty))
    }

    pub(crate) fn declare(&self, language: &str, member: &str) -> bool {
        self.members
            .contains(&(language.to_string(), member.to_string()))
    }
}

/// The implicit conversions `f` declares (`implicit def ops(x: T): Ops`),
/// each with the class its result is.
pub(crate) fn scala_conversions(
    f: &FileFacts,
) -> impl Iterator<Item = (&DefRecord, &str)> {
    let defs = f.definitions.iter().filter(|_| f.language == "scala");
    defs.filter_map(|d| {
        let (mods, _) = d.signature_hint.split_once("def ")?;
        let made = crate::type_hints::declared_return("scala", d)?;
        mods.split_whitespace()
            .any(|w| w == "implicit")
            .then_some((d, made))
    })
}

/// What the run's extensions declare.
#[derive(Debug, Default)]
pub struct Extensions {
    /// `(language, member)` a Dart `extension`, a Scala implicit class or a
    /// Scala `extension` clause declares: callable through a receiver whose
    /// own type declares no such member.
    pub members: HashSet<(String, String)>,
    /// The simple names of the tree's Scala classes and traits, and of its
    /// Java and Kotlin types: which extensions one takes is known
    /// (`LibIndex::scala_extensions_for`).
    pub scala_types: HashSet<String>,
}

/// See [`Extensions`].
pub fn extension_members(facts: &[FileFacts]) -> Extensions {
    let mut out = HashSet::new();
    let mut add = |f: &FileFacts, name: &str| {
        out.insert((f.language.clone(), name.to_string()));
    };
    let converted: HashSet<&str> = facts
        .iter()
        .flat_map(scala_conversions)
        .map(|(_, made)| last_segment(made))
        .collect();
    for f in facts {
        match f.language.as_str() {
            // The plugin records an extension's member under no owner.
            "dart" => f
                .definitions
                .iter()
                .filter(|d| d.qualified_name == d.simple_name)
                .for_each(|d| add(f, &d.simple_name)),
            "scala" => {
                let implicit: HashSet<&str> = f
                    .definitions
                    .iter()
                    .filter(|d| {
                        d.signature_hint.split_once("class ").is_some_and(|(m, _)| {
                            m.split_whitespace().any(|w| w == "implicit")
                        })
                    })
                    .map(|d| d.simple_name.as_str())
                    .collect();
                f.definitions
                    .iter()
                    .filter(|d| {
                        owner_of(d).is_some_and(|o| {
                            implicit.contains(o) || converted.contains(o)
                        })
                    })
                    .for_each(|d| add(f, &d.simple_name));
                f.view_refs
                    .iter()
                    .filter(|v| v.kind == cgg_lang::plugins::scala::EXTENSION_METHOD_KIND)
                    .for_each(|v| add(f, &v.name));
            }
            _ => {}
        }
    }
    let mut scala_types = HashSet::new();
    if facts.iter().any(|f| f.language == "scala") {
        for f in facts {
            match f.language.as_str() {
                "scala" => scala_types.extend(
                    f.type_spans
                        .iter()
                        .filter(|t| t.kind != "object" && !t.name.is_empty())
                        .map(|t| last_segment(&t.name).to_string()),
                ),
                "java" | "kotlin" => {
                    let owners = f.definitions.iter().filter_map(owner_of);
                    let types = declared_types(f).chain(owners);
                    scala_types.extend(types.map(str::to_string));
                }
                _ => {}
            }
        }
    }
    Extensions {
        members: out,
        scala_types,
    }
}

/// A Swift global is seen by every file of its module: each file calling
/// through a name it does not declare itself gets the type the tree's
/// globals of that name agree on. A `private` or `fileprivate` one spans
/// its own file only ([`cgg_core::ModuleType::end_byte`]).
pub fn share_swift_globals(facts: &mut [FileFacts]) {
    let mut globals: BTreeMap<String, Option<String>> = BTreeMap::new();
    let mut untyped: HashSet<String> = HashSet::new();
    for f in facts.iter().filter(|f| f.language == "swift") {
        for m in f.module_types.iter().filter(|m| m.end_byte == u32::MAX) {
            if m.type_name.is_empty() {
                untyped.insert(m.var_name.clone());
                continue;
            }
            globals
                .entry(m.var_name.clone())
                .and_modify(|t| {
                    if t.as_ref() != Some(&m.type_name) {
                        *t = None;
                    }
                })
                .or_insert_with(|| Some(m.type_name.clone()));
        }
    }
    globals.retain(|name, ty| ty.is_some() && !untyped.contains(name));
    if globals.is_empty() {
        return;
    }
    for f in facts.iter_mut().filter(|f| f.language == "swift") {
        let named: std::collections::BTreeSet<&str> = f
            .references
            .iter()
            .map(|r| r.receiver_hint.as_str())
            .filter(|r| globals.contains_key(*r))
            .filter(|r| f.module_types.iter().all(|m| m.var_name != **r))
            .collect();
        let shared: Vec<cgg_core::ModuleType> = named
            .into_iter()
            .filter_map(|name| {
                Some(cgg_core::ModuleType {
                    var_name: name.to_string(),
                    type_name: globals.get(name)?.clone()?,
                    decl_byte: u32::MAX,
                    start_byte: 0,
                    end_byte: u32::MAX,
                    mutable: false,
                })
            })
            .collect();
        f.module_types.extend(shared);
    }
}
