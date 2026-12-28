//! Which Dart `extension` members a value of a known type can have.

use crate::class_scope::OUTSIDE_BASE;
use cgg_core::{CallableId, FileFacts};
use std::collections::{HashMap, HashSet};

/// The `dart:core` and `dart:async` classes no class derives from.
const FINAL: &[&str] = &[
    "BigInt",
    "DateTime",
    "Duration",
    "Null",
    "RegExp",
    "Stopwatch",
    "String",
    "Symbol",
    "Uri",
    "bool",
    "double",
    "int",
    "num",
];

/// Those a class may derive from.
const OPEN: &[&str] = &[
    "Comparable",
    "Future",
    "Iterable",
    "Iterator",
    "List",
    "Map",
    "Pattern",
    "Set",
    "Stream",
];

/// What the classes of `FINAL` and `OPEN` are, beside themselves.
fn supers(core: &str) -> &'static [&'static str] {
    match core {
        "String" => &["Comparable", "Pattern"],
        "RegExp" => &["Pattern"],
        "int" | "double" => &["num", "Comparable"],
        "num" | "BigInt" | "DateTime" | "Duration" => &["Comparable"],
        "List" | "Set" => &["Iterable"],
        _ => &[],
    }
}

/// The types of the tree, by name, and the extension members.
pub(crate) struct DartExtensions<'a> {
    on: HashMap<CallableId, &'a str>,
    /// Every type some file declares.
    declared: HashSet<&'a str>,
    /// Those that are classes; the others are a `typedef`'s name.
    classes: HashSet<&'a str>,
}

impl<'a> DartExtensions<'a> {
    pub(crate) fn build(
        facts: &'a [FileFacts],
        members: &HashMap<&'a str, Vec<(CallableId, &'a str)>>,
    ) -> Self {
        let mut out = Self {
            on: members.values().flatten().copied().collect(),
            declared: HashSet::new(),
            classes: HashSet::new(),
        };
        if out.on.is_empty() {
            return out;
        }
        for f in facts.iter().filter(|f| f.language == "dart") {
            out.declared
                .extend(f.declared_types.iter().map(String::as_str));
            out.classes.extend(
                f.view_refs
                    .iter()
                    .filter(|v| v.kind == cgg_lang::plugins::CLASS_BASES_KIND)
                    .map(|v| v.name.as_str()),
            );
        }
        out
    }

    /// Whether a value of the type `ty` has the extension member `c`, by what
    /// the tree declares or `dart:core` does.
    pub(crate) fn takes(
        &self,
        c: CallableId,
        ty: &str,
        bases: &HashMap<(String, String), Vec<String>>,
    ) -> bool {
        let Some(&on) = self.on.get(&c) else {
            return false;
        };
        if on == ty || matches!(on, "*" | "Object" | "dynamic") {
            return true;
        }
        if !self.classes.contains(ty) {
            return !self.declared.contains(ty) && supers(ty).contains(&on);
        }
        let mut seen: HashSet<&str> = HashSet::new();
        let mut frontier = vec![ty];
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in frontier.into_iter().filter(|t| seen.insert(t)) {
                let above = bases.get(&("dart".to_string(), t.to_string()));
                for b in above.into_iter().flatten() {
                    if b.trim_start_matches(OUTSIDE_BASE) == on {
                        return true;
                    }
                    next.push(b);
                }
            }
            frontier = next;
        }
        false
    }

    /// Whether a value of the type `ty` can have the member `c`: not when `c`
    /// is of an `extension` on a type `ty` is known not to be.
    pub(crate) fn may_take(
        &self,
        c: CallableId,
        ty: &str,
        bases: &HashMap<(String, String), Vec<String>>,
    ) -> bool {
        let Some(&on) = self.on.get(&c) else {
            return true;
        };
        let alias = |t: &str| self.declared.contains(t) && !self.classes.contains(t);
        if on == ty || matches!(on, "*" | "Object" | "dynamic") || alias(on) || alias(ty)
        {
            return true;
        }
        // A function type or a record.
        if on.contains(['(', ' ']) || on.is_empty() {
            return false;
        }
        let in_tree = |t: &str| self.classes.contains(t);
        if !in_tree(ty) {
            let core = |t: &str| FINAL.contains(&t) || OPEN.contains(&t);
            return !in_tree(on)
                && if core(ty) {
                    supers(ty).contains(&on)
                } else {
                    // What a class of a library derives from is not known.
                    !FINAL.contains(&on)
                };
        }
        // Up the bases of `ty`: `on` itself, or for an outside `on` a base
        // whose own bases are not seen.
        let mut seen: HashSet<&str> = HashSet::new();
        let mut frontier = vec![ty];
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in frontier {
                if !seen.insert(t) {
                    continue;
                }
                let bare = t.trim_start_matches(OUTSIDE_BASE);
                if t != ty && (bare == on || bare != t || !in_tree(t)) {
                    if bare == on || !in_tree(on) && !FINAL.contains(&on) {
                        return true;
                    }
                    continue;
                }
                let above = bases.get(&("dart".to_string(), t.to_string()));
                next.extend(above.into_iter().flatten().map(String::as_str));
            }
            frontier = next;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn takes(on: &'static str, ty: &str) -> bool {
        let id = CallableId::new(1);
        let ext = DartExtensions {
            on: HashMap::from([(id, on)]),
            declared: HashSet::from(["Base", "Sub", "Other", "Tile", "Json"]),
            classes: HashSet::from(["Base", "Sub", "Other", "Tile"]),
        };
        let bases = HashMap::from([
            (("dart".into(), "Sub".into()), vec!["Base".to_string()]),
            (
                ("dart".into(), "Tile".into()),
                vec!["StatelessWidget".to_string()],
            ),
        ]);
        ext.may_take(id, ty, &bases)
    }

    #[test]
    fn an_extension_member_is_called_on_what_it_extends() {
        for (on, ty) in [
            ("Base", "Base"),
            ("Base", "Sub"),
            ("*", "Sub"),
            ("num", "int"),
            ("Iterable", "List"),
            // `Tile` may be a `Widget` through its outside base, and an
            // outside `Text` may be one.
            ("Widget", "Tile"),
            ("Widget", "Text"),
            // `typedef Json = Map<String, Object>;`
            ("Json", "Map"),
        ] {
            assert!(takes(on, ty), "{ty} takes extension on {on}");
        }
        for (on, ty) in [
            ("Sub", "Base"),
            ("Other", "Sub"),
            ("String", "Stopwatch"),
            ("String", "Text"),
            ("Widget", "Base"),
            ("Widget", "String"),
            ("Base", "Text"),
            ("void Function()", "Base"),
        ] {
            assert!(!takes(on, ty), "{ty} is no {on}");
        }
    }
}
