//! Swift: a call on what a member of an outside type's value gives
//! (`n.parent().zorp()` for a `Node` of an imported module).
//!
//! Swift types are checked: a member of a type that takes no type arguments,
//! called with nothing of the program's, gives a value of a type its own
//! module knows. No method of the tree is called on it but one an extension
//! declares, a requirement, or one a type of the tree overrides or conforms
//! with, so a name only other types declare is not the callee
//! ([`FileFacts::dep_receivers`]).

use std::collections::{HashMap, HashSet};

use cgg_core::{FileFacts, RefRecord, ViewRef};
use cgg_lang::plugins::CLASS_BASES_KIND;
use cgg_lang::plugins::objc::{OBJC_CLASS_KIND, OBJC_PROTOCOL_KIND};
use cgg_lang::plugins::swift::{OPEN_TYPE_KIND, TYPE_KIND};

use crate::member_types::{Members, last_segment, owner_of};

/// Types whose values are the program's own, or that name none.
const HOLDERS: &[&str] = &[
    "Any",
    "AnyClass",
    "AnyObject",
    "Array",
    "ArraySlice",
    "ContiguousArray",
    "Dictionary",
    "NSArray",
    "NSCache",
    "NSDictionary",
    "NSMutableArray",
    "NSMutableDictionary",
    "Optional",
    "Result",
    "Self",
    "Set",
    "Task",
];

pub(crate) struct OutsideValues<'a> {
    members: &'a Members<'a>,
    /// Types the tree declares, by last segment.
    declared: HashSet<&'a str>,
    /// Names that stand for a type, and types that take type arguments.
    open: HashSet<&'a str>,
    /// Classes and protocols the Objective-C files declare.
    objc: HashSet<&'a str>,
    /// Methods a value from outside may have.
    exposed: HashSet<&'a str>,
}

fn records<'f>(
    f: &'f FileFacts,
    kind: &'static str,
) -> impl Iterator<Item = &'f ViewRef> {
    f.view_refs.iter().filter(move |v| v.kind == kind)
}

impl<'a> OutsideValues<'a> {
    pub(crate) fn build(facts: &'a [FileFacts], members: &'a Members<'a>) -> Self {
        let mut out = OutsideValues {
            members,
            declared: HashSet::new(),
            open: HashSet::new(),
            objc: HashSet::new(),
            exposed: HashSet::new(),
        };
        let swift = || facts.iter().filter(|f| f.language == "swift");
        if swift().next().is_none() {
            return out;
        }
        for f in facts {
            let kinds = [OBJC_CLASS_KIND, OBJC_PROTOCOL_KIND];
            for v in kinds.iter().flat_map(|k| records(f, k)) {
                out.objc.insert(&v.name);
            }
        }
        // The types an outside value may be of, by a base the tree does not
        // show, or through one derived from them.
        let mut lent: Vec<&str> = Vec::new();
        let mut above: HashMap<&str, Vec<&str>> = HashMap::new();
        for f in swift() {
            for v in records(f, TYPE_KIND).filter(|v| v.detail != "extension") {
                out.declared.insert(last_segment(&v.name));
                if v.detail == "protocol" {
                    lent.push(last_segment(&v.name));
                }
            }
            out.declared
                .extend(f.type_aliases.iter().map(|a| last_segment(&a.name)));
            out.open
                .extend(records(f, OPEN_TYPE_KIND).map(|v| v.name.as_str()));
            for v in records(f, CLASS_BASES_KIND) {
                let of = above.entry(last_segment(&v.name)).or_default();
                of.extend(v.detail.lines().map(last_segment));
            }
        }
        let settled = crate::swift_modules::settled_types(facts);
        lent.extend(above.keys().filter(|ty| !settled.contains(**ty)));
        let mut seen: HashSet<&str> = HashSet::new();
        while let Some(ty) = lent.pop() {
            if seen.insert(ty) {
                lent.extend(above.get(ty).into_iter().flatten());
            }
        }
        for f in swift() {
            for d in &f.definitions {
                let of_its_own = owner_of(d)
                    .is_some_and(|o| out.declared.contains(o) && !seen.contains(o));
                // Around a syntax error a method may have lost its type.
                if !of_its_own || f.parse_errors {
                    out.exposed.insert(&d.simple_name);
                }
            }
        }
        out
    }

    pub(crate) fn is_outside(&self, ty: &str) -> bool {
        let ty = last_segment(ty);
        ty.len() > 1
            && ty.starts_with(char::is_uppercase)
            && !self.declared.contains(ty)
            && !self.open.contains(ty)
            && !self.objc.contains(ty)
            && !HOLDERS.contains(&ty)
    }

    /// Whether a value from outside the tree may have the method `name`.
    pub(crate) fn exposes(&self, name: &str) -> bool {
        self.exposed.contains(name)
    }

    /// The outside type whose member gives the receiver of `call`, read as
    /// `chain` (`Node().parent()`), where it has no method of the tree.
    pub(crate) fn owner(&self, call: &RefRecord, chain: &str) -> Option<String> {
        if self.exposes(&call.name) || !says_nothing_ours(&call.receiver_hint) {
            return None;
        }
        let (head, members) = chain.split_once("().")?;
        let mut ty = head;
        for segment in members.split('.') {
            let name = segment.trim_end_matches("()");
            match self.members.member("swift", ty, name) {
                Some(m) => match m.class(segment.ends_with(')'))? {
                    "Self" => {}
                    of => ty = of,
                },
                None => {
                    return self.is_outside(ty).then(|| last_segment(ty).to_string());
                }
            }
        }
        None
    }
}

/// Whether every argument in `written` is a literal, a label or a case
/// (`n.child(at: 0, .first)`).
fn says_nothing_ours(written: &str) -> bool {
    let b = written.as_bytes();
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    let (mut depth, mut i) = (0usize, 0);
    while i < b.len() {
        match b[i] {
            b'{' | b'[' | b'\\' | b'$' => return false,
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b'"' => {
                i += 1;
                while b.get(i).is_some_and(|c| *c != b'"') {
                    // An interpolation, or an escape.
                    if b[i] == b'\\' {
                        return false;
                    }
                    i += 1;
                }
            }
            c if depth > 0 && word(c) => {
                let start = i;
                while b.get(i + 1).is_some_and(|c| word(*c)) {
                    i += 1;
                }
                let case = start > 1
                    && b[start - 1] == b'.'
                    && matches!(b[start - 2], b'(' | b' ' | b',');
                let label = b.get(i + 1) == Some(&b':');
                let literal = c.is_ascii_digit()
                    || matches!(&written[start..=i], "true" | "false" | "nil");
                if !(case || label || literal) {
                    return false;
                }
            }
            _ => {}
        }
        i += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::says_nothing_ours;

    #[test]
    fn arguments_that_hand_over_nothing_of_the_program() {
        for plain in [
            "n.parent()",
            "n.child(at: 0, .first).next",
            "n.named(\"a(b\", deep: true)",
        ] {
            assert!(says_nothing_ours(plain), "{plain}");
        }
        for ours in [
            "n.make(x)",
            "n.make(Using())",
            "n.map { $0 }",
            "n.at(i: k)",
            "n.named(\"a\\(b)\")",
            "n.of(Using.self)",
            "n.of(a.b)",
        ] {
            assert!(!says_nothing_ours(ours), "{ours}");
        }
    }
}
