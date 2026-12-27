//! Bare calls that run the function a C++ data member holds.
//!
//! In a member function `hook()` is looked up in the class, its bases and
//! the classes around it before any namespace, and a data member of the
//! name ends that search: the free function `hook` is hidden, whatever the
//! member's type. A base that depends on a template parameter is not looked
//! into for a bare name, only for `this->hook()`. A function-like macro of
//! the name comes before all of them.
//!
//! The class is the one whose body holds the call, or the one a member
//! function defined outside it names (`void A::run() {…}`). A class that
//! several files declare counts where every declaration this file may mean
//! says the same; a base no class of the tree is known to be ends the
//! reading: it takes no edge away.

use std::collections::{HashMap, HashSet};

use cgg_core::facts::{MemberScope, NsCall};
use cgg_core::{DefRecord, FileFacts, RefRecord};
use cgg_lang::member_values::DEPENDENT;
use rayon::prelude::*;

use crate::cpp_scope::{join, last_segment, named_scopes, prefixes, scope_of};
use crate::spans::SpanIndex;
use crate::type_hints::enclosing_def;

/// How many classes up a chain of bases is followed.
const DEPTH: usize = 8;

/// What a class has a name as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Held {
    Value,
    /// A member function, or a class that cannot be read.
    Other,
    Nothing,
}

struct Classes<'a> {
    /// Class path -> its bodies, with the file each is in.
    bodies: HashMap<String, Vec<(usize, &'a MemberScope)>>,
    /// Last name -> the paths ending in it.
    by_name: HashMap<String, Vec<String>>,
    /// Class name and member function, of the names some data member has.
    methods: HashSet<(String, &'a str)>,
}

fn is_family(f: &FileFacts) -> bool {
    matches!(f.language.as_str(), "c" | "cpp" | "objc")
}

/// The calls of each file that run what a data member holds.
pub(crate) fn settle(facts: &[FileFacts]) -> Vec<(usize, Vec<(usize, NsCall)>)> {
    let family = || facts.iter().filter(|f| is_family(f));
    let values: HashSet<&str> = family()
        .flat_map(|f| &f.member_scopes)
        .flat_map(|s| &s.values)
        .map(|v| v.name.as_str())
        .collect();
    if values.is_empty() {
        return Vec::new();
    }
    // Only a name some function has too can have been bound to it.
    let mut names: HashSet<&str> = HashSet::new();
    let mut macros: HashSet<&str> = HashSet::new();
    for d in family().flat_map(|f| &f.definitions) {
        let name = d.simple_name.as_str();
        if values.contains(name) {
            names.insert(name);
            if d.attributes.iter().any(|a| a == "macro") {
                macros.insert(name);
            }
        }
    }
    names.retain(|n| !macros.contains(n));
    if names.is_empty() {
        return Vec::new();
    }
    let classes = Classes::build(facts, &names);
    facts
        .par_iter()
        .enumerate()
        .filter(|(_, f)| matches!(f.language.as_str(), "cpp" | "objc"))
        .map(|(fi, f)| (fi, classes.of_file(fi, f, &names)))
        .filter(|(_, calls)| !calls.is_empty())
        .collect()
}

impl<'a> Classes<'a> {
    fn build(facts: &'a [FileFacts], names: &HashSet<&str>) -> Self {
        let mut t = Self {
            bodies: HashMap::new(),
            by_name: HashMap::new(),
            methods: HashSet::new(),
        };
        for (fi, f) in facts.iter().enumerate().filter(|(_, f)| is_family(f)) {
            for s in &f.member_scopes {
                let path = named_scopes(&s.owner);
                let of = t
                    .by_name
                    .entry(last_segment(&path).to_string())
                    .or_default();
                if !of.contains(&path) {
                    of.push(path.clone());
                }
                t.bodies.entry(path).or_default().push((fi, s));
            }
            for d in &f.definitions {
                if names.contains(d.simple_name.as_str())
                    && let Some(owner) = scope_of(&d.qualified_name)
                {
                    let class = named_scopes(owner);
                    let class = last_segment(&class).to_string();
                    t.methods.insert((class, &d.simple_name));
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
        let mut spans: Option<SpanIndex> = None;
        for (i, r) in f.references.iter().enumerate() {
            if !names.contains(r.name.as_str())
                || r.value_ref
                || r.property_read
                || r.constructs
                || f.ns_calls.contains_key(&i)
            {
                continue;
            }
            let on_this = r.receiver_hint == "this";
            let bare = r.receiver_hint.is_empty() && !r.dot_call;
            if !(on_this || bare) || f.cpp_rooted.iter().any(|(b, _)| *b == r.site_byte) {
                continue;
            }
            let spans = spans.get_or_insert_with(|| SpanIndex::build(&f.definitions));
            let caller = enclosing_def(f, spans, r.site_byte);
            if self.calls_value(fi, f, r, caller, on_this) {
                out.push((i, NsCall::new(r.name.clone(), Vec::new())));
            }
        }
        out
    }

    fn calls_value(
        &self,
        fi: usize,
        f: &FileFacts,
        r: &RefRecord,
        caller: Option<&DefRecord>,
        on_this: bool,
    ) -> bool {
        let within = |a: u32, b: u32| a <= r.site_byte && r.site_byte < b;
        let local = |l: &cgg_core::facts::LocalBinding| {
            l.name == r.name && within(l.start_byte, l.end_byte)
        };
        // `using a::hook;` in the block is nearer too.
        let opened = |u: &cgg_core::CppUsing| {
            !u.directive
                && u.block.is_some_and(|(a, b)| within(a, b))
                && last_segment(&u.path) == r.name
        };
        if !on_this && (f.locals.iter().any(local) || f.cpp_using.iter().any(opened)) {
            return false;
        }
        let around = f
            .member_scopes
            .iter()
            .filter(|s| within(s.start_byte, s.end_byte))
            .min_by_key(|s| s.end_byte - s.start_byte)
            .map(|s| named_scopes(&s.owner))
            .or_else(|| {
                let owner = named_scopes(scope_of(&caller?.qualified_name)?);
                self.class(&owner, "")
            });
        let mut up = around;
        while let Some(class) = up {
            match self.held(fi, &class, &r.name, on_this) {
                Held::Value => return true,
                Held::Other => return false,
                Held::Nothing if on_this => return false,
                Held::Nothing => {}
            }
            up = scope_of(&class)
                .filter(|o| self.bodies.contains_key(*o))
                .map(str::to_string);
        }
        false
    }

    /// The class `written` names in the scope `from`.
    fn class(&self, written: &str, from: &str) -> Option<String> {
        let near = prefixes(from)
            .map(|p| join(p, written))
            .find(|p| self.bodies.contains_key(p));
        near.or_else(|| {
            // Through a `using namespace`.
            let below = format!("::{written}");
            let mut fits = self
                .by_name
                .get(last_segment(written))?
                .iter()
                .filter(|p| p.ends_with(&below));
            fits.next().filter(|_| fits.next().is_none()).cloned()
        })
    }

    /// What `class` has `name` as, itself or from its nearest base that has
    /// it.
    fn held(&self, fi: usize, class: &str, name: &str, on_this: bool) -> Held {
        let mut seen: HashSet<String> = HashSet::new();
        let mut frontier = vec![class.to_string()];
        for _ in 0..DEPTH {
            let mut found = Held::Nothing;
            let mut next = Vec::new();
            for class in std::mem::take(&mut frontier) {
                if !seen.insert(class.clone()) {
                    continue;
                }
                let own = self.own(fi, &class, name);
                if own == Held::Other {
                    return own;
                }
                if own == Held::Value {
                    found = own;
                    continue;
                }
                for (_, body) in self.seen_bodies(fi, &class) {
                    for base in &body.bases {
                        let dependent = base.strip_prefix(DEPENDENT);
                        if !on_this
                            && (dependent.is_some() || base.starts_with("typename::"))
                        {
                            continue;
                        }
                        let path = named_scopes(dependent.unwrap_or(base));
                        let from = scope_of(&class).unwrap_or("");
                        match self.class(&path, from) {
                            Some(p) => next.push(p),
                            None => return Held::Other,
                        }
                    }
                }
            }
            if found != Held::Nothing || next.is_empty() {
                return found;
            }
            frontier = next;
        }
        Held::Other
    }

    /// The bodies of `class` the file `fi` may mean: its own, else all.
    fn seen_bodies(&self, fi: usize, class: &str) -> Vec<(usize, &'a MemberScope)> {
        let all = self.bodies.get(class).map_or(&[][..], Vec::as_slice);
        let own: Vec<_> = all.iter().filter(|(i, _)| *i == fi).copied().collect();
        if own.is_empty() { all.to_vec() } else { own }
    }

    fn own(&self, fi: usize, class: &str, name: &str) -> Held {
        let last = last_segment(class);
        if self.methods.contains(&(last.to_string(), name)) {
            return Held::Other;
        }
        let mut bodies = self
            .seen_bodies(fi, class)
            .into_iter()
            .map(|(_, b)| b.values.iter().any(|v| v.name == name));
        let first = bodies.next().unwrap_or(false);
        match (first, bodies.all(|b| b == first)) {
            (true, true) => Held::Value,
            (false, true) => Held::Nothing,
            _ => Held::Other,
        }
    }
}
