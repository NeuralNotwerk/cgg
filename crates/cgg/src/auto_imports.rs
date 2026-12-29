//! The imports Nuxt and Nitro write for a project's own files.
//!
//! A handler under `server/` calls `useDb()` of `server/utils/db.ts` with
//! no import, because the build adds one; so does a composable or a plugin
//! that calls one of `composables/` or `utils/`. [`settle`] adds the same
//! import to the file's facts, and every later pass reads it as written.
//! Only beside a `nuxt.config` or `nitro.config`, only for a name the file
//! neither binds nor imports, and only when one scanned file exports it.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use cgg_core::{FileFacts, ImportRecord};
use regex::Regex;

static EXPORTED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^export\s+(?:(?:async\s+)?function\b\s*\*?\s*([\w$]+)|const\s+([\w$]+)\s*[:=])",
    )
    .unwrap()
});

/// One directory of a project whose exports are imported unasked.
struct Scanned {
    /// The directory, `/`-separated and ending in one.
    dir: String,
    /// Files below its own subdirectories count too.
    deep: bool,
    /// Where the callers are, but not under `except`.
    callers: String,
    except: Option<String>,
}

fn scanned_dirs(root: &str, config: &str) -> Vec<Scanned> {
    let at = |rest: &str| format!("{root}{rest}");
    let server = |base: &str| Scanned {
        dir: at(&format!("{base}utils/")),
        deep: true,
        callers: at(base),
        except: None,
    };
    if config == "nitro.config" {
        return vec![server(""), server("server/"), server("src/")];
    }
    let mut out = vec![server("server/")];
    for base in ["", "app/", "src/"] {
        for dir in ["composables/", "utils/"] {
            out.push(Scanned {
                dir: at(&format!("{base}{dir}")),
                deep: false,
                callers: at(base),
                except: Some(at("server/")),
            });
        }
    }
    out
}

/// Bundler plugins that add imports to a project's files.
const IMPORTING_PLUGINS: &[&str] = &["unplugin-auto-import", "unimport"];

/// Forgets which names the files of a project call without binding, where its
/// build may add an import of any of them.
fn forget_unbound(facts: &mut [&mut FileFacts]) {
    let is_config = |f: &FileFacts| {
        matches!(
            f.path.file_stem().and_then(|s| s.to_str()),
            Some("nuxt.config" | "nitro.config" | "wxt.config")
        ) || f.imports.iter().any(|i| {
            let package = i.path.split('/').next().unwrap_or("");
            IMPORTING_PLUGINS.contains(&package)
        })
    };
    let roots: Vec<String> = facts
        .iter()
        .filter(|f| f.js.is_some() && is_config(f))
        .map(|f| {
            let path = slashed(f);
            path.rsplit_once('/')
                .map_or(String::new(), |(d, _)| format!("{d}/"))
        })
        .collect();
    for f in facts.iter_mut() {
        if !roots.is_empty() && roots.iter().any(|r| slashed(f).starts_with(r)) {
            if let Some(js) = &mut f.js {
                js.unbound.clear();
                js.unbound_sites.clear();
            }
        }
    }
}

pub(crate) fn settle(facts: &mut [&mut FileFacts]) {
    let is_js =
        |f: &FileFacts| matches!(f.language.as_str(), "javascript" | "typescript");
    forget_unbound(facts);
    let mut dirs: Vec<Scanned> = Vec::new();
    for f in facts.iter().filter(|f| is_js(f)) {
        if let Some(config @ ("nuxt.config" | "nitro.config")) =
            f.path.file_stem().and_then(|s| s.to_str())
        {
            let path = slashed(f);
            let root = path.rsplit_once('/').map_or("", |(d, _)| d);
            let root = if root.is_empty() {
                String::new()
            } else {
                format!("{root}/")
            };
            dirs.extend(scanned_dirs(&root, config));
        }
    }
    if dirs.is_empty() {
        return;
    }
    let paths: Vec<String> = facts.iter().map(|f| slashed(f)).collect();
    let mut texts: HashMap<usize, HashSet<String>> = HashMap::new();
    let mut added: Vec<(usize, ImportRecord)> = Vec::new();
    for d in &dirs {
        // Each name with the one file exporting it.
        let mut by_name: HashMap<String, Option<usize>> = HashMap::new();
        for (i, f) in facts.iter().enumerate() {
            let Some(rest) = paths[i].strip_prefix(&d.dir) else {
                continue;
            };
            let index = rest
                .split_once('/')
                .is_some_and(|(_, r)| r.starts_with("index."));
            if !is_js(f)
                || !d.deep && rest.contains('/') && !index
                || cgg_core::testfile::classify_test_file(&f.path, &f.language).is_some()
            {
                continue;
            }
            let names = texts.entry(i).or_insert_with(|| {
                let text = std::fs::read_to_string(&f.path).unwrap_or_default();
                EXPORTED
                    .captures_iter(&text)
                    .filter_map(|c| c.get(1).or(c.get(2)))
                    .map(|m| m.as_str().to_string())
                    .filter(|n| f.definitions.iter().any(|d| d.qualified_name == *n))
                    .collect()
            });
            for n in names.iter() {
                by_name
                    .entry(n.clone())
                    .and_modify(|at| *at = None)
                    .or_insert(Some(i));
            }
        }
        if by_name.is_empty() {
            continue;
        }
        for (i, f) in facts.iter().enumerate() {
            if !is_js(f)
                || !paths[i].starts_with(&d.callers)
                || d.except.as_ref().is_some_and(|e| paths[i].starts_with(e))
            {
                continue;
            }
            let mut wanted: Vec<(&str, usize)> = f
                .references
                .iter()
                .filter(|r| {
                    r.receiver_hint.is_empty()
                        || r.receiver_hint == cgg_core::VALUE_REF_HINT
                            && r.receiver_module.is_none()
                })
                .filter_map(|r| {
                    let at = (*by_name.get(r.name.as_str())?)?;
                    (at != i).then_some((r.name.as_str(), at))
                })
                .collect();
            wanted.sort_unstable();
            wanted.dedup();
            for (name, at) in wanted {
                let bound = f.definitions.iter().any(|d| d.qualified_name == name)
                    || f.locals.iter().any(|l| l.name == name)
                    || f.imports.iter().any(|i| {
                        i.alias
                            .split(',')
                            .any(|a| a.rsplit(" as ").next().unwrap_or(a).trim() == name)
                    });
                let record = ImportRecord {
                    scope: None,
                    kind: "from-import".into(),
                    path: relative(&paths[i], &paths[at]),
                    alias: name.to_string(),
                    site_line: 1,
                    site_byte: 0,
                };
                if !bound && !added.iter().any(|(j, r)| *j == i && r.alias == name) {
                    added.push((i, record));
                }
            }
        }
    }
    for (i, r) in added {
        facts[i].imports.push(r);
    }
}

fn slashed(f: &FileFacts) -> String {
    f.path.to_string_lossy().replace('\\', "/")
}

/// `to`, without its extension, as a file at `from` imports it.
fn relative(from: &str, to: &str) -> String {
    let dir: Vec<&str> = from.split('/').collect();
    let dir = &dir[..dir.len() - 1];
    let target: Vec<&str> = to.split('/').collect();
    let shared = dir
        .iter()
        .zip(&target[..target.len() - 1])
        .take_while(|(a, b)| a == b)
        .count();
    let mut out = vec![".."; dir.len() - shared];
    if out.is_empty() {
        out.push(".");
    }
    out.extend(&target[shared..]);
    let path = out.join("/");
    match path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') => stem.to_string(),
        _ => path,
    }
}
