//! JS/TS: a call of a name one class has both as a static and as an instance
//! method (`static b() {} b() {}`).
//!
//! Both are `S.b` by name. `this` in a static method is the class, in any
//! other the instance; `S.b()` calls the static one. The method is that of
//! the class around the call, or of its nearest settled base that has one of
//! the kind.

use std::collections::{HashMap, HashSet};

use cgg_core::{DefRecord, DefVariant, FileFacts, NsCall};
use rayon::prelude::*;

use crate::class_scope::{BaseLinks, Placed};
use crate::spans::SpanIndex;

fn is_js(f: &FileFacts) -> bool {
    matches!(f.language.as_str(), "javascript" | "typescript")
}

/// Whether `d` is a static method; `None` for what is no method.
fn is_static(d: &DefRecord) -> Option<bool> {
    match d.variant {
        DefVariant::StaticMethod => Some(true),
        DefVariant::InherentMethod => Some(false),
        _ => None,
    }
}

/// The methods some class of a file has in both kinds.
pub(crate) fn declared_twice(facts: &[FileFacts]) -> HashSet<String> {
    let mut out = HashSet::new();
    for f in facts.iter().filter(|f| is_js(f)) {
        let of = |wanted: bool| {
            let defs = f.definitions.iter();
            defs.filter(move |d| is_static(d) == Some(wanted))
        };
        let statics: HashSet<&str> =
            of(true).map(|d| d.qualified_name.as_str()).collect();
        if !statics.is_empty() {
            let both = of(false).filter(|d| statics.contains(&*d.qualified_name));
            out.extend(both.map(|d| d.simple_name.clone()));
        }
    }
    out
}

/// By file, the calls of a method named in `twice` and what each reaches.
pub(crate) fn calls(
    facts: &[FileFacts],
    links: &BaseLinks,
    twice: &HashSet<String>,
) -> Vec<Vec<(usize, NsCall)>> {
    if twice.is_empty() {
        return vec![Vec::new(); facts.len()];
    }
    // (language, class, method, static) -> the declarations.
    type Methods<'a> =
        HashMap<(&'a str, &'a str, &'a str, bool), Vec<(&'a FileFacts, &'a DefRecord)>>;
    let mut methods = Methods::new();
    for f in facts.iter().filter(|f| is_js(f)) {
        for d in f
            .definitions
            .iter()
            .filter(|d| twice.contains(&d.simple_name))
        {
            if let Some(kind) = is_static(d)
                && let Some(key) = links.def_key(f.file, d.start_byte)
            {
                let at = (f.language.as_str(), key, d.simple_name.as_str(), kind);
                methods.entry(at).or_default().push((f, d));
            }
        }
    }
    let of_file = |f: &FileFacts| {
        let mut out = Vec::new();
        if !is_js(f) {
            return out;
        }
        let mut spans = None;
        let values: HashSet<(u32, &str)> = f
            .written_receivers
            .iter()
            .filter(|(_, name, _)| twice.contains(name))
            .map(|(at, name, _)| (*at, name.as_str()))
            .collect();
        for (ri, r) in f.references.iter().enumerate() {
            let on = r.receiver_hint.as_str();
            if on.is_empty()
                || !twice.contains(&r.name)
                || r.property_read
                || f.ns_calls.contains_key(&ri)
            {
                continue;
            }
            // A value of the class, not the class itself.
            let typed = r.typed_receiver
                || r.retyped_receiver
                || values.contains(&(r.site_byte, r.name.as_str()));
            let lang = f.language.as_str();
            let (key, kind) = if matches!(on, "this" | "super") {
                let spans = spans.get_or_insert_with(|| SpanIndex::build(&f.definitions));
                let Some(d) = spans.enclosing(&f.definitions, r.site_byte) else {
                    continue;
                };
                let d = &f.definitions[d];
                let kind = match d.variant {
                    DefVariant::StaticMethod => true,
                    DefVariant::InherentMethod | DefVariant::Constructor => false,
                    _ => continue,
                };
                match links.def_key(f.file, d.start_byte) {
                    Some(key) => (key.to_string(), kind),
                    None => continue,
                }
            } else if r.weak_receiver_type {
                continue;
            } else {
                match links.place(lang, f.file, None, "", on) {
                    Placed::Classes(mut keys) if keys.len() == 1 => {
                        (keys.remove(0), !typed)
                    }
                    _ => continue,
                }
            };
            let has = |k: &str| methods.contains_key(&(lang, k, r.name.as_str(), kind));
            let own = on != "super" && has(&key);
            let Some(key) = (if own {
                Some(key)
            } else {
                links.nearest_settled(lang, &key, has)
            }) else {
                continue;
            };
            let found = methods.get(&(lang, key.as_str(), r.name.as_str(), kind));
            if let Some([(of, d)]) = found.map(Vec::as_slice) {
                let defs = vec![(of.file, d.start_byte)];
                out.push((ri, NsCall::new(d.qualified_name.clone(), defs)));
            }
        }
        out
    };
    facts.par_iter().map(of_file).collect()
}
