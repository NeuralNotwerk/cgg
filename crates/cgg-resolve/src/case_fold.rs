//! Case-insensitive names (Fortran, VHDL, CMake commands).
//!
//! `call FOO()` names `subroutine foo`. The resolver compares names by
//! equality in many places, so instead of folding each comparison the names
//! of these languages are folded to lower case while calls are being linked
//! ([`fold`]) and put back as written afterwards ([`CaseFold::restore`]):
//! the graph, the audit records and every later pass see the source's own
//! spelling. Ids are minted from the written names and do not change.

use std::borrow::Cow;
use std::collections::HashMap;

use cgg_core::audit::{AuditFileRecord, AuditUnresolvedCall};
use cgg_core::graph::Graph;
use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, STRING_REF_HINT, VALUE_REF_HINT};

use crate::factories::TopLevelBinding;

/// Languages whose callable names ignore case.
pub(crate) const CASE_INSENSITIVE_LANGS: &[&str] = &["fortran", "cmake", "vhdl"];

/// Of those, the ones whose module names ignore case too. A CMake
/// `include(x)` names a file.
const FOLDS_IMPORTS: &[&str] = &["fortran", "vhdl"];

fn folds(language: &str) -> bool {
    CASE_INSENSITIVE_LANGS.contains(&language)
}

/// `name` as the language compares it.
pub fn key<'a>(language: &str, name: &'a str) -> Cow<'a, str> {
    if folds(language) && name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

/// Fold `s` in place; what it was, when that changed it.
fn fold_in_place(s: &mut String) -> Option<String> {
    s.bytes().any(|b| b.is_ascii_uppercase()).then(|| {
        let lower = s.to_ascii_lowercase();
        std::mem::replace(s, lower)
    })
}

/// A site: its file and byte, and the folded name and receiver there.
type SiteKey = (FileId, u32, String, String);

/// The names [`fold`] changed, as written.
#[derive(Debug, Default)]
pub struct CaseFold {
    /// Simple and qualified name.
    callables: Vec<(CallableId, String, String)>,
    /// Per file (its index in the facts) and definition index.
    definitions: Vec<(usize, usize, String, String)>,
    /// Path and alias per import.
    imports: Vec<(usize, usize, String, String)>,
    /// Path and names per import list.
    import_lists: Vec<(usize, usize, String, Vec<String>)>,
    /// Name and receiver per call site.
    sites: HashMap<SiteKey, (String, String)>,
}

/// Fold the names of the case-insensitive languages in `graph` and
/// `all_facts`. Free when the run holds none of them.
pub fn fold(graph: &mut Graph, all_facts: &mut [FileFacts]) -> CaseFold {
    let mut out = CaseFold::default();
    if !all_facts.iter().any(|f| folds(&f.language)) {
        return out;
    }
    for (id, c) in graph.callables.iter_mut() {
        if !folds(&c.language) || c.synthetic {
            continue;
        }
        let (s, q) = (c.simple_name.clone(), c.qualified_name.clone());
        let a = fold_in_place(&mut c.simple_name);
        let b = fold_in_place(&mut c.qualified_name);
        if a.is_some() || b.is_some() {
            out.callables.push((*id, s, q));
        }
    }
    for (fi, f) in all_facts.iter_mut().enumerate() {
        if !folds(&f.language) {
            continue;
        }
        for (i, d) in f.definitions.iter_mut().enumerate() {
            let (s, q) = (d.simple_name.clone(), d.qualified_name.clone());
            let a = fold_in_place(&mut d.simple_name);
            let b = fold_in_place(&mut d.qualified_name);
            if a.is_some() || b.is_some() {
                out.definitions.push((fi, i, s, q));
            }
        }
        for r in &mut f.references {
            // The text of a string argument is no name.
            if r.receiver_hint == STRING_REF_HINT {
                continue;
            }
            let (n, h) = (r.name.clone(), r.receiver_hint.clone());
            let a = fold_in_place(&mut r.name);
            let b = if r.receiver_hint == VALUE_REF_HINT {
                None
            } else {
                fold_in_place(&mut r.receiver_hint)
            };
            if a.is_some() || b.is_some() {
                out.sites.insert(
                    (f.file, r.site_byte, r.name.clone(), r.receiver_hint.clone()),
                    (n, h),
                );
            }
        }
        if !FOLDS_IMPORTS.contains(&f.language.as_str()) {
            continue;
        }
        for (i, imp) in f.imports.iter_mut().enumerate() {
            let (p, al) = (imp.path.clone(), imp.alias.clone());
            let a = fold_in_place(&mut imp.path);
            let b = fold_in_place(&mut imp.alias);
            if a.is_some() || b.is_some() {
                out.imports.push((fi, i, p, al));
            }
        }
        for (i, l) in f.import_lists.iter_mut().enumerate() {
            let (p, names) = (l.path.clone(), l.names.clone());
            let mut changed = fold_in_place(&mut l.path).is_some();
            for n in &mut l.names {
                changed |= fold_in_place(n).is_some();
            }
            if changed {
                out.import_lists.push((fi, i, p, names));
            }
        }
    }
    out
}

impl CaseFold {
    /// Put every name back as written, in the graph, the facts and the
    /// records linking left behind. Definitions, imports and import lists
    /// keep their indices through linking; call sites are found by what
    /// they are, since value references may have been dropped.
    pub fn restore(
        self,
        graph: &mut Graph,
        all_facts: &mut [FileFacts],
        records: &mut [AuditFileRecord],
        top_level: &mut [TopLevelBinding],
    ) {
        for (id, simple, qualified) in self.callables {
            if let Some(c) = graph.callables.get_mut(&id) {
                c.simple_name = simple;
                c.qualified_name = qualified;
            }
        }
        for (f, i, simple, qualified) in self.definitions {
            if let Some(d) = all_facts[f].definitions.get_mut(i) {
                d.simple_name = simple;
                d.qualified_name = qualified;
            }
        }
        for (f, i, path, alias) in self.imports {
            if let Some(imp) = all_facts[f].imports.get_mut(i) {
                imp.path = path;
                imp.alias = alias;
            }
        }
        for (f, i, path, names) in self.import_lists {
            if let Some(l) = all_facts[f].import_lists.get_mut(i) {
                l.path = path;
                l.names = names;
            }
        }
        if self.sites.is_empty() {
            return;
        }
        // The same site as a bound top-level call, which carries no receiver.
        let by_name: HashMap<(FileId, u32, &str), &str> = self
            .sites
            .iter()
            .map(|((f, b, n, _), (name, _))| ((*f, *b, n.as_str()), name.as_str()))
            .collect();
        for b in top_level {
            if let Some(n) = by_name.get(&(b.file, b.site_byte, b.name.as_str())) {
                b.name = (*n).to_string();
            }
        }
        let put = |u: &mut AuditUnresolvedCall| {
            let k = (
                u.file,
                u.site_byte,
                std::mem::take(&mut u.name),
                std::mem::take(&mut u.receiver_hint),
            );
            (u.name, u.receiver_hint) = match self.sites.get(&k) {
                Some(w) => w.clone(),
                None => (k.2, k.3),
            };
        };
        graph
            .unresolved
            .iter_mut()
            .chain(records.iter_mut().flat_map(|r| {
                r.unresolved_calls
                    .iter_mut()
                    .chain(r.stdlib_calls.iter_mut())
                    .chain(r.external_calls.iter_mut())
            }))
            .for_each(put);
        for f in all_facts.iter_mut().filter(|f| folds(&f.language)) {
            for r in &mut f.references {
                let k = (
                    f.file,
                    r.site_byte,
                    std::mem::take(&mut r.name),
                    std::mem::take(&mut r.receiver_hint),
                );
                (r.name, r.receiver_hint) = match self.sites.get(&k) {
                    Some(w) => w.clone(),
                    None => (k.2, k.3),
                };
            }
        }
    }
}
