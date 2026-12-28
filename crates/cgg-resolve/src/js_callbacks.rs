//! What a JS/TS call of a stored callback runs: `this.check()`, where the
//! constructor keeps its parameter (`this.check = check`) and the tree
//! builds the class with a function (`new Runner(doCheck)`).
//!
//! Every construction of the class counts, whichever object the call is on,
//! and a field can be written elsewhere: never better than `medium`.

use std::collections::{HashMap, HashSet};

use cgg_core::ids::{CallableId, FileId};
use cgg_core::{FileFacts, Graph, JsStoredParam};

use crate::class_scope::{BaseLinks, Placed};
use crate::modules::ModuleIndex;
use crate::ts_namespaces::FileView;

type Members = HashMap<(String, String, String), Vec<CallableId>>;

/// The functions each class was handed, by class key and field.
#[derive(Debug, Default)]
pub(crate) struct Callbacks {
    held: HashMap<String, HashMap<String, Vec<CallableId>>>,
}

fn js(f: &FileFacts) -> Option<&cgg_core::JsFacts> {
    f.js.as_deref()
        .filter(|_| matches!(f.language.as_str(), "javascript" | "typescript"))
}

/// The methods `name` of the class `key`.
fn own<'g>(
    graph: &'g Graph,
    links: &'g BaseLinks,
    members: &'g Members,
    language: &str,
    key: &'g str,
    name: &str,
) -> impl Iterator<Item = CallableId> + 'g {
    let stem = crate::class_scope::key_stem(key);
    members
        .get(&(language.to_string(), stem.to_string(), name.to_string()))
        .into_iter()
        .flatten()
        .copied()
        .filter(move |c| {
            graph
                .callables
                .get(c)
                .is_some_and(|n| links.def_key(n.file, n.start_byte) == Some(key))
        })
}

impl Callbacks {
    pub(crate) fn build(
        graph: &Graph,
        facts: &[FileFacts],
        links: &BaseLinks,
        members: &Members,
        modix: &ModuleIndex<'_>,
        cap: usize,
    ) -> Self {
        let mut stores: HashMap<&str, Vec<&JsStoredParam>> = HashMap::new();
        for f in facts {
            for p in js(f).into_iter().flat_map(|j| &j.stored_params) {
                if let Some(key) = links.def_key(f.file, p.method) {
                    stores.entry(key).or_default().push(p);
                }
            }
        }
        let mut out = Callbacks::default();
        if stores.is_empty() {
            return out;
        }
        let is_test =
            |f: FileId| graph.files.get(&f).is_some_and(|r| r.test_role.is_some());
        for (i, f) in facts.iter().enumerate() {
            let given = js(f).map_or(&[][..], |j| &j.handed);
            if given.is_empty() {
                continue;
            }
            let lang = f.language.as_str();
            let view = FileView::of(facts, i);
            let mut named: HashMap<&str, Vec<CallableId>> = HashMap::new();
            for h in given {
                let around = h.method.and_then(|m| links.def_key(f.file, m));
                let class = if h.class == "super" {
                    around.and_then(|k| {
                        links.nearest_settled(lang, k, |b| {
                            b != k
                                && own(graph, links, members, lang, b, "constructor")
                                    .next()
                                    .is_some()
                        })
                    })
                } else if view.hidden(&h.class, h.value_byte, true) {
                    None
                } else {
                    match links.place(lang, f.file, around, "", &h.class) {
                        Placed::Classes(mut keys) if keys.len() == 1 => {
                            let k = keys.remove(0);
                            let builds = |b: &str| {
                                own(graph, links, members, lang, b, "constructor")
                                    .next()
                                    .is_some()
                            };
                            if builds(&k) {
                                Some(k)
                            } else {
                                links.nearest_settled(lang, &k, builds)
                            }
                        }
                        _ => None,
                    }
                };
                let Some((class, slots)) = class
                    .and_then(|c| Some((stores.get(c.as_str())?, c)))
                    .map(|(s, c)| (c, s))
                else {
                    continue;
                };
                let mut slots = slots
                    .iter()
                    .filter(|s| s.index == h.index && s.key == h.key)
                    .peekable();
                if slots.peek().is_none() {
                    continue;
                }
                let found: Vec<CallableId> = if let Some(m) =
                    h.value.strip_prefix("this.")
                {
                    let Some(k) = around else { continue };
                    let at = |b: &str| own(graph, links, members, lang, b, m).collect();
                    let mine: Vec<CallableId> = at(k);
                    if mine.is_empty() {
                        links
                            .nearest_settled(lang, k, |b| {
                                own(graph, links, members, lang, b, m).next().is_some()
                            })
                            .map(|b| at(&b))
                            .unwrap_or_default()
                    } else {
                        mine
                    }
                } else if view.binding(&h.value, h.value_byte) == Ok(None) {
                    named
                        .entry(h.value.as_str())
                        .or_insert_with(|| modix.js_function_named(f.file, &h.value))
                        .clone()
                } else {
                    Vec::new()
                };
                let [one] = found.as_slice() else { continue };
                for s in slots {
                    out.held
                        .entry(class.clone())
                        .or_default()
                        .entry(s.field.clone())
                        .or_default()
                        .push(*one);
                }
            }
        }
        let place = |c: &CallableId| {
            let n = &graph.callables[c];
            (is_test(n.file), n.file, n.start_byte)
        };
        for v in out.held.values_mut().flat_map(HashMap::values_mut) {
            v.sort_by_key(place);
            v.dedup();
            // Enough to see that it is over the cap.
            v.truncate(cap.saturating_add(2));
        }
        out
    }

    /// The functions a call of `receiver.name()` in `caller` may run, at
    /// most `cap`: a fake a test hands in only for a call in a test.
    pub(crate) fn reached(
        &self,
        graph: &Graph,
        links: &BaseLinks,
        caller: CallableId,
        receiver: &str,
        name: &str,
        cap: usize,
    ) -> Option<Vec<CallableId>> {
        if self.held.is_empty() {
            return None;
        }
        let n = graph.callables.get(&caller)?;
        let own = links.def_key(n.file, n.start_byte);
        let on = match receiver {
            "this" => own?.to_string(),
            _ => match links.place(&n.language, n.file, own, &n.qualified_name, receiver)
            {
                Placed::Classes(mut keys) if keys.len() == 1 => keys.remove(0),
                _ => return None,
            },
        };
        let has = |k: &str| self.held.get(k).is_some_and(|f| f.contains_key(name));
        let key = if has(&on) {
            on
        } else {
            links.nearest_settled(&n.language, &on, has)?
        };
        let is_test =
            |f: FileId| graph.files.get(&f).is_some_and(|r| r.test_role.is_some());
        let mut seen = HashSet::new();
        let found: Vec<CallableId> = self.held[&key][name]
            .iter()
            .copied()
            .filter(|c| *c != caller && seen.insert(*c))
            .filter(|c| {
                is_test(n.file)
                    || graph.callables.get(c).is_some_and(|d| !is_test(d.file))
            })
            .collect();
        (!found.is_empty() && found.len() <= cap).then_some(found)
    }
}
