//! .NET entries that need more than one file to tell.
//!
//! - Which type a base or an attribute names. `: IMiddleware` in a tree
//!   declaring an `IMiddleware` of its own is that one, whatever the file
//!   imports ([`CsScope::is_the_trees`]); an attribute the tree declares
//!   is the framework's when it derives one of the framework's
//!   ([`CsScope::attribute`]).
//! - Constructors a test runner runs: of a class whose tests it runs, and
//!   of an xUnit fixture ([`match_test_classes`]).
//! - Methods Unity finds by a name in a string
//!   ([`unity_message_edges`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use cgg_core::FileFacts;
use cgg_core::frameworks::{EntryShape, FrameworkEntry, FrameworkRule};
use cgg_core::graph::{CallEdge, CallableKind, CallableNode, Confidence, Graph, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_lang::plugins::csharp::UNITY_MESSAGE_KIND;

use super::{BaseTypeIndex, Detection, import_covers, rules};
use crate::cs_types::{CsTypes, Named, type_path};

/// A site past every declaration of a file: read in its last namespace.
const FILE_END: u32 = u32::MAX;

/// A type's name with no namespace, type arguments or constructor
/// arguments.
pub(super) fn bare(written: &str) -> &str {
    let w = written.split(['<', '(']).next().unwrap_or(written).trim();
    w.rsplit('.').next().unwrap_or(w)
}

/// What an attribute written on a member is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Attribute {
    /// None of the tree's.
    Outside,
    /// The tree's, deriving one of the framework's.
    Derived,
    /// The tree's own.
    Own,
}

/// The types of the tree and the bases each writes.
pub(super) struct CsScope<'a> {
    types: CsTypes<'a>,
    /// Type path -> its bases as written, each with the declaring file.
    written: HashMap<String, Vec<(&'a str, FileId)>>,
    /// Type paths whose every declaration writes a base of the type's own
    /// name. No class derives itself: `Controller<T> : Controller` is beside
    /// an outside `Controller`, and the bare name means that one.
    beside_outside: HashSet<String>,
}

impl<'a> CsScope<'a> {
    pub(super) fn build(facts: &'a [FileFacts]) -> Self {
        let mut written: HashMap<String, Vec<(&'a str, FileId)>> = HashMap::new();
        let mut own_named: HashMap<String, bool> = HashMap::new();
        for f in facts.iter().filter(|f| f.language == "csharp") {
            for c in &f.classes {
                let path = type_path(f, &c.class_qn);
                let name = bare(&path).to_string();
                let all = own_named.entry(path.clone()).or_insert(true);
                *all &= c.base_types.iter().any(|b| bare(b) == name);
                if c.base_types.is_empty() {
                    continue;
                }
                written
                    .entry(path)
                    .or_default()
                    .extend(c.base_types.iter().map(|b| (b.as_str(), f.file)));
            }
        }
        Self {
            types: CsTypes::build(facts),
            written,
            beside_outside: own_named
                .into_iter()
                .filter_map(|(path, all)| all.then_some(path))
                .collect(),
        }
    }

    /// The type of the tree `name` means at `site` of `file`.
    fn named(
        &self,
        file: FileId,
        site: u32,
        qn: Option<&str>,
        name: &str,
    ) -> Option<String> {
        match self.types.named(file, site, qn, name) {
            Named::One { path, .. } => Some(path),
            _ => None,
        }
    }

    /// Whether a type is declared in the rule's own namespace: the
    /// framework's source, or a stub of it.
    fn in_framework(rule: &FrameworkRule, path: &str) -> bool {
        rule.detect.iter().any(|p| import_covers("csharp", path, p))
    }

    /// Whether `base`, named as a supertype in `file`, is a type of the
    /// tree outside the rule's framework.
    pub(super) fn is_the_trees(
        &self,
        rule: &FrameworkRule,
        file: FileId,
        base: &str,
    ) -> bool {
        self.named(file, FILE_END, None, base).is_some_and(|p| {
            !Self::in_framework(rule, &p) && !self.beside_outside.contains(&p)
        })
    }

    /// Whether a base of `path`, at any depth, is an outside type `is`
    /// accepts.
    fn derives(
        &self,
        rule: Option<&FrameworkRule>,
        path: &str,
        is: &dyn Fn(&str) -> bool,
    ) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut next = vec![path.to_string()];
        while let Some(p) = next.pop() {
            for (b, file) in self.written.get(&p).into_iter().flatten() {
                match self.named(*file, FILE_END, None, b) {
                    Some(t)
                        if rule.is_none_or(|r| !Self::in_framework(r, &t))
                            && (t != p || !self.beside_outside.contains(&t)) =>
                    {
                        if seen.insert(t.clone()) {
                            next.push(t);
                        }
                    }
                    _ if is(bare(b)) => return true,
                    _ => {}
                }
            }
        }
        false
    }

    /// What the attribute `verb` written on `node` is: `[Nightly]` names
    /// the class `NightlyAttribute`, or one called `Nightly`.
    pub(super) fn attribute(
        &self,
        rule: &FrameworkRule,
        node: &CallableNode,
        verb: &str,
        names: &dyn Fn(&str) -> bool,
    ) -> Attribute {
        let at = |name: &str| {
            self.named(node.file, node.start_byte, Some(&node.qualified_name), name)
        };
        // Only an attribute can be written as one: beside a plain class
        // `Test<T>`, `[Test]` is still the framework's.
        let held = |p: &String| self.derives(None, p, &|b| b.ends_with("Attribute"));
        let Some(path) =
            at(&format!("{verb}Attribute")).or_else(|| at(verb).filter(held))
        else {
            return Attribute::Outside;
        };
        if Self::in_framework(rule, &path) {
            return Attribute::Outside;
        }
        let is = |b: &str| names(b.strip_suffix("Attribute").unwrap_or(b));
        if self.derives(Some(rule), &path, &is) {
            Attribute::Derived
        } else {
            Attribute::Own
        }
    }
}

fn root(rule: &FrameworkRule, node: &CallableNode, evidence: String) -> FrameworkEntry {
    FrameworkEntry {
        framework: rule.id.clone(),
        kind: rule.kind,
        shape: EntryShape::BaseType,
        route: String::new(),
        target: node.id,
        target_name: node.qualified_name.clone(),
        evidence,
        file: node.file,
        site_line: node.start_line,
        node: false,
    }
}

/// Root marks on the constructors a harness runs: of each class a test of
/// `entries` is declared in or inherited by, and of the type argument of
/// each `IClassFixture<T>` (`rules::fixture_interfaces`).
pub(super) fn match_test_classes(
    graph: &Graph,
    scope: &CsScope<'_>,
    rule: &FrameworkRule,
    entries: &mut Vec<FrameworkEntry>,
) {
    if !rules::constructs_test_classes(&rule.id, &rule.language) {
        return;
    }
    let tested: HashSet<String> = entries
        .iter()
        .filter_map(|e| scope.types.owner_path(e.file, &e.target_name))
        .collect();
    let mut fixtures: HashSet<String> = HashSet::new();
    let interfaces = rules::fixture_interfaces(&rule.id, &rule.language);
    if !interfaces.is_empty() {
        for (b, file) in scope.written.values().flatten() {
            if interfaces.contains(&bare(b))
                && let Some((_, arg)) = b.split_once('<')
                && let Some(arg) = arg.trim_end().strip_suffix('>')
                && let Some(t) = scope.named(*file, FILE_END, None, arg)
            {
                fixtures.insert(t);
            }
        }
    }
    if tested.is_empty() && fixtures.is_empty() {
        return;
    }
    for node in graph.callables.values() {
        if node.language != rule.language
            || node.synthetic
            || node.kind != CallableKind::Constructor
            || node.vis == cgg_core::Vis::Private
        {
            continue;
        }
        let Some(class) = scope.types.owner_path(node.file, &node.qualified_name) else {
            continue;
        };
        let what = if tested.contains(&class)
            || scope
                .types
                .ancestors(&class)
                .iter()
                .any(|a| tested.contains(*a))
        {
            "constructs a test class"
        } else if fixtures.contains(&class) {
            "constructs a fixture"
        } else {
            continue;
        };
        entries.push(root(rule, node, what.to_string()));
    }
}

/// Root marks on the overrides `rules::outside_override_prefix` names.
pub(super) fn match_outside_overrides(
    graph: &Graph,
    idx: &BaseTypeIndex,
    rule: &FrameworkRule,
    evidence: &Detection,
    out: &mut Vec<FrameworkEntry>,
) {
    let Some(prefix) = rules::outside_override_prefix(&rule.id, &rule.language) else {
        return;
    };
    for node in graph.callables.values() {
        if node.language == rule.language
            && node.simple_name.starts_with(prefix)
            && idx
                .outside_overrides
                .contains(&(node.file, node.start_byte))
            && evidence.file_carries(&rule.id, &rule.language, node.file)
        {
            out.push(root(
                rule,
                node,
                format!(
                    "overrides `{}` of a type outside the tree",
                    node.simple_name
                ),
            ));
        }
    }
}

/// The most behaviours one `SendMessage` name may reach: past it the name
/// says nothing about which.
const MESSAGE_CAP: usize = 8;

/// The Unity base classes whose instances receive messages.
const BEHAVIOURS: &[&str] = &["MonoBehaviour", "NetworkBehaviour"];

/// `Via::Dispatch("unity-message")` edges at `low` from a call naming a
/// method in a string to that method. `Invoke("M", t)`,
/// `InvokeRepeating` and `StartCoroutine("M")` look `M` up on the calling
/// behaviour: the class written in and those it inherits, else the
/// classes deriving it. `SendMessage("M")` and its kin reach every
/// behaviour of some object that has an `M`.
pub fn unity_message_edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let sites: Vec<(&FileFacts, &cgg_core::ViewRef)> = facts
        .iter()
        .filter(|f| f.language == "csharp")
        .flat_map(|f| f.view_refs.iter().map(move |v| (f, v)))
        .filter(|(_, v)| v.kind == UNITY_MESSAGE_KIND)
        .collect();
    if sites.is_empty() {
        return Vec::new();
    }
    let scope = CsScope::build(facts);
    let wanted: HashSet<&str> = sites.iter().map(|(_, v)| v.name.as_str()).collect();
    // Method name -> (declaring class, method), and each file's callables.
    let mut methods: BTreeMap<&str, BTreeMap<String, Vec<CallableId>>> = BTreeMap::new();
    let mut by_file: HashMap<FileId, Vec<&CallableNode>> = HashMap::new();
    let files: HashSet<FileId> = sites.iter().map(|(f, _)| f.file).collect();
    for c in graph.callables.values() {
        if c.language != "csharp" || c.synthetic {
            continue;
        }
        if files.contains(&c.file) {
            by_file.entry(c.file).or_default().push(c);
        }
        if c.kind == CallableKind::Method
            && wanted.contains(c.simple_name.as_str())
            && let Some(class) = scope.types.owner_path(c.file, &c.qualified_name)
        {
            methods
                .entry(c.simple_name.as_str())
                .or_default()
                .entry(class)
                .or_default()
                .push(c.id);
        }
    }
    let behaviour = |path: &str| scope.derives(None, path, &|b| BEHAVIOURS.contains(&b));
    let resolver = ResolverId::new("unity-dispatch");
    let mut seen: BTreeSet<(CallableId, CallableId, u32)> = BTreeSet::new();
    let mut out = Vec::new();
    for (f, v) in sites {
        let Some(caller) = by_file.get(&f.file).and_then(|cs| {
            cs.iter()
                .filter(|c| c.start_byte <= v.site_byte && v.site_byte < c.end_byte)
                .min_by_key(|c| (c.end_byte - c.start_byte, c.start_byte))
        }) else {
            continue;
        };
        let Some(having) = methods.get(v.name.as_str()) else {
            continue;
        };
        let targets: Vec<CallableId> = if v.detail == "own" {
            let Some(class) = scope.types.owner_path(f.file, &caller.qualified_name)
            else {
                continue;
            };
            if !behaviour(&class) {
                continue;
            }
            let own = std::iter::once(class.as_str())
                .chain(scope.types.ancestors(&class))
                .find_map(|c| having.get(c));
            match own {
                Some(ids) => ids.clone(),
                None => having
                    .iter()
                    .filter(|(c, _)| scope.types.ancestors(c).contains(&class.as_str()))
                    .flat_map(|(_, ids)| ids.iter().copied())
                    .collect(),
            }
        } else {
            having
                .iter()
                .filter(|(c, _)| behaviour(c))
                .flat_map(|(_, ids)| ids.iter().copied())
                .collect()
        };
        if targets.len() > MESSAGE_CAP {
            continue;
        }
        for dst in targets {
            if seen.insert((caller.id, dst, v.site_byte)) {
                out.push(CallEdge {
                    src: caller.id,
                    dst,
                    site_line: v.site_line,
                    site_byte: v.site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dispatch("unity-message".into()),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    out
}
