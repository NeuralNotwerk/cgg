//! Classes imported under another name in Kotlin and Groovy (`import
//! a.b.Foo as Bar`): everywhere the file writes `Bar` as a type it means
//! the one class `a.b.Foo`, so the type is read as that path. Run on every
//! file before type propagation; a parameter's type, which is read from the
//! signature text, goes through [`renamed_type`] when it types a receiver.
//!
//! Renamed functions and members (`import a.b.f as g`) keep the name the
//! call writes: the cross-file import table maps it to `a.b.f`.

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, ImportRecord};

/// Languages whose imports rename a class this way and name classes by
/// their package path.
pub(crate) const RENAMING_LANGS: &[&str] = &["kotlin", "groovy"];

/// The name an import binds instead of its path's last segment.
pub(crate) fn import_rename(imp: &ImportRecord) -> Option<(&str, &str)> {
    let (path, alias) = (imp.path.trim(), imp.alias.trim());
    let last = path.rsplit('.').next().unwrap_or(path);
    (matches!(imp.kind.as_str(), "import" | "from-import")
        && !alias.is_empty()
        && !matches!(alias, "*" | "_")
        && last != "*"
        && alias != last)
        .then_some((alias, path))
}

/// `ty` with its first segment read through the file's renamed classes.
pub(crate) fn renamed_type(
    renames: &HashMap<String, String>,
    ty: &str,
) -> Option<String> {
    if renames.is_empty() {
        return None;
    }
    let end = ty
        .find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(ty.len());
    let path = renames.get(&ty[..end])?;
    Some(format!("{path}{}", &ty[end..]))
}

/// The in-tree classes each file imports under another name.
pub fn settle_renamed_classes(all_facts: &mut [FileFacts]) {
    let wanted: HashSet<String> = all_facts
        .iter()
        .filter(|f| RENAMING_LANGS.contains(&f.language.as_str()))
        .flat_map(|f| f.imports.iter().filter_map(import_rename))
        .map(|(_, path)| path.to_string())
        .collect();
    if wanted.is_empty() {
        return;
    }
    // Which of those paths the tree declares as a class: one with a
    // declaration record, or an owner of some callable.
    let mut classes: HashSet<String> = HashSet::new();
    for f in all_facts.iter() {
        if !matches!(f.language.as_str(), "java" | "kotlin" | "groovy") {
            continue;
        }
        for c in &f.classes {
            if wanted.contains(&c.class_qn) {
                classes.insert(c.class_qn.clone());
            }
        }
        for d in &f.definitions {
            if let Some((owner, _)) = d.qualified_name.rsplit_once('.')
                && wanted.contains(owner)
                && !f.packages.iter().any(|p| p == owner)
            {
                classes.insert(owner.to_string());
            }
        }
    }
    for f in all_facts.iter_mut() {
        if !RENAMING_LANGS.contains(&f.language.as_str()) {
            continue;
        }
        let renames: HashMap<String, String> = f
            .imports
            .iter()
            .filter_map(import_rename)
            .filter(|(_, path)| classes.contains(*path))
            .map(|(alias, path)| (alias.to_string(), path.to_string()))
            .collect();
        if renames.is_empty() {
            continue;
        }
        rename_types(f, renames);
    }
}

/// Write the class path for each name of `renames` the file uses as a
/// type, and keep the table for the types read later from signatures.
pub(crate) fn rename_types(f: &mut FileFacts, renames: HashMap<String, String>) {
    if renames.is_empty() {
        return;
    }
    let locals = crate::scope::FileLocals::build(f);
    for r in &mut f.references {
        // `new Bar(…)` calls the constructor `Foo`.
        if r.typed_receiver
            && r.name == r.receiver_hint
            && let Some(path) = renames.get(&r.name)
        {
            r.name = path.rsplit('.').next().unwrap_or(path).to_string();
        }
        // A local or parameter of the name is a value, not the class.
        if !r.receiver_hint.is_empty()
            && !locals.shadows_receiver_head(r)
            && let Some(ty) = renamed_type(&renames, &r.receiver_hint)
        {
            r.receiver_hint = ty;
        }
    }
    for t in &mut f.local_types {
        if let Some(ty) = renamed_type(&renames, &t.type_name) {
            // A call's result (`Bar()`) is not a type.
            if !t.type_name.ends_with(')') {
                t.type_name = ty;
            }
        }
    }
    for t in &mut f.field_types {
        if let Some(ty) = renamed_type(&renames, &t.type_name) {
            t.type_name = ty;
        }
    }
    for b in f
        .definitions
        .iter_mut()
        .flat_map(|d| d.base_types.iter_mut())
        .chain(f.classes.iter_mut().flat_map(|c| c.base_types.iter_mut()))
    {
        if let Some(ty) = renamed_type(&renames, b) {
            *b = ty;
        }
    }
    f.renamed_classes.extend(renames);
    f.renamed_classes.sort();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_renaming_import_renames() {
        let imp = |path: &str, alias: &str| ImportRecord {
            scope: None,
            kind: "import".into(),
            path: path.into(),
            alias: alias.into(),
            site_line: 1,
            site_byte: 0,
        };
        let i = imp("a.b.Foo", "Bar");
        assert_eq!(import_rename(&i), Some(("Bar", "a.b.Foo")));
        assert_eq!(import_rename(&imp("a.b.Foo", "Foo")), None);
        assert_eq!(import_rename(&imp("a.b.*", "*")), None);
        let m = HashMap::from([("Bar".to_string(), "a.b.Foo".to_string())]);
        assert_eq!(renamed_type(&m, "Bar").as_deref(), Some("a.b.Foo"));
        assert_eq!(
            renamed_type(&m, "Bar.In<T>").as_deref(),
            Some("a.b.Foo.In<T>")
        );
        assert_eq!(renamed_type(&m, "Bars"), None);
    }
}
