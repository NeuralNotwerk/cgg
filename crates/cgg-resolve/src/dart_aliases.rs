//! Dart: a class under another name.
//!
//! `typedef Al = A;` names the class `A`, so `Al(1)`, `Al.make()` and a
//! variable declared an `Al` are read as `A`'s. `class App = B with M;` is a
//! type of its own that lends `B`'s constructors: `App(1)` enters `B`.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path};

use cgg_core::elements::ElType;
use cgg_core::ids::FileId;
use cgg_core::{FileFacts, Graph, ImportRecord};

use crate::libscope::LibIndex;
use crate::member_types::{declared_types, last_segment};
use crate::renames::{rename_types, renamed_type};

/// Names followed one through another.
const MAX_STEPS: usize = 8;

/// One `typedef` or mixin application.
struct Other<'a> {
    file: FileId,
    target: &'a str,
    /// It is the class, not one derived from it.
    same: bool,
}

/// What a name leads to.
struct Class {
    name: String,
    /// The name is the class's, not one of a class derived from it.
    same: bool,
    /// Its file, where the one that writes the name does not see it.
    hidden_in: Option<FileId>,
}

/// What the names of one file mean.
#[derive(Default)]
struct Renames {
    classes: HashMap<String, String>,
    constructors: HashMap<String, String>,
    /// Classes the file does not see itself, by the path to their file.
    seen: Vec<(String, String)>,
}

/// Reads such names as the classes they stand for, where the tree declares
/// those.
pub(crate) fn settle(graph: &Graph, facts: &mut [FileFacts]) {
    let found = find(graph, facts);
    for (i, renames) in found {
        let f = &mut facts[i];
        // The name leads to a class whatever the file imports.
        for class in renames
            .classes
            .values()
            .chain(renames.constructors.values())
        {
            if let Err(at) = f.written_types.binary_search(class) {
                f.written_types.insert(at, class.clone());
            }
        }
        for (class, path) in renames.seen {
            for kind in ["import", "show"] {
                f.imports.push(ImportRecord {
                    scope: None,
                    kind: kind.into(),
                    path: path.clone(),
                    alias: if kind == "show" {
                        class.clone()
                    } else {
                        String::new()
                    },
                    site_line: 0,
                    site_byte: 0,
                });
            }
        }
        for r in &mut f.references {
            let to = renames.constructors.get(&r.name);
            let to = to.or_else(|| renames.classes.get(&r.name));
            let prefix = r.receiver_hint.is_empty()
                || r.receiver_hint.starts_with(|c: char| c.is_lowercase());
            if let Some(to) = to.filter(|_| prefix) {
                r.name.clone_from(to);
            }
        }
        if renames.classes.is_empty() {
            continue;
        }
        let read = |ty: &mut String| {
            if let Some(to) = renamed_type(&renames.classes, ty) {
                *ty = to;
            }
        };
        for t in &mut f.module_types {
            read(&mut t.type_name);
        }
        for v in &mut f.view_refs {
            if v.kind == cgg_lang::plugins::CLASS_BASES_KIND {
                let mut bases: Vec<String> =
                    v.detail.lines().map(str::to_string).collect();
                bases.iter_mut().for_each(read);
                v.detail = bases.join("\n");
            }
        }
        // A chain is found by its receiver's length.
        let hints: HashMap<(u32, u32), u32> = f
            .references
            .iter()
            .filter_map(|r| {
                let to = renamed_type(&renames.classes, &r.receiver_hint)?;
                let key = (r.site_byte, r.receiver_hint.len() as u32);
                Some((key, to.len() as u32))
            })
            .collect();
        for (site, len, chain) in &mut f.receiver_chains {
            if let Some(to) = hints.get(&(*site, *len)) {
                *len = *to;
            }
            read(chain);
        }
        rename_types(f, renames.classes);
    }
}

/// The path of `to` from the directory of `from`, as an import writes it.
fn relative(from: &Path, to: &Path) -> Option<String> {
    let dir: Vec<Component> = from.parent()?.components().collect();
    let to: Vec<Component> = to.components().collect();
    let shared = dir.iter().zip(&to).take_while(|(a, b)| a == b).count();
    let up = dir[shared..].iter().map(|_| Some(".."));
    let down = to[shared..].iter().map(|c| c.as_os_str().to_str());
    let parts: Option<Vec<&str>> = up.chain(down).collect();
    Some(parts?.join("/"))
}

fn find(graph: &Graph, facts: &[FileFacts]) -> Vec<(usize, Renames)> {
    let mut others: HashMap<&str, Vec<Other>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "dart") {
        let Some(e) = &f.elements else { continue };
        let aliases = e.aliases.iter().map(|(name, _, ty)| (name, ty, true));
        let applied = e.applications.iter().map(|(name, ty)| (name, ty, false));
        for (name, ty, same) in aliases.chain(applied) {
            if let ElType::Named(target, _) = ty {
                others.entry(name).or_default().push(Other {
                    file: f.file,
                    target,
                    same,
                });
            }
        }
    }
    if others.is_empty() {
        return Vec::new();
    }
    let mut classes: HashMap<&str, Vec<FileId>> = HashMap::new();
    for f in facts.iter().filter(|f| f.language == "dart") {
        for name in declared_types(f) {
            let files = classes.entry(name).or_default();
            if files.last() != Some(&f.file) {
                files.push(f.file);
            }
        }
    }
    let known: HashSet<&str> = others.keys().copied().collect();
    others.retain(|_, of| {
        of.iter().any(|o| {
            let target = last_segment(o.target);
            classes.contains_key(target) || known.contains(target)
        })
    });
    let used: Vec<(usize, HashSet<&str>)> = facts
        .iter()
        .enumerate()
        .filter(|(_, f)| f.language == "dart")
        .filter_map(|(i, f)| {
            let names = names(f).filter_map(|n| others.get_key_value(n));
            let used: HashSet<&str> = names.map(|(n, _)| *n).collect();
            (!used.is_empty()).then_some((i, used))
        })
        .collect();
    if used.is_empty() {
        return Vec::new();
    }
    let lib = LibIndex::of_types(graph, facts);
    let paths: HashMap<FileId, &Path> =
        facts.iter().map(|f| (f.file, f.path.as_path())).collect();
    let follow = |from: FileId, name: &str| -> Option<Class> {
        let (mut file, mut name) = (from, name);
        let mut same = true;
        for step in 0..MAX_STEPS {
            let of = others.get(last_segment(name));
            let files: Vec<FileId> = of.into_iter().flatten().map(|o| o.file).collect();
            let (prefix, bare) = match name.split_once('.') {
                Some((p, bare)) => (Some(p), bare),
                None => (None, name),
            };
            let seen = lib.dart_declaring(file, prefix, bare, &files);
            let declared = classes.get(bare).map_or(&[][..], Vec::as_slice);
            let Some(seen) = seen.filter(|s| !s.is_empty()) else {
                // The class itself; `from` may know another by its name.
                let own = lib.dart_declaring(file, prefix, bare, declared)?;
                let there = lib.dart_declaring(from, None, bare, declared);
                let hidden = there.is_none();
                let one = there.is_none_or(|t| t == own);
                return (step > 0 && one).then(|| Class {
                    name: bare.to_string(),
                    same,
                    hidden_in: own.first().copied().filter(|_| hidden),
                });
            };
            let [file_of] = seen[..] else { return None };
            let other = of?.iter().find(|o| o.file == file_of)?;
            same &= other.same;
            (file, name) = (file_of, other.target);
        }
        None
    };
    used.into_iter()
        .filter_map(|(i, names)| {
            let mut out = Renames::default();
            let mut names: Vec<&str> = names.into_iter().collect();
            names.sort_unstable();
            for name in names {
                let Some(class) = follow(facts[i].file, name) else {
                    continue;
                };
                if let Some(path) = class.hidden_in.and_then(|f| paths.get(&f))
                    && let Some(path) = relative(&facts[i].path, path)
                {
                    out.seen.push((class.name.clone(), path));
                }
                let to = if class.same {
                    &mut out.classes
                } else {
                    &mut out.constructors
                };
                to.insert(name.to_string(), class.name);
            }
            let any = !out.classes.is_empty() || !out.constructors.is_empty();
            any.then_some((i, out))
        })
        .collect()
}

/// The names `f` writes where a type may stand.
fn names(f: &FileFacts) -> impl Iterator<Item = &str> {
    fn head(ty: &str) -> &str {
        let end = ty.find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')));
        &ty[..end.unwrap_or(ty.len())]
    }
    let called = f.references.iter().map(|r| r.name.as_str());
    let on = f.references.iter().map(|r| r.receiver_hint.as_str());
    let typed = f.local_types.iter().map(|t| t.type_name.as_str());
    let typed = typed.chain(f.field_types.iter().map(|t| t.type_name.as_str()));
    let typed = typed.chain(f.module_types.iter().map(|t| t.type_name.as_str()));
    let signed = f.definitions.iter().flat_map(|d| {
        d.signature_hint
            .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
    });
    let bases = f
        .view_refs
        .iter()
        .filter(|v| v.kind == cgg_lang::plugins::CLASS_BASES_KIND);
    let bases = bases.flat_map(|v| v.detail.lines());
    called
        .chain(on.chain(typed).chain(bases).map(head))
        .chain(signed)
}
