//! Names that many definitions of one file share.
//!
//! The intra-file linker judges every same-named definition of the file for
//! every call. With thousands of classes in one file that each declare `go`,
//! that is quadratic. For such a name the linker first tries only the
//! definitions the call can bind, found here by their owner, and falls back
//! to all of them where that settles nothing, so the result is the same.

use cgg_core::{DefVariant, FileFacts, TypeSpan};
use std::collections::HashMap;

/// Fewer same-named definitions than this are judged one by one.
pub(crate) const CROWD: usize = 32;

/// The type bodies of a file by position.
pub(crate) struct TypeBodies<'f> {
    spans: &'f [TypeSpan],
    /// Indices by start byte, the longer first at equal starts, and each
    /// one's innermost enclosing body; `None` where two bodies overlap
    /// without one holding the other.
    nested: Option<(Vec<u32>, Vec<Option<u32>>)>,
}

impl<'f> TypeBodies<'f> {
    pub(crate) fn build(facts: &'f FileFacts) -> Self {
        let spans = facts.type_spans.as_slice();
        // An empty body holds nothing and would only break the nesting.
        let mut order: Vec<u32> = (0..spans.len() as u32)
            .filter(|&i| spans[i as usize].start_byte < spans[i as usize].end_byte)
            .collect();
        order.sort_by_key(|&i| {
            let t = &spans[i as usize];
            (t.start_byte, std::cmp::Reverse(t.end_byte), i)
        });
        let mut parent: Vec<Option<u32>> = vec![None; spans.len()];
        let mut open: Vec<u32> = Vec::new();
        for &i in &order {
            let t = &spans[i as usize];
            while open
                .last()
                .is_some_and(|&o| spans[o as usize].end_byte <= t.start_byte)
            {
                open.pop();
            }
            if let Some(&o) = open.last() {
                if spans[o as usize].end_byte < t.end_byte {
                    return TypeBodies {
                        spans,
                        nested: None,
                    };
                }
                parent[i as usize] = Some(o);
            }
            open.push(i);
        }
        TypeBodies {
            spans,
            nested: Some((order, parent)),
        }
    }

    /// The bodies holding `site`, by index, in the order they are recorded.
    pub(crate) fn holding(&self, site: u32) -> Vec<u32> {
        let holds = |i: u32| {
            let t = &self.spans[i as usize];
            t.start_byte <= site && site < t.end_byte
        };
        let Some((order, parent)) = &self.nested else {
            return (0..self.spans.len() as u32).filter(|&i| holds(i)).collect();
        };
        let at = order.partition_point(|&i| self.spans[i as usize].start_byte <= site);
        // The last body starting at or before the site, or one around it.
        let mut cur = at.checked_sub(1).map(|p| order[p]);
        let mut out = Vec::new();
        while let Some(i) = cur {
            if holds(i) {
                out.push(i);
            }
            cur = parent[i as usize];
        }
        out.sort_unstable();
        out
    }
}

/// The definitions of one crowded name, by owner.
struct Crowd<'f> {
    /// By [`crate::names::owner_from_qn`], as a receiver names it.
    by_owner: HashMap<&'f str, Vec<usize>>,
    /// Members by the bare name of their type, as a file's bases name it.
    by_type: HashMap<&'f str, Vec<usize>>,
    /// Those a bare call is not judged by type for.
    any_type: Vec<usize>,
}

/// The crowded names of a file, each read on its first use.
pub(crate) struct Crowds<'f> {
    facts: &'f FileFacts,
    names: HashMap<&'f str, Option<Crowd<'f>>>,
    /// C++: by the class each is a member of; `None` for a name lookup does
    /// not read.
    classes: HashMap<&'f str, Option<ByClass>>,
}

/// The members of each class, by its bare name, and what is no member.
type ByClass = (HashMap<String, Vec<usize>>, Vec<usize>);

/// Languages whose calls through a receiver go to the members of the owner
/// the receiver names whenever there are any, with every rule applied before
/// that judging one candidate at a time.
const BY_OWNER: &[&str] = &[
    "java",
    "kotlin",
    "groovy",
    "scala",
    "csharp",
    "apex",
    "dart",
    "swift",
    "php",
    "ruby",
    "python",
    "javascript",
    "typescript",
    "go",
    "cpp",
    "rust",
];

impl<'f> Crowds<'f> {
    pub(crate) fn new(facts: &'f FileFacts) -> Self {
        Crowds {
            facts,
            names: HashMap::new(),
            classes: HashMap::new(),
        }
    }

    /// The candidates that are members of one of `classes`, or of none, in
    /// order.
    pub(crate) fn of_classes(
        &mut self,
        name: &str,
        all: &[usize],
        parent: &[Option<usize>],
        classes: &[String],
        scope: crate::cpp_scope::CppScope<'_>,
        id: impl Fn(usize) -> cgg_core::CallableId,
    ) -> Option<Vec<usize>> {
        self.get(name, all, parent)?;
        let facts = self.facts;
        let key = facts.definitions[all[0]].simple_name.as_str();
        let (by_class, free) = self
            .classes
            .entry(key)
            .or_insert_with(|| {
                let mut out = ByClass::default();
                for &i in all {
                    if scope.is_no_plain_name(id(i)) {
                        return None;
                    }
                    match scope.class_of_member(id(i)) {
                        Some(c) => out.0.entry(c.to_string()).or_default().push(i),
                        None => out.1.push(i),
                    }
                }
                Some(out)
            })
            .as_ref()?;
        let mut out = free.clone();
        for c in classes {
            out.extend(by_class.get(c).into_iter().flatten());
        }
        out.sort_unstable();
        out.dedup();
        (!out.is_empty()).then_some(out)
    }

    /// `None` where a rule compares the name's candidates with each other
    /// before their owners are read: a function local to a body or a block
    /// is among them.
    fn get(
        &mut self,
        name: &str,
        all: &[usize],
        parent: &[Option<usize>],
    ) -> Option<&Crowd<'f>> {
        if all.len() < CROWD || !BY_OWNER.contains(&self.facts.language.as_str()) {
            return None;
        }
        let facts = self.facts;
        let key = facts.definitions[all[0]].simple_name.as_str();
        debug_assert_eq!(key, name);
        self.names
            .entry(key)
            .or_insert_with(|| Crowd::build(facts, all, parent))
            .as_ref()
    }

    /// The candidates whose owner is `owner`, in order.
    pub(crate) fn of_owner(
        &mut self,
        name: &str,
        all: &[usize],
        parent: &[Option<usize>],
        owner: &str,
    ) -> Option<Vec<usize>> {
        self.get(name, all, parent)?.by_owner.get(owner).cloned()
    }

    /// The candidates a bare call may reach whose place reaches the members
    /// of `types`, in order.
    pub(crate) fn of_types<'t>(
        &mut self,
        name: &str,
        all: &[usize],
        parent: &[Option<usize>],
        types: impl Iterator<Item = &'t str>,
        imported: &std::collections::HashSet<String>,
    ) -> Option<Vec<usize>> {
        let crowd = self.get(name, all, parent)?;
        let mut out = crowd.any_type.clone();
        for t in types {
            out.extend(crowd.by_type.get(t).into_iter().flatten());
        }
        if imported.len() < crowd.by_type.len() {
            for t in imported {
                out.extend(crowd.by_type.get(t.as_str()).into_iter().flatten());
            }
        } else {
            for (t, v) in &crowd.by_type {
                if imported.contains(*t) {
                    out.extend(v);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        (!out.is_empty()).then_some(out)
    }
}

impl<'f> Crowd<'f> {
    fn build(
        facts: &'f FileFacts,
        all: &[usize],
        parent: &[Option<usize>],
    ) -> Option<Self> {
        let mut out = Crowd {
            by_owner: HashMap::new(),
            by_type: HashMap::new(),
            any_type: Vec::new(),
        };
        let kotlin = facts.language == "kotlin";
        // A constructor recorded over its whole class is no function around
        // the class's members.
        let class_wide = matches!(facts.language.as_str(), "scala" | "kotlin");
        for &i in all {
            let d = &facts.definitions[i];
            if d.is_nested_fn()
                || facts.local_functions.contains_key(&d.start_byte)
                || matches!(
                    d.variant,
                    DefVariant::NamedClosure | DefVariant::NamedLambda
                )
            {
                return None;
            }
            let qn = d.qualified_name.as_str();
            if let Some(o) = crate::names::owner_from_qn(qn) {
                out.by_owner.entry(o).or_default().push(i);
            }
            let mut around = parent[i];
            while let Some(p) = around
                && class_wide
                && facts.definitions[p].variant == DefVariant::Constructor
            {
                around = parent[p];
            }
            let owner = crate::names::split_last_segment(qn)
                .map(|(o, _)| match kotlin {
                    true => o.strip_suffix(".Companion").unwrap_or(o),
                    false => o,
                })
                .map(crate::intra_file::bare_type_name);
            match owner {
                Some(o)
                    if around.is_none()
                        && !o.is_empty()
                        && o != d.simple_name
                        && crate::intra_file::is_judged_member(facts, d) =>
                {
                    out.by_type.entry(o).or_default().push(i)
                }
                _ => out.any_type.push(i),
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bodies(spans: &[(u32, u32)]) -> FileFacts {
        FileFacts {
            type_spans: spans
                .iter()
                .map(|&(start_byte, end_byte)| TypeSpan {
                    start_byte,
                    end_byte,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn the_bodies_holding_a_site_are_those_a_scan_finds() {
        for spans in [
            // Nested, beside each other, equal, empty.
            &[(10, 20), (0, 100), (30, 60), (40, 50), (40, 50), (45, 45)][..],
            // Overlapping.
            &[(0, 50), (40, 80), (45, 60)],
            &[],
        ] {
            let facts = bodies(spans);
            let index = TypeBodies::build(&facts);
            for site in 0..110 {
                let scan: Vec<u32> = (0..spans.len() as u32)
                    .filter(|&i| {
                        let (s, e) = spans[i as usize];
                        s <= site && site < e
                    })
                    .collect();
                assert_eq!(index.holding(site), scan, "{spans:?} at {site}");
            }
        }
    }
}
