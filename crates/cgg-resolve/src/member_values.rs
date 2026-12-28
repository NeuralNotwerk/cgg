//! Bare calls that run the function a field holds: C#, Dart, Swift, Groovy
//! and Scala, and C++ in [`crate::cpp_members`].
//!
//! `hook()` in a class whose field, property or primary constructor
//! parameter `hook` holds a function calls that function, which no name in
//! the tree gives: not the function `hook` a scope further out declares.
//! Such a call gets a [`FileFacts::ns_calls`] entry of no definition. What
//! comes before the outer function is each language's own:
//!
//! * C#: the members of the class and then of its bases, the parameters of
//!   its primary constructor, and so on for each class around it. A member
//!   whose type is no delegate is passed over.
//! * Dart: the members the class itself declares. One it inherits comes
//!   *after* the functions of the library and its imports, and is reached
//!   first only through `this.`.
//! * Swift: the members of the type, its supertypes and their extensions,
//!   whatever their type, then those of the types around it. Methods and
//!   properties of one name overload each other.
//! * Groovy: the methods of the class and its bases, what a static import
//!   names, then the properties, private ones of a base left out. In a
//!   closure the methods of its delegate, which the tree does not show,
//!   come before the properties too: such a call is left alone.
//! * Scala: from the innermost type outward, the members of each, inherited
//!   ones and those of a self-type included, and the parameters of its
//!   constructor, which are not inherited unless they are `val`s. A class
//!   does not see its companion's. An import inside the type is nearer.
//!
//! A type derived from the class may have a method of the name (in Dart a
//! getter), which `this` then calls: that call is left alone too.
//!
//! A base the tree does not declare, or several types might be, ends the
//! reading there: it takes no edge away.

use std::collections::{HashMap, HashSet};

use cgg_core::facts::{MemberScope, MemberValue, NsCall};
use cgg_core::{DefRecord, FileFacts, FileId, RefRecord};
use cgg_lang::member_values::CS_DELEGATE_KIND;
use rayon::prelude::*;

use crate::dispatch::type_stem;

const LANGS: &[&str] = &["csharp", "dart", "swift", "groovy", "scala"];

/// How many classes up a chain of bases is followed.
const DEPTH: usize = 8;

/// The delegate types of .NET a field is commonly declared of; any type
/// outside the tree named `…EventHandler` is one too.
const DELEGATES: &[&str] = &[
    "Action",
    "AsyncCallback",
    "Comparison",
    "Converter",
    "Func",
    "ParameterizedThreadStart",
    "Predicate",
    "RequestDelegate",
    "SendOrPostCallback",
    "ThreadStart",
    "TimerCallback",
    "WaitCallback",
];

/// What the nearest type that has a name has it as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Nearest {
    Value,
    /// A method, or a value that cannot be told from one.
    Other,
}

/// The types of one language.
struct Types<'a> {
    facts: &'a [FileFacts],
    /// Path -> its bodies, with the file each is in.
    scopes: HashMap<String, Vec<(usize, &'a MemberScope)>>,
    /// Last name -> the paths of it, those a Java class has included.
    by_stem: HashMap<&'a str, Vec<String>>,
    /// Path -> the methods it declares, of those some value is named like.
    methods: HashMap<String, HashSet<&'a str>>,
    /// Scala: path and name of those of them that have a parameter list, with
    /// whether it has parameters, and of those with no body.
    taking: HashSet<(String, &'a str, bool)>,
    bodyless: HashMap<(String, &'a str), Vec<Placed>>,
    /// The types that declare each of those methods.
    declaring: HashMap<&'a str, Vec<String>>,
    /// C#: the names of the tree's delegates and of its other types.
    delegates: HashSet<&'a str>,
}

/// The whole path of the type `owner` of `f`.
fn path(f: &FileFacts, owner: &str) -> String {
    match f.language.as_str() {
        "csharp" => crate::cs_types::type_path(f, owner),
        _ => owner.to_string(),
    }
}

/// A definition's qualified name, and where it is.
type Placed = (String, (FileId, u32));

/// What a Scala type has under the name of a value ([`Types::lent_method`]).
enum Lent {
    /// A method the resolver may choose instead.
    Overload,
    Declared(Vec<Placed>),
}

/// Whether the parameter list of the Scala method `d` has parameters; `None`
/// when it has no list that a call writes out.
fn takes_arguments(d: &DefRecord) -> Option<bool> {
    let after = |s: &str, name: &str| {
        let at = s.find(&format!("def {name}"))? + 4 + name.len();
        let rest = s[at..].trim_start();
        let rest = match rest.strip_prefix('[') {
            Some(types) => {
                let mut depth = 1;
                let end = types.find(|c| {
                    depth += match c {
                        '[' => 1,
                        ']' => -1,
                        _ => 0,
                    };
                    depth == 0
                })?;
                types[end + 1..].trim_start()
            }
            None => rest,
        };
        rest.strip_prefix('(').map(|p| p.trim_start().to_string())
    };
    after(&d.signature_hint, &d.simple_name)
        .filter(|p| !p.starts_with("implicit ") && !p.starts_with("using "))
        .map(|p| !p.starts_with(')'))
}

/// The path of the type `d` is a member of.
fn owner_of(f: &FileFacts, d: &DefRecord) -> Option<String> {
    if f.language == "scala" {
        // A class and its companion share their members' qualified names.
        return f
            .member_scopes
            .iter()
            .filter(|s| s.start_byte < d.start_byte && d.end_byte <= s.end_byte)
            .min_by_key(|s| s.end_byte - s.start_byte)
            .map(|s| s.owner.clone());
    }
    crate::names::split_last_segment(&d.qualified_name).map(|(owner, _)| path(f, owner))
}

/// Settles the calls of a value a class declares
/// ([`FileFacts::ns_calls`]).
pub fn settle(facts: &mut [FileFacts]) {
    let found: Vec<(usize, Vec<(usize, NsCall)>)> = LANGS
        .iter()
        .flat_map(|lang| settle_language(facts, lang))
        .chain(crate::cpp_members::settle(facts))
        .collect();
    for (fi, calls) in found {
        for (ri, call) in calls {
            facts[fi].ns_calls.entry(ri).or_insert(call);
        }
    }
}

fn settle_language(
    facts: &[FileFacts],
    lang: &str,
) -> Vec<(usize, Vec<(usize, NsCall)>)> {
    let of_lang = |f: &&FileFacts| f.language == lang;
    let values: HashSet<&str> = facts
        .iter()
        .filter(of_lang)
        .flat_map(|f| &f.member_scopes)
        .flat_map(|s| &s.values)
        .map(|v| v.name.as_str())
        .collect();
    if values.is_empty() {
        return Vec::new();
    }
    // Only a name some function has too can have been bound to it.
    let names: HashSet<&str> = facts
        .iter()
        .filter(of_lang)
        .flat_map(|f| &f.definitions)
        .map(|d| d.simple_name.as_str())
        .filter(|n| values.contains(n))
        .collect();
    if names.is_empty() {
        return Vec::new();
    }
    let types = Types::build(facts, lang, &names);
    facts
        .par_iter()
        .enumerate()
        .filter(|(_, f)| f.language == lang && !f.member_scopes.is_empty())
        .map(|(fi, f)| (fi, types.of_file(fi, f, &names)))
        .filter(|(_, calls)| !calls.is_empty())
        .collect()
}

impl<'a> Types<'a> {
    fn build(facts: &'a [FileFacts], lang: &str, names: &HashSet<&str>) -> Self {
        let mut t = Types {
            facts,
            scopes: HashMap::new(),
            by_stem: HashMap::new(),
            methods: HashMap::new(),
            taking: HashSet::new(),
            bodyless: HashMap::new(),
            declaring: HashMap::new(),
            delegates: HashSet::new(),
        };
        for (fi, f) in facts.iter().enumerate() {
            // A Groovy class may extend a Java one.
            let java = lang == "groovy" && f.language == "java";
            if f.language != lang && !java {
                continue;
            }
            for s in &f.member_scopes {
                let path = path(f, &s.owner);
                // Nothing extends a Scala object (`Owner$`).
                if !s.owner.ends_with('$') {
                    let of = t.by_stem.entry(type_stem(&s.owner)).or_default();
                    if !of.contains(&path) {
                        of.push(path.clone());
                    }
                }
                t.scopes.entry(path).or_default().push((fi, s));
            }
            if java {
                for c in &f.classes {
                    let of = t.by_stem.entry(type_stem(&c.class_qn)).or_default();
                    if !of.contains(&c.class_qn) {
                        of.push(c.class_qn.clone());
                    }
                }
            }
            for v in f.view_refs.iter().filter(|v| v.kind == CS_DELEGATE_KIND) {
                t.delegates.insert(&v.name);
            }
            for d in &f.definitions {
                if names.contains(d.simple_name.as_str())
                    && !d.is_nested_fn()
                    && let Some(path) = owner_of(f, d)
                {
                    let name = d.simple_name.as_str();
                    let takes = (lang == "scala").then(|| takes_arguments(d)).flatten();
                    if let Some(some) = takes {
                        t.taking.insert((path.clone(), name, some));
                    }
                    if lang == "scala" && !d.has_body && takes != Some(true) {
                        t.bodyless
                            .entry((path.clone(), name))
                            .or_default()
                            .push((d.qualified_name.clone(), (f.file, d.start_byte)));
                    }
                    if t.methods.entry(path.clone()).or_default().insert(name) {
                        t.declaring.entry(name).or_default().push(path);
                    }
                }
            }
        }
        t
    }

    fn of_file(
        &self,
        fi: usize,
        f: &FileFacts,
        names: &HashSet<&str>,
    ) -> Vec<(usize, NsCall)> {
        let mut out = Vec::new();
        let generic = f.csharp.as_ref().map_or(&[][..], |c| &c.generic_calls);
        for (i, r) in f.references.iter().enumerate() {
            if !names.contains(r.name.as_str())
                || r.value_ref
                || r.property_read
                || r.constructs
                || r.loose_self
                || f.ns_calls.contains_key(&i)
                || generic.binary_search(&r.site_byte).is_ok()
            {
                continue;
            }
            let on_self = matches!(r.receiver_hint.as_str(), "this" | "self");
            let bare = r.receiver_hint.is_empty() && !r.dot_call;
            if (on_self || bare)
                && let Some(call) = self.what_runs(fi, f, r, on_self)
            {
                out.push((i, call));
            }
        }
        out
    }

    /// The callee of the call `r` when a value has its name: none, or the
    /// `def` the value implements. `None` leaves the call to the resolver.
    fn what_runs(
        &self,
        fi: usize,
        f: &FileFacts,
        r: &RefRecord,
        on_self: bool,
    ) -> Option<NsCall> {
        let site = r.site_byte;
        let within = |a: u32, b: u32| a <= site && site < b;
        let mut around: Vec<&MemberScope> = f
            .member_scopes
            .iter()
            .filter(|s| within(s.start_byte, s.end_byte))
            .collect();
        around.sort_by_key(|s| s.end_byte - s.start_byte);
        if around.is_empty() {
            return None;
        }
        // A local or a function declared in a block is nearer.
        if !on_self
            && (f
                .locals
                .iter()
                .any(|l| l.name == r.name && within(l.start_byte, l.end_byte))
                || f.definitions.iter().any(|d| {
                    d.simple_name == r.name
                        && d.nested_in.is_some_and(|(a, b)| within(a, b))
                }))
        {
            return None;
        }
        if f.language == "groovy" && !on_self && statically_imported(f, &r.name) {
            return None;
        }
        let dart = f.language == "dart";
        let scala = f.language == "scala";
        if on_self || dart {
            around.truncate(1);
        }
        for s in around {
            let own = |v: &&MemberValue| v.name == r.name;
            if scala
                && f.imports.iter().any(|i| {
                    (s.start_byte..s.end_byte).contains(&i.site_byte)
                        && i.visible_at(site)
                        && (i.alias == r.name || type_stem(&i.path) == r.name)
                })
            {
                return None;
            }
            // In its own declaration the name is something else.
            if !scala
                && s.values
                    .iter()
                    .filter(own)
                    .any(|v| within(v.start_byte, v.end_byte))
            {
                return None;
            }
            let nearest = if dart && !on_self {
                s.values.iter().any(|v| own(&v)).then_some(Nearest::Value)
            } else {
                self.nearest(fi, f, s, &r.name)
            };
            // Scala: a value and a method that takes arguments are overloads,
            // and what a trait declares is reached there, its value or not.
            let mut defs = Vec::new();
            if scala && nearest == Some(Nearest::Value) {
                match self.lent_method(fi, f, s, r) {
                    Some(Lent::Overload) => return None,
                    Some(Lent::Declared(d)) => defs = d,
                    None => {}
                }
            }
            if let Some(n) = nearest {
                let runs = n == Nearest::Value
                    && (matches!(f.language.as_str(), "csharp" | "scala")
                        || !self.overridden(&path(f, &s.owner), &r.name));
                let name = defs.first().map_or(&r.name, |(qn, _)| qn).clone();
                let at = defs.into_iter().map(|(_, at)| at).collect();
                return runs.then(|| NsCall::new(name, at));
            }
        }
        None
    }

    /// Scala: the method of `s` or a base of it that the call `r` may mean
    /// though a value has its name: one with a parameter list the call fits,
    /// or the declaration that the value implements.
    fn lent_method(
        &self,
        fi: usize,
        f: &FileFacts,
        s: &MemberScope,
        r: &RefRecord,
    ) -> Option<Lent> {
        let mut declared: Option<&Vec<Placed>> = None;
        let mut seen: HashSet<(String, bool)> = HashSet::new();
        // `sure` is false at and past a type that may be one of several types.
        let mut frontier = vec![(path(f, &s.owner), true)];
        for _ in 0..DEPTH {
            let mut next = Vec::new();
            for (p, sure) in frontier {
                if !seen.insert((p.clone(), sure)) {
                    continue;
                }
                // Types of several files share the path.
                let mut bodies = self.bodies(&p, fi, &f.language);
                let sure = sure && !bodies.is_empty();
                if bodies.is_empty() {
                    bodies = self.scopes.get(&p).cloned().unwrap_or_default();
                }
                for (i, b) in bodies {
                    for b in &b.bases {
                        if let Some(base) = self.base(i, &p, b) {
                            next.push((base, sure));
                        } else if let Some(any) = self.by_stem.get(type_stem(b)) {
                            next.extend(any.iter().map(|p| (p.clone(), false)));
                        }
                    }
                }
                let at = (p, r.name.as_str());
                let takes = |some| self.taking.contains(&(at.0.clone(), at.1, some));
                if !r.paren_less && (takes(true) || r.arity == Some(0) && takes(false)) {
                    return Some(Lent::Overload);
                }
                if let Some(d) = self.bodyless.get(&at) {
                    if !sure || d.len() > 1 {
                        return Some(Lent::Overload);
                    }
                    declared = declared.or(Some(d));
                }
            }
            frontier = next;
        }
        declared.map(|d| Lent::Declared(d.clone()))
    }

    /// What `name` is in the type `s` or, failing that, its bases.
    fn nearest(
        &self,
        fi: usize,
        f: &FileFacts,
        s: &MemberScope,
        name: &str,
    ) -> Option<Nearest> {
        // Where a method comes before every value, however far up it is.
        let methods_first = matches!(f.language.as_str(), "swift" | "groovy");
        let own = path(f, &s.owner);
        let mut found = None;
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![own.clone()];
        for _ in 0..DEPTH {
            let mut next = Vec::new();
            for p in std::mem::take(&mut frontier) {
                if !seen.insert(p.clone()) {
                    continue;
                }
                if self.methods.get(&p).is_some_and(|m| m.contains(name)) {
                    return found.filter(|_| !methods_first).or(Some(Nearest::Other));
                }
                let bodies = self.bodies(&p, fi, &f.language);
                if found.is_none() {
                    found = bodies
                        .iter()
                        .flat_map(|(i, b)| b.values.iter().map(move |v| (*i, v)))
                        .filter(|(_, v)| v.name == name && (!v.private || p == own))
                        .find_map(|(i, v)| self.callable(&self.facts[i], v));
                }
                if found.is_some() && !methods_first {
                    continue;
                }
                for (i, b) in &bodies {
                    next.extend(b.bases.iter().filter_map(|b| self.base(*i, &p, b)));
                }
            }
            if next.is_empty() || found.is_some() && !methods_first {
                break;
            }
            frontier = next;
        }
        found
    }

    /// Whether a type derived from `own` has a method `name`, a Dart getter
    /// included, which a call on `this` may enter.
    fn overridden(&self, own: &str, name: &str) -> bool {
        self.declaring
            .get(name)
            .into_iter()
            .flatten()
            .filter(|p| *p != own)
            .any(|p| {
                let mut seen: HashSet<String> = HashSet::new();
                let mut frontier = vec![p.clone()];
                for _ in 0..DEPTH {
                    let mut next = Vec::new();
                    for p in frontier.drain(..) {
                        if p == own {
                            return true;
                        }
                        if !seen.insert(p.clone()) {
                            continue;
                        }
                        for (i, b) in self.scopes.get(&p).into_iter().flatten() {
                            next.extend(
                                b.bases.iter().filter_map(|b| self.base(*i, &p, b)),
                            );
                        }
                    }
                    frontier = next;
                }
                false
            })
    }

    /// The bodies of the type `path` as the file `fi` sees it: all of them
    /// where one declares it and the rest are its extensions or parts,
    /// else those of the file.
    fn bodies(&self, path: &str, fi: usize, lang: &str) -> Vec<(usize, &'a MemberScope)> {
        let Some(all) = self.scopes.get(path) else {
            return Vec::new();
        };
        let one = lang == "csharp" || all.iter().filter(|(_, s)| !s.extends).count() < 2;
        let mut out: Vec<_> = all
            .iter()
            .filter(|(i, _)| one || *i == fi)
            .copied()
            .collect();
        out.sort_by_key(|(i, _)| *i != fi);
        out
    }

    /// The path of the type `written` as a base of `of` in the file `fi`.
    fn base(&self, fi: usize, of: &str, written: &str) -> Option<String> {
        let stem = type_stem(written.split('(').next().unwrap_or(written));
        let all = self.by_stem.get(stem)?;
        let only = |fits: &dyn Fn(&str) -> bool| {
            let mut fit = all.iter().filter(|p| fits(p));
            fit.next().filter(|_| fit.next().is_none()).cloned()
        };
        // `A.Base`, and a class imported by name.
        let name = written
            .split(['<', '(', '['])
            .next()
            .unwrap_or(written)
            .trim();
        if name.contains('.') {
            let below = format!(".{name}");
            return only(&|p| p == name || p.ends_with(&below));
        }
        if let [one] = all.as_slice() {
            return Some(one.clone());
        }
        let imports = &self.facts[fi].imports;
        if let Some(p) = only(&|p| imports.iter().any(|i| i.path == p)) {
            return Some(p);
        }
        // The nearest scope that declares one, then the file, then a
        // namespace it opens.
        let mut around = of;
        while let Some((up, _)) = around.rsplit_once('.') {
            if let Some(p) = all
                .iter()
                .find(|p| p.strip_suffix(stem).is_some_and(|o| o == format!("{up}.")))
            {
                return Some(p.clone());
            }
            around = up;
        }
        only(&|p| {
            self.scopes
                .get(p)
                .is_some_and(|s| s.iter().any(|(i, s)| *i == fi && !s.extends))
        })
        .or_else(|| {
            only(&|p| {
                p.strip_suffix(stem)
                    .and_then(|o| o.strip_suffix('.'))
                    .is_some_and(|o| imports.iter().any(|i| i.path == o))
            })
        })
    }

    /// What a value of the name a call writes is to that call; `None` when
    /// the call passes it over. `f` declares it.
    fn callable(&self, f: &FileFacts, v: &MemberValue) -> Option<Nearest> {
        if v.type_name.is_empty() {
            return Some(Nearest::Value);
        }
        // `using D = System.Action;`
        let alias = f.imports.iter().find(|i| i.alias == v.type_name);
        let ty = alias.map_or(v.type_name.as_str(), |i| type_stem(&i.path));
        match (self.delegates.contains(ty), self.by_stem.contains_key(ty)) {
            (true, false) => Some(Nearest::Value),
            (false, true) if !DELEGATES.contains(&ty) => None,
            (false, false) if DELEGATES.contains(&ty) || ty.ends_with("EventHandler") => {
                Some(Nearest::Value)
            }
            _ => Some(Nearest::Other),
        }
    }
}

/// Whether a static import of the Groovy file `f` may bring `name`.
fn statically_imported(f: &FileFacts, name: &str) -> bool {
    f.imports
        .iter()
        .any(|i| i.kind == "from-import" && (i.alias == name || i.alias == "*"))
}
