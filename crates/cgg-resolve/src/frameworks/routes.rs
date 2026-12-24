//! Rails, Phoenix and Plug routes as entries of the actions they serve.
//!
//! `cgg_lang` reads each router file into [`cgg_lang::ROUTE_KIND`]
//! records: method, path, controller and action, with `resources`,
//! `namespace` and `scope` expanded. Here the controller is looked up:
//! the class (or module) of that full name, else the one whose name ends
//! with it (an engine's controllers, a scope a macro opens), and in it,
//! or in an in-tree class it derives, the action. An action no class
//! defines (a template alone, a gem's controller) enters nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallableNode, Graph};
use cgg_core::ids::{CallableId, FileId};
use cgg_lang::angularjs::field;

use super::trpc::shared_dirs;

/// Deepest superclass chain followed for an inherited action.
const MAX_DEPTH: usize = 8;

/// The classes (Ruby) or modules (Elixir) of one language by name.
#[derive(Default)]
struct Owners<'g> {
    /// Normalized full name -> (members, bases as written).
    by_name: BTreeMap<String, Owner<'g>>,
    /// Last segment -> full names.
    by_last: HashMap<String, BTreeSet<String>>,
}

#[derive(Default)]
struct Owner<'g> {
    members: Vec<&'g CallableNode>,
    bases: Vec<String>,
}

/// `Admin::ApiKeysController` and `admin/api_keys` + `controller` compare
/// equal: Zeitwerk's acronyms (`API::`) are configuration cgg cannot see.
fn ruby_key(name: &str) -> String {
    name.replace("::", "/").replace('_', "").to_lowercase()
}

fn elixir_key(name: &str) -> String {
    name.replace("::", ".")
}

fn last(key: &str) -> &str {
    key.rsplit(['/', '.']).next().unwrap_or(key)
}

impl<'g> Owners<'g> {
    fn build(graph: &'g Graph, facts: &[FileFacts], language: &str) -> Self {
        let mut out = Self::default();
        let key = if language == "ruby" {
            ruby_key
        } else {
            elixir_key
        };
        for n in graph.callables.values() {
            if n.language != language || n.synthetic {
                continue;
            }
            let Some((owner, _)) = n.qualified_name.rsplit_once("::") else {
                continue;
            };
            let k = key(owner);
            out.by_last
                .entry(last(&k).to_string())
                .or_default()
                .insert(k.clone());
            out.by_name.entry(k).or_default().members.push(n);
        }
        if language == "ruby" {
            for f in facts.iter().filter(|f| f.language == language) {
                for d in f.definitions.iter().filter(|d| !d.base_types.is_empty()) {
                    if let Some((owner, _)) = d.qualified_name.rsplit_once("::")
                        && let Some(o) = out.by_name.get_mut(&key(owner))
                    {
                        for b in &d.base_types {
                            let b = key(b.trim_start_matches("::"));
                            if !o.bases.contains(&b) {
                                o.bases.push(b);
                            }
                        }
                    }
                }
                // A class defining no method serves what it inherits. It is
                // found by its full name only: a shorter one keeps naming
                // the class that has methods.
                for c in f.classes.iter().filter(|c| !c.base_types.is_empty()) {
                    let o = out.by_name.entry(key(&c.class_qn)).or_default();
                    if o.members.is_empty() {
                        for b in &c.base_types {
                            let b = key(b.trim_start_matches("::"));
                            if !o.bases.contains(&b) {
                                o.bases.push(b);
                            }
                        }
                    }
                }
            }
        }
        out
    }

    /// The name `written` refers to: itself, else the only one ending in it.
    fn find(&self, written: &str, sep: char) -> Option<&str> {
        if let Some((k, _)) = self.by_name.get_key_value(written) {
            return Some(k);
        }
        let mut hits = self
            .by_last
            .get(last(written))?
            .iter()
            .filter(|k| k.strip_suffix(written).is_some_and(|p| p.ends_with(sep)));
        let one = hits.next()?;
        hits.next().is_none().then_some(one.as_str())
    }

    /// The members of `owner`, or the nearest in-tree class or concern it
    /// derives, that `serves` admits.
    fn serving(
        &self,
        owner: &str,
        serves: &dyn Fn(&CallableNode) -> bool,
    ) -> Vec<&'g CallableNode> {
        let mut level = vec![owner.to_string()];
        let mut seen: HashSet<String> = level.iter().cloned().collect();
        for _ in 0..MAX_DEPTH {
            let mut next = Vec::new();
            for name in &level {
                let Some(o) = self.by_name.get(name) else {
                    continue;
                };
                let found: Vec<_> =
                    o.members.iter().copied().filter(|n| serves(n)).collect();
                if !found.is_empty() {
                    return found;
                }
                for b in &o.bases {
                    // Ruby reads a constant from the enclosing modules out.
                    let mut at = name.as_str();
                    let hit = loop {
                        let Some((outer, _)) = at.rsplit_once('/') else {
                            break self.by_name.contains_key(b).then(|| b.clone());
                        };
                        at = outer;
                        let full = format!("{outer}/{b}");
                        if self.by_name.contains_key(&full) {
                            break Some(full);
                        }
                    };
                    if let Some(h) = hit
                        && seen.insert(h.clone())
                    {
                        next.push(h);
                    }
                }
            }
            level = next;
        }
        Vec::new()
    }
}

/// Of members in several files, those in the app the router is in.
fn nearest<'g>(
    nodes: Vec<&'g CallableNode>,
    router: &str,
    paths: &HashMap<FileId, String>,
) -> Vec<&'g CallableNode> {
    let near =
        |n: &CallableNode| paths.get(&n.file).map_or(0, |p| shared_dirs(p, router));
    let best = nodes.iter().map(|n| near(n)).max().unwrap_or(0);
    nodes.into_iter().filter(|n| near(n) == best).collect()
}

/// An Elixir public function taking `arity` arguments.
fn takes(n: &CallableNode, name: &str, arity: u32) -> bool {
    n.simple_name == name
        && n.signature_hint
            .split_whitespace()
            .next()
            .is_some_and(|w| w == "def" || w == "defdelegate")
        && crate::intra_file::arity_admits(&n.signature_hint, name, arity)
}

/// Every Ruby class and module of the tree, with what it derives.
struct Ancestry(HashMap<String, Vec<String>>);

impl Ancestry {
    fn build(facts: &[FileFacts]) -> Self {
        let mut bases: HashMap<String, Vec<String>> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "ruby") {
            for v in &f.view_refs {
                if v.kind == cgg_lang::RUBY_MODULE_KIND {
                    bases.entry(ruby_key(&v.name)).or_default();
                }
            }
            for c in &f.classes {
                bases
                    .entry(ruby_key(&c.class_qn))
                    .or_default()
                    .extend(c.base_types.iter().map(|b| ruby_key(b)));
            }
        }
        Self(bases)
    }

    /// Whether all `owner` derives is in the tree or Rails' own. A class
    /// of a gem (`Devise::SessionsController`) may be routed by the gem.
    fn in_tree(&self, owner: &str) -> bool {
        let of_rails = |b: &str| {
            matches!(
                b.trim_start_matches('/'),
                "applicationcontroller"
                    | "actioncontroller/base"
                    | "actioncontroller/api"
            )
        };
        let mut work = vec![owner.to_string()];
        let mut seen: HashSet<String> = HashSet::new();
        while let Some(o) = work.pop() {
            if !seen.insert(o.clone()) {
                continue;
            }
            for b in self.0.get(&o).into_iter().flatten() {
                if of_rails(b) {
                    continue;
                }
                let mut at = o.as_str();
                let hit = loop {
                    let Some((outer, _)) = at.rsplit_once('/') else {
                        break self.0.contains_key(b).then(|| b.clone());
                    };
                    at = outer;
                    let full = format!("{outer}/{b}");
                    if self.0.contains_key(&full) {
                        break Some(full);
                    }
                };
                match hit {
                    Some(h) => work.push(h),
                    None => return false,
                }
            }
        }
        true
    }
}

/// The REST-named actions a base-typed entry holds that no route reaches,
/// in the Rails applications whose routes are known in full: nothing in a
/// routes file of the tree is computed ([`cgg_lang::ROUTE_UNREAD_KIND`]),
/// no other file draws routes, and the controller is its application's own
/// (`app/controllers/` beside a `config/routes.rb`) and derives nothing from
/// outside the tree but Rails' base (Devise and Doorkeeper draw the routes
/// of the controllers deriving theirs).
fn unrouted(
    entries: &[FrameworkEntry],
    routed: &[FrameworkEntry],
    graph: &Graph,
    facts: &[FileFacts],
    read: &HashMap<FileId, Vec<(u32, u32)>>,
    unfound: &HashSet<String>,
    ancestry: &Ancestry,
) -> Vec<CallableId> {
    let served: HashSet<CallableId> = routed.iter().map(|e| e.target).collect();
    let unserved: Vec<&CallableNode> = entries
        .iter()
        .filter(|e| {
            e.framework == "rails"
                && e.shape == EntryShape::BaseType
                && !served.contains(&e.target)
        })
        .filter_map(|e| graph.callables.get(&e.target))
        .collect();
    if unserved.is_empty() {
        return Vec::new();
    }
    let ruby = || facts.iter().filter(|f| f.language == "ruby");
    // The controllers something else may route to, by last name.
    let mut kept: HashSet<String> = HashSet::new();
    let controller = |s: &str| {
        let k = ruby_key(s);
        let k = last(&k);
        format!("{}controller", k.strip_suffix("controller").unwrap_or(k))
    };
    let mut macros: HashSet<&str> = HashSet::new();
    for v in ruby()
        .flat_map(|f| &f.view_refs)
        .filter(|v| v.kind == cgg_lang::ROUTE_UNREAD_KIND)
    {
        if v.name.is_empty() {
            return Vec::new();
        }
        if let Some(file) = v.name.strip_prefix("draw:") {
            let loaded = format!("config/routes/{file}.rb");
            if !ruby().any(|f| f.path_in_tree().replace('\\', "/").ends_with(&loaded)) {
                return Vec::new();
            }
            continue;
        }
        macros.insert(&v.name);
        kept.extend(v.detail.lines().map(controller));
    }
    let modules: HashSet<&str> = ruby()
        .flat_map(|f| &f.view_refs)
        .filter(|v| v.kind == cgg_lang::RUBY_MODULE_KIND)
        .map(|v| v.name.as_str())
        .collect();
    let mut routers: HashSet<String> = HashSet::new();
    for f in ruby() {
        // A macro the tree defines, in a module the mapper is extended
        // with or in the mapper itself, draws what its method does.
        if f.definitions.iter().any(|d| {
            macros.contains(d.simple_name.as_str())
                && d.qualified_name
                    .rsplit_once("::")
                    .is_none_or(|(o, _)| modules.contains(o) || o.ends_with("Mapper"))
        }) {
            return Vec::new();
        }
        let test = graph
            .files
            .get(&f.file)
            .is_some_and(|r| r.test_role.is_some());
        let router = read.contains_key(&f.file);
        // One that only loads others draws no route itself.
        let loads = f.view_refs.iter().any(|v| {
            v.kind == cgg_lang::ROUTE_UNREAD_KIND && v.name.starts_with("draw:")
        });
        if (router || loads)
            && let Some(app) = f
                .path_in_tree()
                .replace('\\', "/")
                .strip_suffix("config/routes.rb")
        {
            routers.insert(app.to_string());
        }
        for r in &f.references {
            match r.name.as_str() {
                "draw" | "append" | "prepend"
                    if !test && !router && r.receiver_hint.ends_with("routes") =>
                {
                    return Vec::new();
                }
                // `ErrorsController.action(:show)` is a Rack application.
                "action" if r.receiver_hint.ends_with("Controller") => {
                    kept.insert(controller(&r.receiver_hint));
                }
                _ => {}
            }
        }
    }
    unserved
        .into_iter()
        .filter(|n| {
            let Some((owner, _)) = n.qualified_name.rsplit_once("::") else {
                return false;
            };
            let owner = ruby_key(owner);
            let own_app = graph.files.get(&n.file).is_some_and(|f| {
                let p = f.path_in_tree().replace('\\', "/");
                p.split_once("app/controllers/")
                    .is_some_and(|(app, _)| routers.contains(app))
            });
            own_app
                && !kept.contains(last(&owner))
                && !unfound.iter().any(|k| {
                    owner
                        .strip_suffix(k.as_str())
                        .is_some_and(|p| p.is_empty() || p.ends_with('/'))
                })
                && ancestry.in_tree(&owner)
        })
        .map(|n| n.id)
        .collect()
}

/// The entries the tree's routers draw. `carries` says whether a file
/// holds a rule's evidence. The entries the general matchers read off the
/// same calls (`resources("/posts")`, an action bound by its bare name)
/// are dropped from `entries`: these state the same routes in full.
pub(super) fn extend(
    entries: &mut Vec<FrameworkEntry>,
    graph: &Graph,
    facts: &[FileFacts],
    carries: &dyn Fn(&str, &str, FileId) -> bool,
) {
    let mut owners: HashMap<&str, Owners<'_>> = HashMap::new();
    let mut paths: HashMap<FileId, String> = HashMap::new();
    let mut read: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
    let mut out: Vec<FrameworkEntry> = Vec::new();
    // Actions a `resources` leaves out by `only:` or `except:`.
    let mut left_out: HashSet<CallableId> = HashSet::new();
    // The controllers routes name that the tree has none or several of.
    let mut unfound: HashSet<String> = HashSet::new();
    // The lines whose routes name no one controller of the tree.
    let mut unsettled: HashMap<FileId, Vec<(u32, u32)>> = HashMap::new();
    let published = super::ruby_published(facts);
    for f in facts {
        for v in f
            .view_refs
            .iter()
            .filter(|v| v.kind == cgg_lang::ROUTE_KIND)
        {
            let get = |k: &str| field(&v.detail, k).unwrap_or("");
            let rule = get("rule");
            if !carries(rule, &f.language, f.file) {
                continue;
            }
            let span = (v.site_line, get("end").parse().unwrap_or(v.site_line));
            read.entry(f.file).or_default().push(span);
            if v.name.is_empty() {
                unsettled.entry(f.file).or_default().push(span);
                continue;
            }
            if paths.is_empty() {
                paths = facts
                    .iter()
                    .map(|f| (f.file, f.path_in_tree().replace('\\', "/")))
                    .collect();
            }
            let owners = owners
                .entry(f.language.as_str())
                .or_insert_with(|| Owners::build(graph, facts, &f.language));
            let action = get("action");
            let targets = if f.language == "ruby" {
                let controller = format!("{}controller", ruby_key(&v.name));
                let engine = ruby_key(get("engine"));
                let within = format!("{engine}/{controller}");
                let in_engine = !engine.is_empty()
                    && owners
                        .by_name
                        .get(&within)
                        .is_some_and(|o| !o.members.is_empty());
                let owner = if in_engine {
                    Some(within.as_str())
                } else {
                    owners.find(&controller, '/')
                };
                if owner.is_none() {
                    unfound.insert(controller.clone());
                    unsettled.entry(f.file).or_default().push(span);
                }
                // Rails serves an action by name, and only a public
                // instance method is one.
                owner.map_or_else(Vec::new, |o| {
                    owners.serving(o, &|n| {
                        n.simple_name == action && super::sent_publicly(n, &published)
                    })
                })
            } else {
                // A module nested beside the router is known by its last
                // name there: innermost enclosing module first. Any other
                // is written in full, so a longer name that ends the same
                // (`Phoenix.Router` for a test's own `Router`) must be of
                // this file.
                let here = |k: &str| {
                    owners
                        .by_name
                        .get(k)
                        .is_some_and(|o| o.members.iter().any(|n| n.file == f.file))
                };
                let mut at = get("within");
                let near = loop {
                    if at.is_empty() || owners.by_name.contains_key(&v.name) {
                        break None;
                    }
                    let full = format!("{at}.{}", v.name);
                    if let Some((k, _)) = owners.by_name.get_key_value(&full)
                        && here(k)
                    {
                        break Some(k.as_str());
                    }
                    at = at.rsplit_once('.').map_or("", |(outer, _)| outer);
                };
                near.or_else(|| {
                    owners
                        .find(&v.name, '.')
                        .filter(|k| *k == v.name || here(k))
                })
                .map_or_else(Vec::new, |o| {
                    let mut hit = Vec::new();
                    if !action.is_empty() {
                        hit = owners.serving(o, &|n| takes(n, action, 2));
                    }
                    // Any other target is a plug: `init/1` prepares its
                    // options and `call/2` serves the request.
                    if hit.is_empty() {
                        hit = owners
                            .serving(o, &|n| takes(n, "call", 2) || takes(n, "init", 1));
                    }
                    hit
                })
            };
            let targets = nearest(targets, &paths[&f.file], &paths);
            if get("verb").is_empty() {
                left_out.extend(targets.iter().map(|n| n.id));
                continue;
            }
            for n in targets {
                out.push(FrameworkEntry {
                    framework: rule.to_string(),
                    kind: TrustKind::Network,
                    shape: EntryShape::StringTarget,
                    route: format!("{}(\"{}\")", get("verb"), get("path")),
                    target: n.id,
                    target_name: n.qualified_name.clone(),
                    evidence: if action.is_empty() {
                        format!("routes to {}", v.name)
                    } else {
                        format!("routes to {}#{action}", v.name)
                    },
                    file: f.file,
                    site_line: v.site_line,
                    node: true,
                });
            }
        }
    }
    if read.is_empty() {
        return;
    }
    // One target of one (route, rule): a clause list repeats it.
    let mut seen: HashSet<(CallableId, String, u32)> = HashSet::new();
    out.retain(|e| seen.insert((e.target, e.route.clone(), e.site_line)));
    // The base-typed row enters every REST-named action; one no route
    // reaches is not served, where a `resources` leaves it out or the
    // whole of its application's routes is known.
    let ancestry = Ancestry::build(facts);
    left_out.extend(unrouted(
        entries, &out, graph, facts, &read, &unfound, &ancestry,
    ));
    for e in &out {
        left_out.remove(&e.target);
    }
    // `resources :posts` read by name alone enters every REST-named method
    // of `PostsController`, whatever its `only:` and `module:` say: it
    // stands for public methods only, where the route's controller was not
    // settled above or the one entered derives a gem's, which may route it.
    let within = |at: &HashMap<FileId, Vec<(u32, u32)>>, e: &FrameworkEntry| {
        at.get(&e.file).is_some_and(|spans| {
            spans
                .iter()
                .any(|(s, end)| (*s..=*end).contains(&e.site_line))
        })
    };
    entries.retain(|e| {
        if e.framework == "rails"
            && e.shape == EntryShape::BaseType
            && within(&read, e)
            && !graph.callables.get(&e.target).is_some_and(|n| {
                super::sent_publicly(n, &published)
                    && (within(&unsettled, e)
                        || n.qualified_name
                            .rsplit_once("::")
                            .is_some_and(|(o, _)| !ancestry.in_tree(&ruby_key(o))))
            })
        {
            return false;
        }
        !((e.framework == "rails" && left_out.contains(&e.target))
            || (matches!(e.framework.as_str(), "rails" | "phoenix" | "plug-router")
                && matches!(e.shape, EntryShape::StringTarget | EntryShape::Registrar)
                && within(&read, e)))
    });
    entries.extend(out);
}
