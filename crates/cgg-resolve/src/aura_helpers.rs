//! Calls of an Aura bundle's helper.
//!
//! A bundle `aura/<b>/` holds `<b>Controller.js`, `<b>Renderer.js` and
//! `<b>Helper.js`, each one object literal of functions. The framework
//! hands the helper to every controller function as its third argument and
//! to every renderer function as its second, so `helper.load()` there is
//! the function `load` of the bundle's own helper, and no other's of the
//! name. In the helper itself `helper` is by convention the same object.

use cgg_core::facts::{LocalBinding, NsCall};
use cgg_core::ids::FileId;
use cgg_core::{DefRecord, FileFacts, RefRecord};
use std::collections::HashMap;
use std::path::Path;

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
    if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    {
        return false;
    }
    let slot = match part {
        Part::Controller => 2,
        Part::Renderer => 1,
        Part::Helper => return name == "helper",
    };
    functions
        .iter()
        .find(|d| d.start_byte <= r.site_byte && r.site_byte < d.end_byte)
        .and_then(|d| parameters(f, d).get(slot).map(|p| p.name == name))
        .unwrap_or(false)
}

/// Settles the helper calls of every Aura bundle ([`FileFacts::ns_calls`]).
/// A function the helper does not hold is nothing the tree shows: another
/// component's helper may be extended.
pub fn settle(facts: &mut [FileFacts]) {
    let parts: Vec<(usize, Part)> = facts
        .iter()
        .enumerate()
        .filter(|(_, f)| f.language == "javascript")
        .filter_map(|(i, f)| Some((i, part_of(&f.path)?.1)))
        .collect();
    if parts.is_empty() {
        return;
    }
    /// Name → what it is defined as, and where.
    type Held = HashMap<String, (String, Vec<(FileId, u32)>)>;
    let mut helpers: HashMap<&Path, Held> = HashMap::new();
    for (i, part) in &parts {
        let f = &facts[*i];
        if let (Part::Helper, Some((dir, _))) = (part, part_of(&f.path)) {
            let mut held: Held = HashMap::new();
            for d in functions(f) {
                // A key written twice holds what it is given last.
                held.insert(
                    d.simple_name.clone(),
                    (d.qualified_name.clone(), vec![(f.file, d.start_byte)]),
                );
            }
            helpers.insert(dir, held);
        }
    }
    let mut found: Vec<(usize, usize, NsCall)> = Vec::new();
    for (i, part) in &parts {
        let f = &facts[*i];
        let held = part_of(&f.path).and_then(|(dir, _)| helpers.get(dir));
        let of_file = functions(f);
        for (ri, r) in f.references.iter().enumerate() {
            if r.value_ref || !on_helper(f, *part, &of_file, r) {
                continue;
            }
            let call = match held.and_then(|h| h.get(&r.name)) {
                Some((qn, defs)) => NsCall::new(qn.clone(), defs.clone()),
                None => {
                    NsCall::new(format!("{}.{}", r.receiver_hint, r.name), Vec::new())
                }
            };
            found.push((*i, ri, call));
        }
    }
    for (i, ri, call) in found {
        facts[i].ns_calls.insert(ri, call);
    }
}
