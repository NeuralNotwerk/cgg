//! Vuex actions and mutations called by name: `store.dispatch('user/login')`
//! and, in an action, `commit('SET_USER')`.
//!
//! The name is read as Vuex reads it. A store's modules are followed from
//! its options, through imports; a module with `namespaced: true` puts its
//! key before the names of its own actions and mutations and of the modules
//! in it. The context an action is passed speaks for the action's module:
//! `commit('SET')` is that module's `SET`, and with `{ root: true }` the
//! store's. What no path of keys leads to gets no edge, whatever shares its
//! name.
//!
//! `store` must be the store the file makes or imports. `this.$store` is
//! read as the tree's one store outside its tests, at `medium`.

use std::collections::HashMap;

use cgg_core::graph::{CallEdge, Confidence, Uncertainty, Via};
use cgg_core::{
    CallableId, FileFacts, FileId, JsMemberValue, ResolverId, VuexCall, VuexOn,
};

use crate::cross_file::{CrossFileOutput, enclosing_callable_id};
use crate::modules::ModuleIndex;

/// Modules nested deeper than this are not read.
const MAX_LEVELS: usize = 8;

/// An object literal: a file and the path in it.
type Object = (FileId, String);

/// A module in a store: what goes before its names, and its options.
struct Module {
    prefix: String,
    options: Object,
}

struct Stores<'a, 'f> {
    modix: &'a ModuleIndex<'f>,
    /// The modules of each store, its own options first.
    stores: Vec<Vec<Module>>,
    /// The file and the names of each store.
    bound: Vec<(FileId, &'f [String])>,
    /// The options whose `actions` are the literal at a file and byte.
    of_actions: HashMap<(FileId, u32), Vec<Object>>,
}

impl<'a, 'f> Stores<'a, 'f> {
    fn build(facts: &'f [FileFacts], modix: &'a ModuleIndex<'f>) -> Self {
        let mut s = Stores {
            modix,
            stores: Vec::new(),
            bound: Vec::new(),
            of_actions: HashMap::new(),
        };
        for f in facts {
            for (path, names) in f.vuex.iter().flat_map(|v| &v.stores) {
                let mut modules = Vec::new();
                s.modules(f, String::new(), (f.file, path.clone()), 0, &mut modules);
                s.stores.push(modules);
                s.bound.push((f.file, names));
            }
            for o in &f.js_objects {
                if o.members.iter().any(|m| m.name == "actions") {
                    let options = (f.file, o.path.clone());
                    if let Some(actions) = modix.js_object_under(&options, "actions")
                        && let Some(literal) = modix.js_object(&actions)
                    {
                        s.of_actions
                            .entry((actions.0, literal.start_byte))
                            .or_default()
                            .push(options);
                    }
                }
            }
        }
        s
    }

    fn modules(
        &self,
        store: &FileFacts,
        prefix: String,
        options: Object,
        level: usize,
        out: &mut Vec<Module>,
    ) {
        let mut inner: Vec<(String, Object)> = Vec::new();
        if let Some(modules) = self.modix.js_object_under(&options, "modules") {
            for m in self
                .modix
                .js_object(&modules)
                .iter()
                .flat_map(|o| &o.members)
            {
                let held = self.modix.js_object_under(&modules, &m.name);
                inner.extend(held.map(|o| (m.name.clone(), o)));
            }
        } else if level == 0 {
            inner = self.modules_of_dir(store, &options);
        }
        out.push(Module {
            prefix: prefix.clone(),
            options,
        });
        if level >= MAX_LEVELS {
            return;
        }
        for (key, options) in inner {
            // A spread may bring `namespaced`.
            let Some(o) = self.modix.js_object(&options) else {
                continue;
            };
            let prefix = match o.members.iter().find(|m| m.name == "namespaced") {
                Some(m) if m.doubtful => continue,
                Some(m) if m.value == JsMemberValue::True => format!("{prefix}{key}/"),
                Some(_) => prefix.clone(),
                None if o.spreads.is_empty() => prefix.clone(),
                None => continue,
            };
            self.modules(store, prefix, options, level + 1, out);
        }
    }

    /// `modules` holding what `require.context` found.
    fn modules_of_dir(
        &self,
        store: &FileFacts,
        options: &Object,
    ) -> Vec<(String, Object)> {
        let named = self
            .modix
            .js_object(options)
            .and_then(|o| o.members.iter().find(|m| m.name == "modules"));
        let Some(JsMemberValue::Name(name)) = named.map(|m| &m.value) else {
            return Vec::new();
        };
        let dirs = store.vuex.iter().flat_map(|v| &v.module_dirs);
        let Some((_, dir)) = dirs.into_iter().find(|(n, _)| n == name) else {
            return Vec::new();
        };
        self.modix
            .js_files_below(store.file, dir)
            .into_iter()
            .filter_map(|(key, file)| {
                Some((key, self.modix.js_exported_object(file, "default", 0)?))
            })
            .collect()
    }

    /// The handler `name` of the module with these options.
    fn own(&self, options: &Object, commit: bool, name: &str) -> Vec<CallableId> {
        let kind = if commit { "mutations" } else { "actions" };
        let Some(held) = self.modix.js_object_under(options, kind) else {
            return Vec::new();
        };
        let found = self.modix.js_function_under(&held, name);
        if !found.is_empty() {
            return found;
        }
        // `logout: { root: true, handler() {…} }`.
        match self.modix.js_object_under(&held, name) {
            Some(o) if !commit => self.modix.js_function_under(&o, "handler"),
            _ => Vec::new(),
        }
    }

    /// What the store calls by the full `name`.
    fn in_store(&self, store: usize, commit: bool, name: &str) -> Vec<CallableId> {
        self.stores[store]
            .iter()
            .filter_map(|m| Some((m, name.strip_prefix(m.prefix.as_str())?)))
            .flat_map(|(m, rest)| self.own(&m.options, commit, rest))
            .collect()
    }

    /// The store the name `local` stands for in `file`.
    fn named(&self, file: FileId, local: &str) -> Option<usize> {
        let here = |file: FileId, name: &str| {
            self.bound
                .iter()
                .position(|(f, names)| *f == file && names.iter().any(|n| n == name))
        };
        if let Some(s) = here(file, local) {
            return Some(s);
        }
        let (files, export) = self.modix.js_import_of(file, local)?;
        let [from] = files.as_slice() else {
            return None;
        };
        let export = export.as_deref().unwrap_or("default");
        here(*from, export)
            .or_else(|| (export == "default").then(|| here(*from, "")).flatten())
            .or_else(|| {
                self.modix
                    .js_export_hops(*from, export)
                    .into_iter()
                    .find_map(|h| match h {
                        crate::modules::JsExportHop::Local(l) => here(*from, &l),
                        crate::modules::JsExportHop::From(..) => None,
                    })
            })
    }

    fn resolve(
        &self,
        file: FileId,
        call: &VuexCall,
        only: Option<usize>,
    ) -> (Vec<CallableId>, bool) {
        let mut found: Vec<CallableId> = Vec::new();
        let mut certain = true;
        match &call.on {
            VuexOn::Context(at) => {
                let modules = self.of_actions.get(&(file, *at));
                for options in modules.into_iter().flatten() {
                    let own = match call.root {
                        true => Vec::new(),
                        false => self.own(options, call.commit, &call.name),
                    };
                    if !own.is_empty() {
                        found.extend(own);
                        continue;
                    }
                    for (s, modules) in self.stores.iter().enumerate() {
                        for m in modules.iter().filter(|m| m.options == *options) {
                            let full = match call.root {
                                true => call.name.clone(),
                                false => format!("{}{}", m.prefix, call.name),
                            };
                            found.extend(self.in_store(s, call.commit, &full));
                        }
                    }
                }
            }
            VuexOn::Store(written) => {
                let store = match written.as_str() {
                    "this.$store" | "$store" => {
                        certain = false;
                        only
                    }
                    name => self.named(file, name),
                };
                if let Some(s) = store {
                    found = self.in_store(s, call.commit, &call.name);
                }
            }
        }
        found.sort();
        found.dedup();
        (found, certain)
    }
}

/// Adds the edges of the calls that name an action or a mutation.
pub(crate) fn link(
    facts: &[FileFacts],
    modix: &ModuleIndex<'_>,
    by_span: &HashMap<(FileId, u32, u32), CallableId>,
    out: &mut CrossFileOutput,
) {
    let calls = |f: &FileFacts| f.vuex.as_ref().is_some_and(|v| !v.calls.is_empty());
    if !facts.iter().any(calls) {
        return;
    }
    let stores = Stores::build(facts, modix);
    if stores.stores.is_empty() && stores.of_actions.is_empty() {
        return;
    }
    let tests: Vec<bool> = stores
        .bound
        .iter()
        .map(|(file, _)| {
            facts.iter().any(|f| {
                f.file == *file
                    && cgg_core::classify_test_file(&f.path, &f.language).is_some()
            })
        })
        .collect();
    let mut shipped = (0..tests.len()).filter(|&s| !tests[s]);
    let only = match (shipped.next(), shipped.next()) {
        (Some(s), None) => Some(s),
        _ => None,
    };
    for f in facts {
        for call in f.vuex.iter().flat_map(|v| &v.calls) {
            if let VuexOn::Store(s) = &call.on
                && s.split('.').next().is_some_and(|head| {
                    f.ts_hiding.iter().any(|h| {
                        h.name == head
                            && h.start_byte <= call.site_byte
                            && call.site_byte < h.end_byte
                    })
                })
            {
                continue;
            }
            let (targets, certain) = stores.resolve(f.file, call, only);
            if targets.is_empty() {
                continue;
            }
            let (confidence, uncertain) = match (certain, targets.len()) {
                (true, 1) => (Confidence::High, None),
                (true, _) => (Confidence::Medium, Some(Uncertainty::Candidates)),
                (false, _) => (Confidence::Medium, Some(Uncertainty::GuessedType)),
            };
            let Some(src) = enclosing_callable_id(by_span, f, call.site_byte) else {
                out.top_level.push(crate::factories::TopLevelBinding {
                    file: f.file,
                    site_byte: call.site_byte,
                    site_line: call.site_line,
                    name: call.name.clone(),
                    targets,
                    confidence,
                    bound: true,
                    exclusive: true,
                });
                continue;
            };
            out.edges.extend(targets.into_iter().map(|dst| CallEdge {
                src,
                dst,
                site_line: call.site_line,
                site_byte: call.site_byte,
                confidence,
                via: Via::Direct,
                resolver: ResolverId::new("cross-file:vuex"),
                weight: 1,
                uncertain,
                removed: false,
            }));
        }
    }
}
