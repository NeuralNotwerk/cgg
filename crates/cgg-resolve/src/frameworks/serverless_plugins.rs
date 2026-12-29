//! Serverless Framework CLI plugins (issue #19, `cgg_lang::serverless_plugins`).
//!
//! A plugin module a manifest selects (`Plugins.json`, a `serverless.yml`
//! `plugins:` list) is constructed by the plugin manager with `new
//! Plugin(serverless, options)`: its constructor is a `serverless-plugin`
//! lifecycle entry, routed by the manifest string. The manager then runs
//! the hooks the constructor put in `this.hooks` by lifecycle event: each
//! method a hook names (`this.m.bind(this)`, `this.m`) is linked from the
//! constructor as `Via::Dispatch("serverless-hook")` at `low`, keyed by
//! the hook. A module no manifest names gets no entry, and nothing roots a
//! constructor by its name alone, so test doubles and helper classes stay
//! as they are. Deployed Lambda handlers are `frameworks::deploy`'s.

use std::collections::BTreeMap;

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, TrustKind};
use cgg_core::graph::{CallEdge, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::angularjs::field;
use cgg_lang::serverless_plugins::HOOK_KIND;

/// Framework id of the entries.
pub const FRAMEWORK: &str = "serverless-plugin";

/// One manifest and the module paths it selects.
#[derive(Clone, Debug, Default)]
pub struct Manifest {
    pub path: String,
    pub modules: Vec<String>,
}

fn js(lang: &str) -> bool {
    matches!(lang, "javascript" | "typescript")
}

/// Hook map refs by (file, class).
fn hooks(facts: &[FileFacts]) -> BTreeMap<(FileId, &str), Vec<&cgg_core::ViewRef>> {
    let mut out: BTreeMap<(FileId, &str), Vec<&cgg_core::ViewRef>> = BTreeMap::new();
    for f in facts.iter().filter(|f| js(&f.language)) {
        for v in f.view_refs.iter().filter(|v| v.kind == HOOK_KIND) {
            if let Some(class) = field(&v.detail, "class") {
                out.entry((f.file, class)).or_default().push(v);
            }
        }
    }
    out
}

/// A file's JS/TS callables by the last two segments of their qualified
/// name (`Class.member`).
struct Members(BTreeMap<(FileId, String), Vec<CallableId>>);

impl Members {
    fn build(graph: &Graph) -> Self {
        let mut m: BTreeMap<(FileId, String), Vec<CallableId>> = BTreeMap::new();
        for (id, c) in graph.callables.iter().filter(|(_, c)| js(&c.language)) {
            let mut segs = c.qualified_name.rsplit('.');
            if let (Some(name), Some(owner)) = (segs.next(), segs.next()) {
                m.entry((c.file, format!("{owner}.{name}")))
                    .or_default()
                    .push(*id);
            }
        }
        Members(m)
    }

    /// The one `class.name` of `file`.
    fn get(&self, file: FileId, class: &str, name: &str) -> Option<CallableId> {
        match self.0.get(&(file, format!("{class}.{name}")))?.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }
}

/// The constructor of each hook-map class to each method its hooks name.
pub fn hook_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let hooks = hooks(facts);
    if hooks.is_empty() {
        return Vec::new();
    }
    let members = Members::build(graph);
    let resolver = ResolverId::new("serverless-hook");
    let mut out = Vec::new();
    for ((file, class), refs) in hooks {
        let Some(ctor) = members.get(file, class, "constructor") else {
            continue;
        };
        for v in refs {
            let Some(dst) = members.get(file, class, &v.name) else {
                continue;
            };
            if dst == ctor {
                continue;
            }
            out.push(CallEdge {
                src: ctor,
                dst,
                site_line: v.site_line,
                site_byte: v.site_byte,
                confidence: Confidence::Low,
                via: Via::Dispatch("serverless-hook".into()),
                resolver: resolver.clone(),
                weight: 1,
                uncertain: None,
                removed: false,
            });
        }
    }
    out
}

/// A `serverless-plugin` entry on the plugin constructor of every module
/// a manifest selects: the module's class that writes a hook map, else
/// its only class with a constructor. A plugin with no constructor of its
/// own enters its hook methods instead.
pub fn entries(
    graph: &Graph,
    facts: &[FileFacts],
    manifests: &[Manifest],
) -> Vec<FrameworkEntry> {
    if manifests.is_empty() {
        return Vec::new();
    }
    let by_path: BTreeMap<String, FileId> = graph
        .files
        .iter()
        .map(|(id, f)| (f.path.to_string_lossy().replace('\\', "/"), *id))
        .collect();
    let hooks = hooks(facts);
    let members = Members::build(graph);
    let mut out = Vec::new();
    for m in manifests {
        for module in &m.modules {
            let tries = [
                module.clone(),
                format!("{module}.js"),
                format!("{module}.ts"),
                format!("{module}/index.js"),
                format!("{module}/index.ts"),
            ];
            let Some(&file) = tries.iter().find_map(|p| by_path.get(p)) else {
                continue;
            };
            let classes: Vec<&str> = hooks
                .keys()
                .filter(|(f, _)| *f == file)
                .map(|(_, c)| *c)
                .collect();
            let mut targets: Vec<CallableId> = Vec::new();
            if classes.is_empty() {
                let ctors: Vec<CallableId> = graph
                    .callables
                    .iter()
                    .filter(|(_, c)| c.file == file && c.simple_name == "constructor")
                    .map(|(id, _)| *id)
                    .collect();
                if let [one] = ctors.as_slice() {
                    targets.push(*one);
                }
            } else {
                for class in classes {
                    if let Some(c) = members.get(file, class, "constructor") {
                        targets.push(c);
                    } else {
                        targets.extend(
                            hooks[&(file, class)]
                                .iter()
                                .filter_map(|v| members.get(file, class, &v.name)),
                        );
                    }
                }
            }
            let route = m
                .path
                .rsplit('/')
                .next()
                .map(|n| format!("{n}:{}", module.rsplit('/').next().unwrap_or(module)))
                .unwrap_or_default();
            for target in targets {
                let Some(c) = graph.callables.get(&target) else {
                    continue;
                };
                out.push(FrameworkEntry {
                    framework: FRAMEWORK.to_string(),
                    kind: TrustKind::Lifecycle,
                    shape: EntryShape::StringTarget,
                    route: route.clone(),
                    target,
                    target_name: c.qualified_name.clone(),
                    evidence: format!("plugin module listed in {}", m.path),
                    file: c.file,
                    site_line: c.start_line,
                    node: true,
                });
            }
        }
    }
    out
}
