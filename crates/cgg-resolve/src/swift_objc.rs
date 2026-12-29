//! Swift and Objective-C of one program: the classes and methods each shows
//! the other, under the names the compiler gives them.
//!
//! A Swift class is an Objective-C one when it is marked so (`@objc`,
//! `@objcMembers`) or derives from one, and a method marked `@objc` has the
//! selector the compiler writes from its name and labels
//! (`func add(_ a: Int, to b: Int)` is `add:to:`), or the one the attribute
//! gives. [`Bridge`] hands those to [`crate::objc_calls`], which looks them
//! up as any other. The other way, a Swift call names a method of an
//! Objective-C class by the start of its selector and its labels
//! ([`names`]).

use std::collections::{HashMap, HashSet};

use cgg_core::graph::Graph;
use cgg_core::ids::{CallableId, FileId};
use cgg_core::objc::{ObjcMember, ObjcType};
use cgg_core::stdlib::objc_class_name;
use cgg_core::{DefRecord, DefVariant, FileFacts, ViewRef};
use cgg_lang::plugins::CLASS_BASES_KIND;
use cgg_lang::plugins::objc::OBJC_CLASS_KIND;
use cgg_lang::plugins::swift::TYPE_KIND;

/// Words a selector keeps apart from the label after them.
const PREPOSITIONS: &[&str] = &[
    "above",
    "after",
    "along",
    "alongside",
    "as",
    "at",
    "before",
    "below",
    "by",
    "following",
    "for",
    "from",
    "given",
    "in",
    "including",
    "inside",
    "into",
    "matching",
    "of",
    "on",
    "passing",
    "preceding",
    "since",
    "to",
    "until",
    "using",
    "via",
    "when",
    "with",
    "within",
];

pub(crate) struct Method {
    pub owner: String,
    pub class_side: bool,
    pub selector: String,
    pub returns: ObjcType,
    pub file: FileId,
    pub id: CallableId,
}

/// What the Swift files of a program declare for Objective-C.
#[derive(Default)]
pub(crate) struct Bridge {
    /// Each class with its superclass.
    pub classes: Vec<(String, FileId, Option<String>)>,
    pub methods: Vec<Method>,
    pub members: Vec<(FileId, ObjcMember)>,
    /// The name of every type Swift declares.
    pub declared: HashSet<String>,
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

/// The words of a camel-case name.
fn words(name: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let b = name.as_bytes();
    for i in 1..b.len() {
        let ends = b[i].is_ascii_uppercase()
            && (!b[i - 1].is_ascii_uppercase()
                || b.get(i + 1).is_some_and(u8::is_ascii_lowercase));
        if ends {
            out.push(&name[start..i]);
            start = i;
        }
    }
    if start < name.len() {
        out.push(&name[start..]);
    }
    out
}

fn is_preposition(word: Option<&&str>) -> bool {
    word.is_some_and(|w| PREPOSITIONS.contains(&w.to_ascii_lowercase().as_str()))
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    let first = c.next().map(|f| f.to_ascii_uppercase());
    first.into_iter().chain(c).collect()
}

/// The labels of a Swift function's parameters (`_` for none) and whether it
/// `throws`; `None` for one that is `async` or cannot be read.
fn labels(d: &DefRecord) -> Option<(Vec<&str>, bool)> {
    let sig = d.signature_hint.as_str();
    let open = sig.find('(')?;
    let (mut depth, mut from) = (0usize, open + 1);
    let mut out = Vec::new();
    let mut end = None;
    for (i, c) in sig[open..].char_indices().map(|(i, c)| (open + i, c)) {
        match c {
            '(' | '[' | '<' | '{' => depth += 1,
            // The arrow of a closure's type.
            '>' if sig[..i].ends_with('-') => {}
            ')' | ']' | '>' | '}' => depth = depth.checked_sub(1)?,
            _ => {}
        }
        if c == ',' && depth == 1 || depth == 0 {
            let one = sig[from..i].trim();
            if !one.is_empty() {
                let label = one.split(':').next()?.split_whitespace();
                out.push(label.clone().find(|w| !w.starts_with('@'))?);
            }
            from = i + 1;
        }
        if depth == 0 {
            end = Some(i);
            break;
        }
    }
    let after = sig[end? + 1..].split(['{', '-']).next().unwrap_or("");
    let has = |w: &str| after.split_whitespace().any(|a| a == w);
    (!has("async")).then_some((out, has("throws")))
}

/// A Swift type as Objective-C sees it: the values of the standard types
/// arrive there as objects of Foundation's classes.
fn bridged(ty: &str) -> ObjcType {
    let name = ty.trim().trim_end_matches(['?', '!']);
    let name = name.split('<').next().unwrap_or(name);
    let name = name.strip_prefix("Foundation.").unwrap_or(name);
    let class = match name {
        "String" | "Substring" => "NSString",
        "Array" => "NSArray",
        "Dictionary" => "NSDictionary",
        "Set" => "NSSet",
        "Data" => "NSData",
        "Date" => "NSDate",
        "URL" => "NSURL",
        _ if name.starts_with('[') => return ObjcType::Unknown,
        _ => return ObjcType::Named(ty.to_string()),
    };
    ObjcType::Named(class.to_string())
}

/// The selector of a Swift method.
fn selector(d: &DefRecord) -> Option<String> {
    let given = d.attributes.iter().find_map(|a| {
        let name = a.trim().strip_prefix("@objc(")?.strip_suffix(')')?;
        Some(name.trim().to_string())
    });
    if given.is_some() {
        return given;
    }
    let (mut labels, throws) = labels(d)?;
    if throws {
        labels.push("error");
    }
    let name = d.simple_name.trim_matches('`');
    let Some((first, rest)) = labels.split_first() else {
        return Some(name.to_string());
    };
    let mut out = name.to_string();
    if throws && rest.is_empty() {
        out.push_str("AndReturnError");
    } else if *first != "_" {
        let joined =
            is_preposition(words(first).first()) || is_preposition(words(name).last());
        out.push_str(if joined { "" } else { "With" });
        out.push_str(&capitalised(first));
    }
    out.push(':');
    for label in rest {
        out.push_str(if *label == "_" { "" } else { label });
        out.push(':');
    }
    Some(out)
}

impl Bridge {
    pub(crate) fn build(graph: &Graph, facts: &[FileFacts]) -> Self {
        let mut out = Bridge::default();
        let swift = || facts.iter().filter(|f| f.language == "swift");
        if swift().next().is_none() {
            return out;
        }
        let mut objc: HashSet<&str> = HashSet::new();
        for f in facts {
            for v in f.view_refs.iter().filter(|v| v.kind == OBJC_CLASS_KIND) {
                objc.insert(&v.name);
            }
            for o in f.objc.iter() {
                objc.extend(o.implemented.iter().map(|(name, _)| name.as_str()));
            }
        }
        // Swift's classes by path, their first base, and their attributes.
        let mut classes: HashMap<&str, FileId> = HashMap::new();
        let mut bases: HashMap<&str, &str> = HashMap::new();
        let mut marked: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut extended: Vec<&str> = Vec::new();
        let mut aliases: HashSet<&str> = HashSet::new();
        for f in swift() {
            for v in f.view_refs.iter().filter(|v| v.kind == TYPE_KIND) {
                if v.detail != "extension" {
                    out.declared.insert(last(&v.name).to_string());
                }
                match v.detail.as_str() {
                    "class" => {
                        classes.entry(&v.name).or_insert(f.file);
                    }
                    "extension" => extended.push(&v.name),
                    _ => {}
                }
            }
            // Bases written on the class, not on an extension of it.
            let of_class = |v: &&ViewRef| v.kind == TYPE_KIND && v.detail == "class";
            let here: HashSet<&str> = f
                .view_refs
                .iter()
                .filter(of_class)
                .map(|v| v.name.as_str())
                .collect();
            for v in f.view_refs.iter().filter(|v| v.kind == CLASS_BASES_KIND) {
                if let Some(b) = v
                    .detail
                    .lines()
                    .next()
                    .filter(|_| here.contains(v.name.as_str()))
                {
                    bases.entry(&v.name).or_insert(b);
                }
            }
            aliases.extend(f.type_aliases.iter().map(|a| a.name.as_str()));
            for c in &f.attributed_containers {
                let of = marked.entry(&c.owner).or_default();
                of.extend(c.attributes.iter().map(String::as_str));
            }
        }
        let by_name: HashMap<&str, &str> =
            classes.keys().map(|p| (last(p), *p)).collect();
        let is_marked = |path: &str, with: &str| {
            marked
                .get(path)
                .is_some_and(|a| a.iter().any(|a| a.trim().starts_with(with)))
        };
        let from_objc = |path: &str| {
            let mut path = path;
            for _ in 0..16 {
                if is_marked(path, "@objc") {
                    return true;
                }
                let Some(base) = bases.get(path).map(|b| last(b)) else {
                    return false;
                };
                let Some(above) = by_name.get(base) else {
                    let framework = base.len() > 2
                        && base.bytes().take(2).all(|b| b.is_ascii_uppercase());
                    return framework || objc.contains(base);
                };
                path = above;
            }
            false
        };
        // By path, the class Objective-C knows it as.
        let mut known: HashMap<&str, String> = HashMap::new();
        for (path, file) in &classes {
            if !from_objc(path) {
                continue;
            }
            let given = marked.get(path).and_then(|a| {
                a.iter()
                    .find_map(|a| a.trim().strip_prefix("@objc(")?.strip_suffix(')'))
            });
            let name = given.unwrap_or(last(path)).trim();
            // Declared in both: neither is known to be meant.
            if objc.contains(name) {
                continue;
            }
            known.insert(path, name.to_string());
            let above = bases.get(path).map(|b| last(b).to_string());
            out.classes.push((name.to_string(), *file, above));
        }
        for path in extended {
            if objc.contains(path) && !by_name.contains_key(path) {
                known.insert(path, path.to_string());
            } else if !path.contains('.')
                && !out.declared.contains(path)
                && !aliases.contains(path)
            {
                // A class of a framework, as Objective-C names it.
                known.insert(path, objc_class_name(path));
            }
        }
        if known.is_empty() {
            return out;
        }
        let ids: HashMap<(FileId, u32), CallableId> = graph
            .callables
            .values()
            .filter(|c| c.language == "swift")
            .map(|c| ((c.file, c.start_byte), c.id))
            .collect();
        for f in swift() {
            for d in &f.definitions {
                let Some(path) = d
                    .qualified_name
                    .strip_suffix(d.simple_name.as_str())
                    .and_then(|p| p.strip_suffix('.'))
                else {
                    continue;
                };
                let Some(owner) = known.get(path) else {
                    continue;
                };
                let has =
                    |with: &str| d.attributes.iter().any(|a| a.trim().starts_with(with));
                let exposed = ["@objc", "@IBAction", "override"].iter().any(|a| has(a))
                    || is_marked(path, "@objcMembers")
                    || d.variant == DefVariant::Constructor;
                if !exposed || has("@nonobjc") || d.is_nested_fn() {
                    continue;
                }
                let Some(id) = ids.get(&(f.file, d.start_byte)) else {
                    continue;
                };
                let Some(selector) = selector(d) else {
                    continue;
                };
                let returns = match crate::type_hints::declared_return("swift", d) {
                    Some("Self") => ObjcType::Instance,
                    Some(ty) => bridged(ty),
                    None => ObjcType::Unknown,
                };
                out.methods.push(Method {
                    owner: owner.clone(),
                    class_side: d.variant == DefVariant::StaticMethod
                        || d.signature_hint
                            .split_once("func ")
                            .is_some_and(|(m, _)| m.split(' ').any(|w| w == "class")),
                    selector,
                    returns,
                    file: f.file,
                    id: *id,
                });
            }
            // Of an instance or of the class: the record does not say.
            for t in &f.field_types {
                let Some(owner) = known.get(t.owner.as_str()) else {
                    continue;
                };
                for class_side in [false, true] {
                    let member = ObjcMember {
                        owner: owner.clone(),
                        name: t.field.clone(),
                        ty: bridged(&t.type_name),
                        property: true,
                        class_side,
                        getter: String::new(),
                    };
                    out.members.push((f.file, member));
                }
            }
        }
        out.classes.sort_unstable();
        out
    }
}

/// The word every selector that a call `name(…)` names starts with.
pub(crate) fn first_word(name: &str) -> &str {
    words(name).first().copied().unwrap_or(name)
}

/// How a Swift call names a selector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Names {
    No,
    /// By a name Swift may shorten, which a type it does not repeat decides
    /// (`move(to:)` for `moveToPoint:`).
    Shortened,
    Whole,
}

/// `label` as the import of `piece` (`forKey` of `forKey`, `rowAt` of
/// `rowAtIndexPath`).
fn labelled(label: &str, piece: &str) -> Names {
    if label == piece {
        return Names::Whole;
    }
    let (l, p) = (words(label), words(piece));
    let starts =
        !l.is_empty() && l.len() < p.len() && l.iter().zip(&p).all(|(a, b)| a == b);
    match starts {
        true => Names::Shortened,
        false => Names::No,
    }
}

/// Whether the call `name(labels)` names `selector`; `init` constructs.
pub(crate) fn names(selector: &str, name: &str, labels: &[&str]) -> Names {
    let mut pieces: Vec<&str> = selector.split(':').collect();
    if pieces.len() == 1 {
        return match selector == name && labels.is_empty() {
            true => Names::Whole,
            false => Names::No,
        };
    }
    pieces.pop();
    // An error is thrown.
    if pieces.len() == labels.len() + 1 && pieces.last() == Some(&"error") {
        pieces.pop();
    }
    if pieces.len() != labels.len() || pieces.is_empty() {
        return Names::No;
    }
    let mut out = if pieces[0] == name {
        match labels[0] {
            "_" | "{" => Names::Whole,
            _ => return Names::No,
        }
    } else {
        let Some(rest) = pieces[0].strip_prefix(name) else {
            return Names::No;
        };
        if !rest.starts_with(|c: char| c.is_ascii_uppercase()) {
            return Names::No;
        }
        // `initWithFrame:` is `init(frame:)`, `loadWithName:`
        // `load(withName:)`.
        let rest = match rest.strip_prefix("With") {
            Some(r) if name == "init" && !r.is_empty() => r,
            _ if !is_preposition(words(rest).first()) => return Names::No,
            _ => rest,
        };
        let mut c = rest.chars();
        let first = c.next().map(|f| f.to_ascii_lowercase());
        let piece: String = first.into_iter().chain(c).collect();
        // An acronym is lowered whole (`initWithURL:` is `init(url:)`).
        match labels[0] == rest.to_ascii_lowercase() && words(rest).len() == 1 {
            true => Names::Whole,
            false => labelled(labels[0], &piece),
        }
    };
    for (label, piece) in labels.iter().zip(&pieces).skip(1) {
        let one = match (*label, *piece) {
            ("{", _) | ("_", "") => Names::Whole,
            (l, p) => labelled(l, p),
        };
        out = match (out, one) {
            (Names::No, _) | (_, Names::No) => return Names::No,
            (Names::Whole, Names::Whole) => Names::Whole,
            _ => Names::Shortened,
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_swift_method_has_the_selector_the_compiler_writes() {
        let of = |name: &str, sig: &str, attributes: &[&str]| {
            selector(&DefRecord {
                simple_name: name.into(),
                signature_hint: sig.into(),
                attributes: attributes.iter().map(|a| a.to_string()).collect(),
                ..Default::default()
            })
        };
        for (name, sig, want) in [
            ("go", "func go()", "go"),
            ("add", "func add(_ a: Int, to b: Int)", "add:to:"),
            (
                "load",
                "func load(name: String, _ x: [A: (B, C)])",
                "loadWithName::",
            ),
            ("move", "func move(to p: P)", "moveTo:"),
            ("init", "init(frame: Rect, on: Bool)", "initWithFrame:on:"),
            ("run", "func run() throws -> Int", "runAndReturnError:"),
            (
                "run",
                "func run(_ f: @escaping (A) -> B) throws",
                "run:error:",
            ),
            ("search", "func search(for x: A)", "searchFor:"),
        ] {
            assert_eq!(of(name, sig, &[]).as_deref(), Some(want), "{sig}");
        }
        assert_eq!(of("a", "func a() async", &[]), None);
        assert_eq!(
            of("a", "func a(x: B)", &["@objc(b:)"]).as_deref(),
            Some("b:")
        );
    }

    #[test]
    fn a_swift_call_names_a_selector() {
        use Names::*;
        for (selector, name, labels, want) in [
            ("run", "run", &[][..], Whole),
            ("run", "run", &["_"], No),
            ("load:with:", "load", &["_", "with"], Whole),
            ("load:with:", "load", &["_", "by"], No),
            ("loadWithName:", "load", &["withName"], Whole),
            ("loadWithName:", "load", &["_"], No),
            ("initWithFrame:", "init", &["frame"], Whole),
            ("initWithURL:", "init", &["url"], Whole),
            ("moveToPoint:", "move", &["to"], Shortened),
            ("loadAll:", "load", &["_"], No),
            ("save:error:", "save", &["_"], Whole),
            ("load:done:", "load", &["_", "{"], Whole),
        ] {
            assert_eq!(names(selector, name, labels), want, "{selector} {labels:?}");
        }
    }
}
