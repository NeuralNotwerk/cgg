//! Bare calls that run the function a field holds: C#, Dart, Swift and
//! Groovy.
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
//!   names, then the properties, private ones of a base left out.
//!
//! A base the tree does not declare, or several types might be, ends the
//! reading there: it takes no edge away.

use std::collections::{HashMap, HashSet};

use cgg_core::facts::{MemberScope, MemberValue, NsCall};
use cgg_core::{FileFacts, RefRecord};
use cgg_lang::member_values::CS_DELEGATE_KIND;
use rayon::prelude::*;

use crate::dispatch::type_stem;

const LANGS: &[&str] = &["csharp", "dart", "swift", "groovy"];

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
#[derive(Default)]
struct Types<'a> {
    /// Path -> its bodies, with the file each is in.
    scopes: HashMap<String, Vec<(usize, &'a MemberScope)>>,
    /// Last name -> the paths of it, those a Java class has included.
    by_stem: HashMap<&'a str, Vec<String>>,
    /// Path -> the methods it declares, of those some value is named like.
    methods: HashMap<String, HashSet<&'a str>>,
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

/// Settles the calls of a value a class declares
/// ([`FileFacts::ns_calls`]).
pub fn settle(facts: &mut [FileFacts]) {
    let found: Vec<(usize, Vec<(usize, NsCall)>)> = LANGS
        .iter()
        .flat_map(|lang| settle_language(facts, lang))
        .collect();
    for (fi, calls) in found {
        for (ri, call) in calls {
            facts[fi].ns_calls.entry(ri).or_insert(call);
        }
    }
}

fn settle_language(facts: &[FileFacts], lang: &str) -> Vec<(usize, Vec<(usize, NsCall)>)> {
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
        let mut t = Types::default();
        for (fi, f) in facts.iter().enumerate() {
            // A Groovy class may extend a Java one.
            let java = lang == "groovy" && f.language == "java";
            if f.language != lang && !java {
                continue;
            }
            for s in &f.member_scopes {
                let path = path(f, &s.owner);
                let of = t.by_stem.entry(type_stem(&s.owner)).or_default();
                if !of.contains(&path) {
                    of.push(path.clone());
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
                    && let Some((owner, _)) =
                        crate::names::split_last_segment(&d.qualified_name)
                {
                    t.methods
                        .entry(path(f, owner))
                        .or_default()
                        .insert(&d.simple_name);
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
        for (i, r) in f.references.iter().enumerate() {
            if !names.contains(r.name.as_str())
                || r.value_ref
                || r.property_read
                || r.constructs
                || f.ns_calls.contains_key(&i)
            {
                continue;
            }
            let on_self = matches!(r.receiver_hint.as_str(), "this" | "self");
            let bare = r.receiver_hint.is_empty() && !r.dot_call;
            if (on_self || bare) && self.calls_value(fi, f, r, on_self) {
                out.push((i, NsCall::new(r.name.clone(), Vec::new())));
            }
        }
        out
    }

    fn calls_value(&self, fi: usize, f: &FileFacts, r: &RefRecord, on_self: bool) -> bool {
        let site = r.site_byte;
        let within = |a: u32, b: u32| a <= site && site < b;
        let mut around: Vec<&MemberScope> = f
            .member_scopes
            .iter()
            .filter(|s| within(s.start_byte, s.end_byte))
            .collect();
        around.sort_by_key(|s| s.end_byte - s.start_byte);
        if around.is_empty() {
            return false;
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
            return false;
        }
        if f.language == "groovy" && !on_self && statically_imported(f, &r.name) {
            return false;
        }
        let dart = f.language == "dart";
        if on_self || dart {
            around.truncate(1);
        }
        for s in around {
            let own = |v: &&MemberValue| v.name == r.name;
            // In its own declaration the name is something else.
            if s.values
                .iter()
                .filter(own)
                .any(|v| within(v.start_byte, v.end_byte))
            {
                return false;
            }
            let nearest = if dart && !on_self {
                s.values.iter().any(|v| own(&v)).then_some(Nearest::Value)
            } else {
                self.nearest(fi, f, s, &r.name)
            };
            if let Some(n) = nearest {
                return n == Nearest::Value;
            }
        }
        false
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
                        .filter(|(i, v)| {
                            v.name == name
                                && (!v.private
                                    || p == own
                                    || *i == fi && f.language == "swift")
                        })
                        .find_map(|(_, v)| self.callable(&f.language, v));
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
        if let [one] = all.as_slice() {
            return Some(one.clone());
        }
        // The nearest scope that declares one, then the file.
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
        let mut here = all.iter().filter(|p| {
            self.scopes
                .get(*p)
                .is_some_and(|s| s.iter().any(|(i, s)| *i == fi && !s.extends))
        });
        here.next().filter(|_| here.next().is_none()).cloned()
    }

    /// What a value of the name a call writes is to that call; `None` when
    /// the call passes it over.
    fn callable(&self, lang: &str, v: &MemberValue) -> Option<Nearest> {
        let ty = v.type_name.as_str();
        if lang != "csharp" || ty.is_empty() {
            return Some(Nearest::Value);
        }
        match (self.delegates.contains(ty), self.by_stem.contains_key(ty)) {
            (true, false) => Some(Nearest::Value),
            (false, true) if !DELEGATES.contains(&ty) => None,
            (false, false)
                if DELEGATES.contains(&ty) || ty.ends_with("EventHandler") =>
            {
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
