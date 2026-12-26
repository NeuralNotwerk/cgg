//! Calls of an Aura bundle's helper.
//!
//! A bundle `aura/<b>/` holds `<b>Controller.js`, `<b>Renderer.js` and
//! `<b>Helper.js`, each one object literal of functions. The framework
//! hands the helper to every controller function as its third argument and
//! to every renderer function as its second, so `helper.load()` there is
//! the function `load` of the bundle's own helper, and no other's of the
//! name. In the helper itself `helper` is by convention the same object, and
//! `this` is, with the locals that hold it ([`FileFacts::aura_self_calls`]).

use crate::frameworks::salesforce::MarkupDoc;
use cgg_core::facts::{LocalBinding, NsCall};
use cgg_core::ids::FileId;
use cgg_core::{DefRecord, FileFacts, RefRecord};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Controller,
    Renderer,
    Helper,
}

/// The bundle a script belongs to, by its directory, and which part it is.
fn part_of(path: &Path) -> Option<(&Path, Part)> {
    let dir = path.parent()?;
    let bundle = dir.file_name()?.to_str()?;
    if dir.parent()?.file_name()? != "aura" {
        return None;
    }
    let name = path.file_name()?.to_str()?;
    let part = [
        ("Controller.js", Part::Controller),
        ("Renderer.js", Part::Renderer),
        ("Helper.js", Part::Helper),
    ]
    .into_iter()
    .find(|(suffix, _)| {
        name.strip_suffix(suffix)
            .is_some_and(|b| b.eq_ignore_ascii_case(bundle))
    })?
    .1;
    Some((dir, part))
}

/// Whether the file is a bundle's helper, whose functions calls in the
/// bundle's other scripts reach.
pub(crate) fn is_helper(f: &FileFacts) -> bool {
    f.language == "javascript"
        && part_of(&f.path).is_some_and(|(_, part)| part == Part::Helper)
}

/// The functions the file's object holds: those in no other function.
fn functions(f: &FileFacts) -> Vec<&DefRecord> {
    f.definitions
        .iter()
        .filter(|d| {
            !f.definitions.iter().any(|o| {
                o.start_byte < d.start_byte && d.end_byte <= o.end_byte
                    || o.start_byte == d.start_byte && d.end_byte < o.end_byte
            })
        })
        .collect()
}

/// The parameters of the function `d`, in order.
fn parameters<'a>(f: &'a FileFacts, d: &DefRecord) -> Vec<&'a LocalBinding> {
    let within = |l: &&LocalBinding| {
        l.param && d.start_byte <= l.decl_byte && l.decl_byte < d.end_byte
    };
    // Its own are in scope to its end, a function's inside it are not.
    let end = f.locals.iter().filter(within).map(|l| l.end_byte).max();
    let mut own: Vec<&LocalBinding> = f
        .locals
        .iter()
        .filter(within)
        .filter(|l| Some(l.end_byte) == end)
        .collect();
    own.sort_by_key(|l| l.decl_byte);
    own
}

/// Whether the name the call is made on is the helper there.
fn on_helper(f: &FileFacts, part: Part, functions: &[&DefRecord], r: &RefRecord) -> bool {
    let name = r.receiver_hint.as_str();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    let bound = |l: &LocalBinding| {
        l.name == name && l.start_byte <= r.site_byte && r.site_byte < l.end_byte
    };
    let slot = match part {
        Part::Controller => Some(2),
        Part::Renderer => Some(1),
        Part::Helper => None,
    };
    let handed = slot.and_then(|slot| {
        functions
            .iter()
            .find(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
            .and_then(|d| parameters(f, d).get(slot).map(|p| p.name == name))
    });
    // `helper` in a function that takes none is no other object either.
    handed == Some(true)
        || name == "helper" && (part == Part::Helper || !f.locals.iter().any(bound))
}

/// Name → what it is defined as, and where.
type Held = HashMap<String, (String, (FileId, u32))>;

/// Settles the helper calls of every Aura bundle ([`FileFacts::ns_calls`]).
/// A function neither the helper nor that of a component it extends holds
/// is nothing the tree shows.
pub fn settle(facts: &mut [FileFacts], markup: &[MarkupDoc]) {
    let parts: Vec<(usize, Part)> = facts
        .iter()
        .enumerate()
        .filter(|(_, f)| f.language == "javascript")
        .filter_map(|(i, f)| Some((i, part_of(&f.path)?.1)))
        .collect();
    if parts.is_empty() {
        return;
    }
    let mut helpers: HashMap<PathBuf, Held> = HashMap::new();
    for (i, _) in parts.iter().filter(|(_, p)| *p == Part::Helper) {
        let f = &facts[*i];
        let Some(bundle) = bundle_of(&f.path) else {
            continue;
        };
        // A key written twice holds what it is given last.
        let held = functions(f)
            .into_iter()
            .map(|d| {
                let at = (f.file, d.start_byte);
                (d.simple_name.clone(), (d.qualified_name.clone(), at))
            })
            .collect();
        helpers.insert(bundle, held);
    }
    // The bundle a component's `extends="c:base"` names, beside its own.
    let extends: HashMap<PathBuf, PathBuf> = markup
        .iter()
        .filter_map(|d| {
            let base = d.markup.extends.as_deref()?;
            let own = bundle_of(Path::new(&d.path))?;
            let base = own.with_file_name(base.to_lowercase());
            Some((own, base))
        })
        .collect();
    let mut found: Vec<(usize, usize, NsCall)> = Vec::new();
    for (i, part) in &parts {
        let f = &facts[*i];
        let of_file = functions(f);
        let on_itself: HashSet<(u32, &str)> = f
            .aura_self_calls
            .iter()
            .map(|(at, name)| (*at, name.as_str()))
            .collect();
        for (ri, r) in f.references.iter().enumerate() {
            let itself = *part == Part::Helper
                && on_itself.contains(&(r.site_byte, r.name.as_str()));
            if r.value_ref || !itself && !on_helper(f, *part, &of_file, r) {
                continue;
            }
            let mut seen: Vec<PathBuf> = Vec::new();
            let mut at = bundle_of(&f.path);
            let mut held = None;
            while let Some(b) = at.take().filter(|b| !seen.contains(b)) {
                held = helpers.get(&b).and_then(|h| h.get(&r.name));
                if held.is_none() {
                    at = extends.get(&b).cloned();
                }
                seen.push(b);
            }
            // `this.f = function () {…}` in one of its functions.
            if itself
                && held.is_none()
                && f.definitions.iter().any(|d| d.simple_name == r.name)
            {
                continue;
            }
            found.push((
                *i,
                ri,
                match held {
                    Some((qn, at)) => NsCall::new(qn.clone(), vec![*at]),
                    None => {
                        let qn = format!("{}.{}", r.receiver_hint, r.name);
                        NsCall::new(qn, Vec::new())
                    }
                },
            ));
        }
    }
    for (i, ri, call) in found {
        facts[i].ns_calls.insert(ri, call);
    }
}

/// A bundle by its directory, the name in lower case: markup names a
/// component in any case.
fn bundle_of(file: &Path) -> Option<PathBuf> {
    let dir = file.parent()?;
    let name = dir.file_name()?.to_str()?;
    Some(dir.with_file_name(name.to_lowercase()))
}
