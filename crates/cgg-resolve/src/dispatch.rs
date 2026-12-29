//! Interface / trait dynamic-dispatch fan-out (Issue 3).
//!
//! A call through an abstract interface (`dyn Trait`, an interface
//! reference, a generic bound) resolves exactly to the interface's
//! method *declaration* — that edge is precise and is emitted by the
//! normal resolvers. What the declaration cannot tell a reader is *which
//! concrete implementation runs*. This stage adds the conservative
//! one-to-many answer: from each trait/interface method declaration, a
//! `Via::Dynamic` (low-confidence) edge to every concrete implementation
//! of that method.
//!
//! These edges over-approximate (a given call site reaches at most one
//! implementation at runtime), so they are tagged `Dynamic` and gated
//! behind `--dynamic-dispatch` at the driver. No flow analysis is
//! performed — the implements-relationship is read straight off
//! `CallableNode::trait_impl_target`, which the driver fills in from the
//! `<Type as Trait>::method` qualified-name form (Rust). Python class
//! inheritance is a separate pass (`inheritance_fanout`) over
//! `DefRecord::base_types`; it must not write `trait_impl_target`, or
//! `fanout` would emit declaration→override edges for every language
//! that records bases, including non-virtual C++ methods.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};

use cgg_core::facts::DefVariant;
use cgg_core::{
    DefRecord, FileFacts,
    graph::{CallEdge, Confidence, Graph, Via},
    ids::{CallableId, ResolverId},
};

use crate::class_scope::OUTSIDE_BASE;
use crate::names::owner_from_qn;

/// Produce declaration → implementation fan-out edges for every trait
/// method that has both a declaration node and one or more concrete
/// implementations. Pure over the graph; emits no edge when a trait has
/// no implementations or no visible declaration.
pub fn fanout(graph: &Graph) -> Vec<CallEdge> {
    let resolver = ResolverId::new("dispatch:fanout");

    // (language, trait, method) -> concrete implementation method ids.
    let mut impls: HashMap<(String, String, String), Vec<CallableId>> = HashMap::new();
    // (language, owner, method) -> a declaration id. A trait method
    // declaration's owner segment *is* the trait name, so the keys align
    // with the `impls` keys above.
    let mut decls: HashMap<(String, String, String), CallableId> = HashMap::new();

    for c in graph.callables.values() {
        // Clojure: a `defmulti` and its `defmethod`s name the multimethod;
        // the `defmulti` is the one whose qualified name it is.
        if let Some(m) = c
            .attributes
            .iter()
            .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_MULTIMETHOD_ATTR))
        {
            let key = (c.language.clone(), m.to_string(), String::new());
            if c.qualified_name == m {
                decls.entry(key).or_insert(c.id);
            } else {
                impls.entry(key).or_default().push(c.id);
            }
            continue;
        }
        // Clojure: a protocol method's declaration and implementations name
        // their protocol (`protocol:P`); the declaration is `abstract`.
        if let Some(p) = c
            .attributes
            .iter()
            .find_map(|a| a.strip_prefix(cgg_core::CLOJURE_PROTOCOL_ATTR))
        {
            // An implementation's simple name is `Type.m`.
            let method = c.simple_name.rsplit('.').next().unwrap_or(&c.simple_name);
            let key = (c.language.clone(), p.to_string(), method.to_string());
            if c.attributes.iter().any(|a| a == "abstract") {
                decls.entry(key).or_insert(c.id);
            } else {
                impls.entry(key).or_default().push(c.id);
            }
            continue;
        }
        if let Some(tr) = &c.trait_impl_target {
            impls
                .entry((c.language.clone(), tr.clone(), c.simple_name.clone()))
                .or_default()
                .push(c.id);
        } else if let Some(owner) = owner_from_qn(&c.qualified_name) {
            decls
                .entry((c.language.clone(), owner.to_string(), c.simple_name.clone()))
                .or_insert(c.id);
        }
    }

    let mut edges = Vec::new();
    // Sorted. `impls` is a HashMap, and Rust's `RandomState` reseeds per
    // process, so iterating it directly emitted the fan-out edges in a
    // different order on every run — a nondeterministic graph whenever
    // `--dynamic-dispatch` was on, which `--dead-code` force-enables.
    // The edge SET was always correct; only the order varied, which is
    // exactly the kind of defect a byte-diff catches and a spot check
    // does not.
    let mut keys: Vec<&(String, String, String)> = impls.keys().collect();
    keys.sort_unstable();
    for key in keys {
        let impl_ids = &impls[key];
        let Some(&decl) = decls.get(key) else {
            continue;
        };
        // Anchor every fan-out edge at the declaration's own location.
        // Each edge has a distinct `dst`, so `dedup_edges` (keyed on
        // src+dst+site_byte) preserves them all.
        let (site_line, site_byte) = graph
            .callables
            .get(&decl)
            .map(|n| (n.start_line, n.start_byte))
            .unwrap_or((0, 0));
        for &impl_id in impl_ids {
            if impl_id == decl {
                continue;
            }
            edges.push(CallEdge {
                src: decl,
                dst: impl_id,
                site_line,
                site_byte,
                confidence: Confidence::Low,
                via: Via::Dynamic,
                resolver: resolver.clone(),
                weight: 1,
                uncertain: None,
                removed: false,
            });
        }
    }
    edges
}

/// Languages whose methods dispatch on the runtime type of the receiver,
/// so a call that lands on a base class's or interface's method may run
/// a same-named method of a class below it. Each records its classes'
/// bases (`DefRecord::base_types`, and `FileFacts::classes` where the
/// plugin writes them). Not C++ — its methods are virtual only when
/// declared so, which `cpp_virtual_dispatch` reads — and not Rust, whose
/// implementations name their trait (`fanout`). Objective-C reads its
/// superclasses and adopted protocols from view refs instead
/// ([`objc_class_records`], headers included), and a protocol requirement
/// is the protocol's member ([`objc_protocol_members`]).
pub(crate) const INHERITANCE_LANGS: &[&str] = &[
    "python",
    "java",
    "apex",
    "csharp",
    "kotlin",
    "scala",
    "groovy",
    "typescript",
    "javascript",
    "swift",
    "dart",
    "php",
    "ruby",
    "solidity",
    "ql",
    "objc",
    "fsharp",
];

/// Every class, category and protocol relation the Objective-C view refs
/// of `f` write (`cgg_lang::plugins::objc::interface_decls`): a class (a
/// category adds to its class) with its superclass and adopted
/// protocols, a protocol with the protocols it extends. An `.m`/`.mm`
/// file records them, and so does a `.h` header the C or C++ plugin
/// extracted, whose relations are the class's when its `@interface` lives
/// there. The list is in source order, one entry per declaration.
pub(crate) fn objc_class_records(f: &FileFacts) -> Vec<(String, Vec<String>)> {
    use cgg_lang::plugins::objc::{OBJC_CLASS_KIND, OBJC_PROTOCOL_KIND};
    if !matches!(f.language.as_str(), "objc" | "c" | "cpp") {
        return Vec::new();
    }
    f.view_refs
        .iter()
        .filter(|v| v.kind == OBJC_CLASS_KIND || v.kind == OBJC_PROTOCOL_KIND)
        .map(|v| {
            let bases = v
                .detail
                .lines()
                .filter_map(|l| l.strip_prefix("super ").or(l.strip_prefix("adopts ")))
                .map(str::to_string)
                .collect();
            (v.name.clone(), bases)
        })
        .collect()
}

/// `(class, superclass)` of every Objective-C `@interface` whose
/// superclass `f` writes, headers included; the adopted protocols of
/// [`objc_class_records`] are left out.
pub(crate) fn objc_superclasses(f: &FileFacts) -> impl Iterator<Item = (&str, &str)> {
    f.view_refs
        .iter()
        .filter(|v| v.kind == cgg_lang::plugins::objc::OBJC_CLASS_KIND)
        .flat_map(|v| {
            v.detail
                .lines()
                .filter_map(|l| l.strip_prefix("super "))
                .map(|b| (v.name.as_str(), b))
        })
}

/// `(start byte, protocol)` of every Objective-C protocol requirement `f`
/// records.
pub(crate) fn objc_protocol_members(f: &FileFacts) -> impl Iterator<Item = (u32, &str)> {
    f.view_refs
        .iter()
        .filter(move |v| {
            f.language == "objc"
                && v.kind == cgg_lang::plugins::objc::OBJC_PROTOCOL_MEMBER_KIND
        })
        .map(|v| (v.site_byte, v.name.as_str()))
}

/// Languages whose plugin records every class with exactly its own bases
/// (`FileFacts::classes`). For them a method record's `base_types` is
/// not read into its owner's bases: a Java anonymous class body's
/// methods carry the anonymous class's base, which the enclosing class
/// does not have, and so do the members of a Kotlin object expression
/// (`object : PagingSource<…>() { … }`).
pub(crate) const CLASS_RECORDS_ARE_EXACT: &[&str] = &["java", "apex", "csharp", "kotlin"];

/// Every class the analyzed tree declares and the bases each names, per
/// language, keyed by bare class name (the form a qualified name's owner
/// segment and a base list both reduce to). Same-named classes in
/// different packages share a key; their bases are unioned, which can
/// only add an ancestor — the over-approximating direction, for a pass
/// whose edges only ever mark code live.
pub(crate) struct ClassHierarchy {
    /// (language, class) -> bases, filtered of trivial roots, sorted.
    bases: HashMap<(String, String), Vec<String>>,
    /// (language, class) for every class declared in the tree: a class
    /// record, or the owner of a method definition.
    declared: std::collections::HashSet<(String, String)>,
    /// (file, def start) -> the bases the anonymous class body the
    /// definition is a member of is written with. The class around it,
    /// which its qualified name gives, does not have them.
    unnamed: HashMap<(cgg_core::FileId, u32), Vec<String>>,
    /// Memoized [`ClassHierarchy::ancestors`]: dead-code asks for the same
    /// class's chain once per finding and per unresolved site.
    /// Keyed language → class, so a hit allocates nothing.
    #[allow(clippy::type_complexity)]
    memo: std::cell::RefCell<HashMap<String, HashMap<String, std::rc::Rc<Vec<String>>>>>,
}

impl ClassHierarchy {
    #[cfg(test)]
    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        Self::build_with(facts, None)
    }

    /// Every class with its bases by bare name, a base that names a type outside the tree
    /// marked ([`OUTSIDE_BASE`]) where the tree declares an unrelated class
    /// of its name.
    pub(crate) fn build_scoped(graph: &Graph, facts: &[FileFacts]) -> Self {
        let vocab = crate::heads::WorkspaceVocab::build(graph, facts);
        let links = crate::class_scope::BaseLinks::read(facts, &vocab);
        Self::build_with(facts, links.as_ref())
    }

    fn build_with(
        facts: &[FileFacts],
        links: Option<&crate::class_scope::BaseLinks>,
    ) -> Self {
        let mut bases: HashMap<(String, String), Vec<String>> = HashMap::new();
        let mut declared: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        let mut unnamed: HashMap<(cgg_core::FileId, u32), Vec<String>> = HashMap::new();
        for f in facts {
            let java = f.language == "java";
            if !java && f.anonymous_bodies.is_empty() {
                continue;
            }
            let recorded: HashMap<u32, &[String]> = f
                .anonymous_bodies
                .iter()
                .flat_map(|b| b.members.iter().map(|m| (*m, b.bases.as_slice())))
                .collect();
            for d in &f.definitions {
                let of_java = || {
                    let l = links.filter(|_| java)?;
                    l.in_anonymous_class(f.file, d.start_byte)
                        .then_some(d.base_types.as_slice())
                };
                let Some(written) = recorded.get(&d.start_byte).copied().or_else(of_java)
                else {
                    continue;
                };
                // A type outside the tree with a namesake in it is marked
                // here too: no class record of the file may write it.
                let stem = |b: &String| {
                    let s = links
                        .and_then(|l| l.alias_of(&f.language, f.file, b))
                        .unwrap_or_else(|| type_stem(b));
                    let outside = links.is_some_and(|l| {
                        let owner = l.def_key(f.file, d.start_byte);
                        matches!(
                            l.place(&f.language, f.file, owner, &d.qualified_name, b),
                            crate::class_scope::Placed::Elsewhere
                        )
                    });
                    if outside {
                        format!("{OUTSIDE_BASE}{s}")
                    } else {
                        s.to_string()
                    }
                };
                let bases = written.iter().map(stem).collect();
                unnamed.insert((f.file, d.start_byte), bases);
            }
        }
        let mut add =
            |lang: &str, file: cgg_core::FileId, owner: &str, list: &[String]| {
                let slot = bases
                    .entry((lang.to_string(), owner.to_string()))
                    .or_default();
                for b in list {
                    let s = links
                        .and_then(|l| l.alias_of(lang, file, b))
                        .unwrap_or_else(|| type_stem(b));
                    // Keep a base whose short name IS the owner's
                    // (`class Container extends Impl::Container`): it is a
                    // different class, and dropping it ends the chain.
                    if is_inheritable_base(lang, s)
                        && (s != owner || lang == "ql")
                        && !slot.iter().any(|x| x == s)
                    {
                        if links.is_some_and(|l| l.is_outside(file, b)) {
                            slot.push(format!("{OUTSIDE_BASE}{s}"));
                        } else {
                            slot.push(s.to_string());
                        }
                    }
                }
            };
        for f in facts {
            for (class, list) in objc_class_records(f) {
                if looks_like_type("objc", &class) {
                    declared.insert(("objc".to_string(), class.clone()));
                    add("objc", f.file, &class, &list);
                }
            }
            if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
                continue;
            }
            // Every class the plugin saw, including `class Middle(Base):
            // pass`. A bodiless class has no method record, so seeding
            // from definitions alone would end the chain at it and
            // `Leaf.run` would never link to `Base.run`.
            for c in &f.classes {
                let name = type_stem(&c.class_qn);
                if !looks_like_type(&f.language, name) {
                    continue;
                }
                declared.insert((f.language.clone(), name.to_string()));
                add(&f.language, f.file, name, &c.base_types);
            }
            for d in &f.definitions {
                let Some(owner) = owner_from_qn(&d.qualified_name) else {
                    continue;
                };
                let owner = type_stem(owner);
                if !looks_like_type(&f.language, owner) {
                    continue;
                }
                declared.insert((f.language.clone(), owner.to_string()));
                if !d.base_types.is_empty()
                    && !CLASS_RECORDS_ARE_EXACT.contains(&f.language.as_str())
                    && unnamed.get(&(f.file, d.start_byte)) != Some(&d.base_types)
                {
                    add(&f.language, f.file, owner, &d.base_types);
                }
            }
        }
        for v in bases.values_mut() {
            v.sort();
        }
        ClassHierarchy {
            bases,
            declared,
            unnamed,
            memo: Default::default(),
        }
    }

    /// The bases of the anonymous class body the definition at
    /// `(file, start)` is a member of, by bare name, one outside the tree
    /// marked ([`OUTSIDE_BASE`]).
    pub(crate) fn unnamed_bases(
        &self,
        file: cgg_core::FileId,
        start: u32,
    ) -> Option<&[String]> {
        self.unnamed.get(&(file, start)).map(Vec::as_slice)
    }

    /// The ancestors of `owner`, breadth first, bounded (depth 8) and
    /// cycle-safe. Includes ancestors the tree does not declare.
    pub(crate) fn ancestors(
        &self,
        language: &str,
        owner: &str,
    ) -> std::rc::Rc<Vec<String>> {
        if let Some(v) = self.memo.borrow().get(language).and_then(|m| m.get(owner)) {
            return v.clone();
        }
        let mut v = walk_bases(language, owner, &self.bases);
        v.retain(|a| a != owner);
        let v = std::rc::Rc::new(v);
        self.memo
            .borrow_mut()
            .entry(language.to_string())
            .or_default()
            .insert(owner.to_string(), v.clone());
        v
    }

    /// Whether the tree declares a class of this name.
    pub(crate) fn declares(&self, language: &str, class: &str) -> bool {
        self.declared
            .contains(&(language.to_string(), class.to_string()))
    }

    /// (language, base) -> the classes naming it as a base, sorted.
    pub(crate) fn derived_index(&self) -> HashMap<(String, String), Vec<String>> {
        let mut out: HashMap<(String, String), Vec<String>> = HashMap::new();
        for ((lang, owner), bases) in &self.bases {
            for b in bases {
                out.entry((lang.clone(), b.clone()))
                    .or_default()
                    .push(owner.clone());
            }
        }
        for v in out.values_mut() {
            v.sort();
            v.dedup();
        }
        out
    }
}

/// Class inheritance as declaration → override fan-out.
///
/// `class Child(Parent): def foo` is the same shape as a Rust trait
/// impl: a call that resolves to `Parent.foo` may run `Child.foo` at
/// runtime. Immediate bases are not enough — `class C(B): def foo`
/// still overrides `A.foo` when `B` does not define `foo` — so this
/// walks the recorded bases (bounded, cyclic-safe) and emits a
/// `Via::Dynamic` edge from every ancestor method of the same name.
/// Java, C#, Kotlin, Scala, TypeScript and the other
/// [`INHERITANCE_LANGS`] dispatch the same way, interfaces included: an
/// `implements Shape` class's `draw` runs for a call typed `Shape.draw`.
///
/// Classes are keyed by where they are declared and each base is
/// resolved through its file's scopes and imports
/// ([`crate::class_scope`]), so two unrelated same-named classes in
/// different packages, namespaces or modules do not share subclasses.
/// A pair whose parameter lists prove the child cannot override the
/// parent is dropped: by erasure in Java, by parameter count in the
/// languages that overload by it ([`ARITY_OVERRIDE_LANGS`]).
///
/// Nested functions, constructors, static methods (outside Python, whose
/// `@staticmethod` is still looked up through `self`) and trivial bases
/// (`object`, `Exception`, …) are skipped: those are not virtual
/// overrides in the sense dead-code cares about.
pub fn inheritance_fanout(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    inheritance_fanout_named(graph, facts, None)
}

/// [`inheritance_fanout`] restricted to overrides of the given
/// `(language, simple name)` pairs. Every edge it returns is one
/// [`inheritance_fanout`] returns, and every edge of the full pass whose
/// declaration carries one of those names is returned, because an edge
/// links a declaration to an override of the same simple name. A caller
/// that needs the overrides of a few declarations (a framework entry on
/// an abstract member) pays for those names only, not for an ancestor
/// walk from every method of the run.
pub fn inheritance_fanout_named(
    graph: &Graph,
    facts: &[FileFacts],
    names: Option<&HashSet<(&str, &str)>>,
) -> Vec<CallEdge> {
    let wanted = |lang: &str, name: &str| names.is_none_or(|n| n.contains(&(lang, name)));
    let resolver = ResolverId::new("dispatch:inheritance");

    let mut by_span: HashMap<(cgg_core::ids::FileId, u32), CallableId> = HashMap::new();
    for c in graph.callables.values() {
        if c.synthetic {
            continue;
        }
        by_span.insert((c.file, c.start_byte), c.id);
    }

    let hierarchy = crate::class_scope::QualifiedHierarchy::build(facts);

    let mut by_owner_method: HashMap<(&str, &str, Cow<str>), Vec<CallableId>> =
        HashMap::new();
    for f in facts {
        if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
            continue;
        }
        // An anonymous class body's method is keyed by the class around it, and
        // nothing extends an anonymous class, so it is no parent.
        for d in f.definitions.iter().filter(|d| {
            !d.is_nested_fn() && !hierarchy.in_anonymous_class(f.file, d.start_byte)
        }) {
            let (Some(&id), Some(key)) = (
                by_span.get(&(f.file, d.start_byte)),
                hierarchy.def_key(f.file, d.start_byte),
            ) else {
                continue;
            };
            let slot = by_owner_method
                .entry((
                    f.language.as_str(),
                    key,
                    method_key(&f.language, &d.simple_name),
                ))
                .or_default();
            if !slot.contains(&id) {
                slot.push(id);
            }
        }
    }

    let mut edges = Vec::new();
    let mut seen: BTreeSet<(CallableId, CallableId)> = BTreeSet::new();
    for f in facts {
        if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
            continue;
        }
        let lang = f.language.as_str();
        for d in &f.definitions {
            let own_bases = hierarchy.has_own_bases(f.file, d.start_byte);
            if !wanted(lang, &d.simple_name)
                || !(is_override_candidate(lang, d)
                    || own_bases && is_anonymous_member(d))
            {
                continue;
            }
            let Some(&child) = by_span.get(&(f.file, d.start_byte)) else {
                continue;
            };
            // The class's ancestors, or the bases an anonymous class body
            // is written with and theirs.
            let mut up: Vec<String> = if own_bases {
                Vec::new()
            } else {
                let Some(owner) = hierarchy.def_key(f.file, d.start_byte) else {
                    continue;
                };
                hierarchy.ancestors(lang, owner).to_vec()
            };
            for a in hierarchy.method_ancestors(lang, f.file, d.start_byte) {
                if !up.contains(&a) {
                    up.push(a);
                }
            }
            for ancestor in up {
                let Some(parents) = by_owner_method.get(&(
                    lang,
                    ancestor.as_str(),
                    method_key(lang, &d.simple_name),
                )) else {
                    continue;
                };
                for &parent in parents {
                    if parent == child || seen.contains(&(parent, child)) {
                        continue;
                    }
                    let Some(p) = graph.callables.get(&parent) else {
                        continue;
                    };
                    if overrides_are_incompatible(
                        lang,
                        &d.simple_name,
                        &d.signature_hint,
                        &p.signature_hint,
                    ) {
                        continue;
                    }
                    seen.insert((parent, child));
                    edges.push(CallEdge {
                        src: parent,
                        dst: child,
                        site_line: p.start_line,
                        site_byte: p.start_byte,
                        confidence: Confidence::Low,
                        via: Via::Dynamic,
                        resolver: resolver.clone(),
                        weight: 1,
                        uncertain: None,
                        removed: false,
                    });
                }
            }
        }
    }
    edges.sort_by_key(|e| (e.src, e.dst, e.site_byte));
    edges
}

/// Languages where a member overrides only one whose parameter list
/// takes the same arguments, so two lists that accept no common count
/// prove a pair is two overloads, not an override. Java is judged by
/// erasure instead. Not TypeScript (a method taking fewer parameters
/// implements one taking more, and overload signatures differ in count),
/// nor the languages with no overloading by parameter list (Python,
/// JavaScript, PHP, Ruby, Dart), where any same-named member replaces
/// the base's.
pub(crate) const ARITY_OVERRIDE_LANGS: &[&str] = &[
    "apex", "kotlin", "csharp", "scala", "groovy", "swift", "solidity",
];

/// Whether two signatures prove their methods cannot override each
/// other. Java: their parameter lists both read and differ in count or
/// in a parameter's erasure with proof of a distinct type; `false` —
/// still possible — when either list is unreadable, or a position
/// differs only between bare names, which a type variable may be
/// substituted to. [`ARITY_OVERRIDE_LANGS`]: the counts the two lists
/// accept (defaults and varargs read) do not meet.
fn overrides_are_incompatible(
    language: &str,
    name: &str,
    child: &str,
    parent: &str,
) -> bool {
    if language == "objc" {
        // One selector, of one kind (instance or class method).
        return !cgg_core::objc::same_selector(child, parent);
    }
    if ARITY_OVERRIDE_LANGS.contains(&language) {
        // A member with no parameter list of its own (a Scala paren-less
        // `def`, a property) has a signature whose first parenthesis is in
        // its body; it proves nothing.
        return names_param_list(child, name)
            && names_param_list(parent, name)
            && crate::type_hints::arity_ranges_disjoint(child, parent);
    }
    if language != "java" {
        return false;
    }
    let (Some(child), Some(parent)) = (
        crate::type_hints::java_param_erasures(child),
        crate::type_hints::java_param_erasures(parent),
    ) else {
        return false;
    };
    if child.len() != parent.len() {
        return true;
    }
    child
        .iter()
        .zip(parent.iter())
        .any(|(c, p)| c.text != p.text && c.proves_distinct(p))
}

/// Whether `sig` writes `name` (its last segment) followed by a
/// parameter list, type parameters (`<…>`, `[…]`) allowed between.
fn names_param_list(sig: &str, name: &str) -> bool {
    let name = name.rsplit(['.', ':']).next().unwrap_or(name);
    if name.is_empty() {
        return false;
    }
    let is_ident = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let mut from = 0;
    while let Some(i) = sig[from..].find(name) {
        let at = from + i;
        from = at + name.len();
        if sig[..at].chars().next_back().is_some_and(is_ident) {
            continue;
        }
        let mut rest = sig[from..].trim_start();
        if rest.starts_with(is_ident) {
            continue;
        }
        for (open, close) in [('<', '>'), ('[', ']')] {
            if rest.starts_with(open) {
                let mut depth = 0usize;
                let mut end = None;
                for (j, c) in rest.char_indices() {
                    if c == open {
                        depth += 1;
                    } else if c == close {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(j + c.len_utf8());
                            break;
                        }
                    }
                }
                match end {
                    Some(e) => rest = rest[e..].trim_start(),
                    None => return false,
                }
            }
        }
        if rest.starts_with('(') {
            return true;
        }
    }
    false
}

/// The Scala and Dart plugins record every function as a free function,
/// members of a class, object, trait or mixin included; the owner segment
/// of the qualified name is what makes one a member.
pub(crate) fn free_variant_is_member(language: &str) -> bool {
    matches!(language, "scala" | "dart")
}

/// Whether a definition can override a same-named member of a base.
///
/// Bases are walked from the owner's class record too, so a method
/// whose own record carries no bases still qualifies when its class
/// has some.
pub(crate) fn is_override_candidate(language: &str, d: &DefRecord) -> bool {
    if matches!(
        d.variant,
        DefVariant::Constructor
            | DefVariant::Destructor
            | DefVariant::NamedLambda
            | DefVariant::NamedClosure
    ) {
        return false;
    }
    if d.variant == DefVariant::FreeFunction && !free_variant_is_member(language) {
        return false;
    }
    // A static member hides rather than overrides, except in Python,
    // where `self.m()` still looks a `@staticmethod` up on the instance.
    // Objective-C class methods are looked up on the class object at run
    // time, so a subclass's `+m` overrides its superclass's.
    if d.variant == DefVariant::StaticMethod && !matches!(language, "python" | "objc") {
        return false;
    }
    // A C# or Apex accessor is named for its keyword (`get`/`set`), not its
    // property: two same-named accessors say nothing about each other.
    if d.variant == DefVariant::Property && matches!(language, "csharp" | "apex") {
        return false;
    }
    if matches!(d.simple_name.as_str(), "__init__" | "__new__" | "__del__") {
        return false;
    }
    owner_from_qn(&d.qualified_name)
        .is_some_and(|o| looks_like_type(language, type_stem(o)))
}

/// [`is_override_candidate`] for a member of an anonymous class body,
/// whose qualified name may say nothing of a type (`go` in a Kotlin
/// top-level `object : Job { override fun go() … }`).
fn is_anonymous_member(d: &DefRecord) -> bool {
    matches!(
        d.variant,
        DefVariant::FreeFunction
            | DefVariant::InherentMethod
            | DefVariant::TraitMethod
            | DefVariant::Property
    )
}

fn walk_bases(
    language: &str,
    start: &str,
    by_class_bases: &HashMap<(String, String), Vec<String>>,
) -> Vec<String> {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut out = Vec::new();
    let mut frontier: Vec<String> = by_class_bases
        .get(&(language.to_string(), start.to_string()))
        .cloned()
        .unwrap_or_default();
    for _ in 0..8 {
        if frontier.is_empty() {
            break;
        }
        let mut next = Vec::new();
        for t in frontier {
            if !seen.insert(t.clone()) {
                continue;
            }
            out.push(t.clone());
            if let Some(parents) = by_class_bases.get(&(language.to_string(), t)) {
                next.extend(parents.iter().cloned());
            }
        }
        frontier = next;
    }
    out
}

pub(crate) fn type_stem(name: &str) -> &str {
    let s = name.split(['<', '[']).next().unwrap_or(name).trim();
    s.rsplit(['.', ':', '\\']).next().unwrap_or(s)
}

/// An Apex class is as often `lib_Match` as `Match`, and its records name
/// nothing but types.
pub(crate) fn looks_like_type(language: &str, name: &str) -> bool {
    cgg_core::looks_like_type_name(name) || language == "apex" && !name.is_empty()
}

/// A method's name as its language compares it.
fn method_key<'a>(language: &str, name: &'a str) -> Cow<'a, str> {
    if language == "apex" && name.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(name.to_ascii_lowercase())
    } else {
        Cow::Borrowed(name)
    }
}

pub(crate) fn is_inheritable_base(language: &str, name: &str) -> bool {
    looks_like_type(language, name)
        && !matches!(
            name,
            "object"
                | "type"
                | "Enum"
                | "IntEnum"
                | "StrEnum"
                | "ABC"
                | "ABCMeta"
                | "Generic"
                | "Protocol"
                | "TypedDict"
                | "NamedTuple"
                | "Exception"
                | "BaseException"
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::graph::{CallableKind, CallableNode};
    use cgg_core::ids::FileId;

    fn node(id: u32, qn: &str, trait_impl: Option<&str>) -> CallableNode {
        CallableNode {
            id: CallableId::new(id),
            qualified_name: qn.into(),
            simple_name: qn.rsplit("::").next().unwrap_or(qn).into(),
            kind: CallableKind::Method,
            language: "rust".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 1,
            start_byte: id,
            end_byte: id + 1,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: trait_impl.map(|s| s.to_string()),
            ..Default::default()
        }
    }

    #[test]
    fn objc_selectors_read_from_signatures() {
        assert_eq!(
            cgg_core::objc::selector_of("- (void)draw").as_deref(),
            Some("-draw")
        );
        assert_eq!(
            cgg_core::objc::selector_of(
                "- (id)tableView:(UITableView *)t cellForRowAtIndexPath:(NSIndexPath *)p"
            )
            .as_deref(),
            Some("-tableView:cellForRowAtIndexPath:")
        );
        assert_eq!(
            cgg_core::objc::selector_of("+ (instancetype)shared").as_deref(),
            Some("+shared")
        );
        assert_eq!(cgg_core::objc::selector_of("void f(void)"), None);
    }

    #[test]
    fn fans_out_declaration_to_each_impl() {
        let mut g = Graph::new();
        g.add_callable(node(0, "crate::Storage::put", None));
        g.add_callable(node(
            1,
            "crate::<DiskStorage as Storage>::put",
            Some("Storage"),
        ));
        g.add_callable(node(
            2,
            "crate::<MemStorage as Storage>::put",
            Some("Storage"),
        ));
        let edges = fanout(&g);
        assert_eq!(edges.len(), 2);
        assert!(edges.iter().all(|e| e.src == CallableId::new(0)));
        assert!(edges.iter().all(|e| matches!(e.via, Via::Dynamic)));
        let dsts: Vec<u64> = edges.iter().map(|e| e.dst.as_u64()).collect();
        assert!(dsts.contains(&1) && dsts.contains(&2));
    }

    #[test]
    fn no_decl_means_no_fanout() {
        // Implementations exist but the trait declaration is not in the
        // analyzed set — emit nothing rather than guess.
        let mut g = Graph::new();
        g.add_callable(node(
            1,
            "crate::<DiskStorage as Storage>::put",
            Some("Storage"),
        ));
        assert!(fanout(&g).is_empty());
    }

    fn py_node(id: u32, qn: &str, start: u32) -> CallableNode {
        CallableNode {
            id: CallableId::new(id),
            qualified_name: qn.into(),
            simple_name: qn.rsplit('.').next().unwrap_or(qn).into(),
            kind: CallableKind::Method,
            language: "python".into(),
            file: FileId::new(0),
            start_line: 1,
            end_line: 1,
            start_byte: start,
            end_byte: start + 10,
            ..Default::default()
        }
    }

    fn py_def(simple: &str, qn: &str, start: u32, bases: &[&str]) -> DefRecord {
        DefRecord {
            simple_name: simple.into(),
            qualified_name: qn.into(),
            variant: DefVariant::InherentMethod,
            start_byte: start,
            end_byte: start + 10,
            base_types: bases.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    #[test]
    fn python_override_fans_out_from_the_base_method() {
        let mut g = Graph::new();
        g.add_callable(py_node(0, "ops.OperationsBase.generate", 10));
        g.add_callable(py_node(1, "ops.BoreOperation.generate", 40));
        let mut f =
            FileFacts::new(FileId::new(0), std::path::PathBuf::from("ops.py"), "python");
        f.definitions.push(py_def(
            "generate",
            "ops.OperationsBase.generate",
            10,
            &["ABC"],
        ));
        f.definitions.push(py_def(
            "generate",
            "ops.BoreOperation.generate",
            40,
            &["OperationsBase"],
        ));
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].src, CallableId::new(0));
        assert_eq!(edges[0].dst, CallableId::new(1));
        assert!(matches!(edges[0].via, Via::Dynamic));
    }

    #[test]
    fn python_override_walks_past_a_base_that_does_not_define_the_method() {
        let mut g = Graph::new();
        g.add_callable(py_node(0, "ops.A.foo", 10));
        g.add_callable(py_node(1, "ops.B.other", 30));
        g.add_callable(py_node(2, "ops.C.foo", 50));
        let mut f =
            FileFacts::new(FileId::new(0), std::path::PathBuf::from("ops.py"), "python");
        f.definitions
            .push(py_def("foo", "ops.A.foo", 10, &["object"]));
        f.definitions
            .push(py_def("other", "ops.B.other", 30, &["A"]));
        f.definitions.push(py_def("foo", "ops.C.foo", 50, &["B"]));
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].src, CallableId::new(0));
        assert_eq!(edges[0].dst, CallableId::new(2));
    }

    #[test]
    fn python_override_walks_past_a_bodiless_intermediate_class() {
        // `class Middle(Base): pass` has no method record. Its bases
        // come from the class record, or the chain ends at it.
        let mut g = Graph::new();
        g.add_callable(py_node(0, "steps.BaseStep.execute", 10));
        g.add_callable(py_node(1, "steps.ScoreStep.execute", 50));
        let mut f = FileFacts::new(
            FileId::new(0),
            std::path::PathBuf::from("steps.py"),
            "python",
        );
        f.definitions
            .push(py_def("execute", "steps.BaseStep.execute", 10, &[]));
        f.definitions.push(py_def(
            "execute",
            "steps.ScoreStep.execute",
            50,
            &["Middle"],
        ));
        for (qn, bases) in [
            ("steps.BaseStep", vec![]),
            ("steps.Middle", vec!["BaseStep".to_string()]),
            ("steps.ScoreStep", vec!["Middle".to_string()]),
        ] {
            f.classes.push(cgg_core::ClassDecl {
                class_qn: qn.into(),
                base_types: bases,
                line: 1,
            });
        }
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].src, CallableId::new(0));
        assert_eq!(edges[0].dst, CallableId::new(1));
    }

    #[test]
    fn python_nested_function_is_not_an_override() {
        let mut g = Graph::new();
        g.add_callable(py_node(0, "ops.A.foo", 10));
        g.add_callable(py_node(1, "ops.B.foo.foo", 40));
        let mut f =
            FileFacts::new(FileId::new(0), std::path::PathBuf::from("ops.py"), "python");
        f.definitions.push(py_def("foo", "ops.A.foo", 10, &[]));
        f.definitions
            .push(py_def("foo", "ops.B.foo.foo", 40, &["A"]));
        let edges = inheritance_fanout(&g, &[f]);
        assert!(edges.is_empty(), "{edges:?}");
    }

    #[test]
    fn python_underscore_prefixed_class_is_an_override() {
        let mut g = Graph::new();
        g.add_callable(py_node(0, "ui.ToolTipButton.on_mouse_pos", 10));
        g.add_callable(py_node(
            1,
            "ui.PlayProgressBar._MarkerHoverToolTip.on_mouse_pos",
            40,
        ));
        let mut f =
            FileFacts::new(FileId::new(0), std::path::PathBuf::from("ui.py"), "python");
        f.definitions.push(py_def(
            "on_mouse_pos",
            "ui.ToolTipButton.on_mouse_pos",
            10,
            &["Button"],
        ));
        f.definitions.push(py_def(
            "on_mouse_pos",
            "ui.PlayProgressBar._MarkerHoverToolTip.on_mouse_pos",
            40,
            &["ToolTipButton"],
        ));
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(edges[0].src, CallableId::new(0));
        assert_eq!(edges[0].dst, CallableId::new(1));
    }

    #[test]
    fn python_init_is_not_fanned_out() {
        let mut g = Graph::new();
        g.add_callable(py_node(0, "ops.A.__init__", 10));
        g.add_callable(py_node(1, "ops.B.__init__", 40));
        let mut f =
            FileFacts::new(FileId::new(0), std::path::PathBuf::from("ops.py"), "python");
        f.definitions
            .push(py_def("__init__", "ops.A.__init__", 10, &["object"]));
        let mut child = py_def("__init__", "ops.B.__init__", 40, &["A"]);
        child.variant = DefVariant::Constructor;
        f.definitions.push(child);
        assert!(inheritance_fanout(&g, &[f]).is_empty());
    }

    fn lang_node(id: u32, lang: &str, qn: &str, start: u32) -> CallableNode {
        let mut n = py_node(id, qn, start);
        n.language = lang.into();
        n.simple_name = qn.rsplit(['.', ':']).next().unwrap_or(qn).into();
        n
    }

    fn lang_facts(lang: &str, defs: Vec<DefRecord>) -> FileFacts {
        let mut f = FileFacts::new(FileId::new(0), std::path::PathBuf::from("x"), lang);
        if lang == "java" {
            f.packages.push("p".into());
        }
        f.definitions = defs;
        f
    }

    #[test]
    fn java_interface_and_abstract_members_fan_out_to_implementations() {
        let mut g = Graph::new();
        g.add_callable(lang_node(0, "java", "p.Shape.draw", 10));
        g.add_callable(lang_node(1, "java", "p.Square.draw", 40));
        g.add_callable(lang_node(2, "java", "p.Other.draw", 70));
        let mut f = lang_facts(
            "java",
            vec![
                py_def("draw", "p.Shape.draw", 10, &[]),
                py_def("draw", "p.Square.draw", 40, &["Shape"]),
                // Near miss: same name, no relation.
                py_def("draw", "p.Other.draw", 70, &[]),
            ],
        );
        for (qn, bases) in [
            ("p.Shape", &[][..]),
            ("p.Square", &["Shape"][..]),
            ("p.Other", &[][..]),
        ] {
            java_class(&mut f, qn, bases);
        }
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
        assert_eq!(
            (edges[0].src, edges[0].dst),
            (CallableId::new(0), CallableId::new(1))
        );
    }

    #[test]
    fn java_chain_runs_through_a_class_with_no_methods() {
        let mut g = Graph::new();
        g.add_callable(lang_node(0, "java", "p.Base.get", 10));
        g.add_callable(lang_node(1, "java", "p.Leaf.get", 40));
        let mut f = lang_facts(
            "java",
            vec![
                py_def("get", "p.Base.get", 10, &[]),
                py_def("get", "p.Leaf.get", 40, &["Middle"]),
            ],
        );
        for (qn, bases) in [("p.Base", &[][..]), ("p.Leaf", &["Middle"][..])] {
            java_class(&mut f, qn, bases);
        }
        f.classes.push(cgg_core::ClassDecl {
            class_qn: "p.Middle".into(),
            base_types: vec!["Base".into()],
            line: 1,
        });
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edges.len(), 1, "{edges:?}");
    }

    #[test]
    fn static_members_and_csharp_accessors_do_not_override() {
        let mut g = Graph::new();
        g.add_callable(lang_node(0, "java", "p.A.make", 10));
        g.add_callable(lang_node(1, "java", "p.B.make", 40));
        g.add_callable(lang_node(2, "csharp", "N.A.get", 70));
        g.add_callable(lang_node(3, "csharp", "N.B.get", 90));
        let mut st = py_def("make", "p.B.make", 40, &["A"]);
        st.variant = DefVariant::StaticMethod;
        let java = lang_facts("java", vec![py_def("make", "p.A.make", 10, &[]), st]);
        let mut acc = py_def("get", "N.B.get", 90, &["A"]);
        acc.variant = DefVariant::Property;
        let cs = lang_facts("csharp", vec![py_def("get", "N.A.get", 70, &[]), acc]);
        assert!(inheritance_fanout(&g, &[java, cs]).is_empty());
    }

    #[test]
    fn scala_and_dart_members_recorded_as_free_functions_still_override() {
        let mut g = Graph::new();
        g.add_callable(lang_node(0, "scala", "Shape::area", 10));
        g.add_callable(lang_node(1, "scala", "Square::area", 40));
        let mut decl = py_def("area", "Shape::area", 10, &[]);
        decl.variant = DefVariant::TraitMethod;
        let mut imp = py_def("area", "Square::area", 40, &["Shape"]);
        imp.variant = DefVariant::FreeFunction;
        let edges = inheritance_fanout(&g, &[lang_facts("scala", vec![decl, imp])]);
        assert_eq!(edges.len(), 1, "{edges:?}");
    }

    #[test]
    fn cpp_and_rust_are_left_to_their_own_passes() {
        let mut g = Graph::new();
        g.add_callable(lang_node(0, "cpp", "A::f", 10));
        g.add_callable(lang_node(1, "cpp", "B::f", 40));
        let f = lang_facts(
            "cpp",
            vec![
                py_def("f", "A::f", 10, &[]),
                py_def("f", "B::f", 40, &["A"]),
            ],
        );
        assert!(inheritance_fanout(&g, &[f]).is_empty());
    }

    #[test]
    fn hierarchy_reports_declared_and_outside_ancestors() {
        let mut f = lang_facts(
            "java",
            vec![py_def("handle", "p.Ext.handle", 10, &["Handler<String>"])],
        );
        f.classes.push(cgg_core::ClassDecl {
            class_qn: "p.Ext".into(),
            base_types: vec!["Handler<String>".into()],
            line: 1,
        });
        f.classes.push(cgg_core::ClassDecl {
            class_qn: "p.Loop".into(),
            base_types: vec!["Loop".into()],
            line: 1,
        });
        let h = ClassHierarchy::build(&[f]);
        assert_eq!(*h.ancestors("java", "Ext"), vec!["Handler".to_string()]);
        assert!(h.declares("java", "Ext"));
        assert!(!h.declares("java", "Handler"));
        // A class naming itself terminates and is not its own ancestor.
        assert!(h.ancestors("java", "Loop").is_empty());
    }

    // ---- Java: package-qualified identity (C1) ----

    fn java_file(file: u32, pkg: &str, path: &str) -> FileFacts {
        let mut f =
            FileFacts::new(FileId::new(file), std::path::PathBuf::from(path), "java");
        if !pkg.is_empty() {
            f.packages.push(pkg.into());
        }
        f
    }

    fn java_def(
        simple: &str,
        qn: &str,
        start: u32,
        bases: &[&str],
        sig: &str,
    ) -> DefRecord {
        let mut d = py_def(simple, qn, start, bases);
        d.signature_hint = sig.into();
        d
    }

    fn java_class(f: &mut FileFacts, qn: &str, bases: &[&str]) {
        f.classes.push(cgg_core::ClassDecl {
            class_qn: qn.into(),
            base_types: bases.iter().map(|s| s.to_string()).collect(),
            line: 1,
        });
    }

    fn java_node(id: u32, qn: &str, start: u32, sig: &str) -> CallableNode {
        java_node_in(0, id, qn, start, sig)
    }

    fn java_node_in(file: u32, id: u32, qn: &str, start: u32, sig: &str) -> CallableNode {
        let mut n = lang_node(id, "java", qn, start);
        n.file = FileId::new(file);
        n.signature_hint = sig.into();
        n
    }

    fn edge_pairs(edges: &[CallEdge]) -> Vec<(u64, u64)> {
        edges
            .iter()
            .map(|e| (e.src.as_u64(), e.dst.as_u64()))
            .collect()
    }

    #[test]
    fn a_member_without_its_own_parameter_list_is_not_arity_pruned() {
        let parent = "protected def conf: SparkConf = new SparkConf()";
        let child = "override def conf: SparkConf = super.conf .set(A, B.toString)";
        assert!(!overrides_are_incompatible("scala", "conf", child, parent));
        let parent = "def f(a: Int): Int";
        let child = "override def f[T](a: Int, b: Int): Int";
        assert!(overrides_are_incompatible("scala", "f", child, parent));
        let parent = "public virtual string Name => Make(a, b);";
        let child = "public override string Name => \"x\";";
        assert!(!overrides_are_incompatible("csharp", "Name", child, parent));
        assert!(!names_param_list("fun af(x: Int)", "f"));
    }

    #[test]
    fn java_same_named_classes_in_different_packages_do_not_cross() {
        let mut g = Graph::new();
        g.add_callable(java_node_in(1, 0, "billing.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node(1, "billing.Pen.draw", 40, "void draw()"));
        g.add_callable(java_node_in(3, 2, "drawing.Shape.draw", 70, "void draw()"));
        g.add_callable(java_node_in(2, 3, "drawing.Pen.draw", 100, "void draw()"));
        let mut b = java_file(0, "billing", "billing/Pen.java");
        b.definitions.push(java_def(
            "draw",
            "billing.Pen.draw",
            40,
            &["Shape"],
            "void draw()",
        ));
        let mut bs = java_file(1, "billing", "billing/Shape.java");
        bs.definitions.push(java_def(
            "draw",
            "billing.Shape.draw",
            10,
            &[],
            "void draw()",
        ));
        java_class(&mut bs, "billing.Shape", &[]);
        let mut d = java_file(2, "drawing", "drawing/Pen.java");
        d.definitions.push(java_def(
            "draw",
            "drawing.Pen.draw",
            100,
            &["Shape"],
            "void draw()",
        ));
        let mut ds = java_file(3, "drawing", "drawing/Shape.java");
        ds.definitions.push(java_def(
            "draw",
            "drawing.Shape.draw",
            70,
            &[],
            "void draw()",
        ));
        java_class(&mut ds, "drawing.Shape", &[]);
        let files = [b, bs, d, ds];
        let edges = inheritance_fanout(&g, &files);
        assert_eq!(edge_pairs(&edges), vec![(0, 1), (2, 3)], "{edges:?}");
        // The name-filtered pass returns exactly the full pass's edges for
        // the names asked, and none for a name no declaration carries.
        let draw: HashSet<(&str, &str)> = [("java", "draw")].into_iter().collect();
        assert_eq!(
            edge_pairs(&inheritance_fanout_named(&g, &files, Some(&draw))),
            edge_pairs(&edges)
        );
        let other: HashSet<(&str, &str)> = [("java", "paint")].into_iter().collect();
        assert!(inheritance_fanout_named(&g, &files, Some(&other)).is_empty());
    }

    #[test]
    fn java_hierarchy_keeps_both_packages_declared() {
        let mut a = java_file(0, "billing", "billing/Shape.java");
        java_class(&mut a, "billing.Shape", &[]);
        let mut b = java_file(1, "drawing", "drawing/Shape.java");
        java_class(&mut b, "drawing.Shape", &[]);
        let facts = [a, b];
        let q = crate::class_scope::QualifiedHierarchy::build(&facts);
        assert!(q.declares("java", "billing.Shape"));
        assert!(q.declares("java", "drawing.Shape"));
        // The bare-name view dead-code uses still sees the name.
        let h = ClassHierarchy::build(&facts);
        assert!(h.declares("java", "Shape"));
    }

    #[test]
    fn java_imported_base_resolves_to_the_imported_package() {
        // `import q.Shape; class Impl extends Shape` overrides q.Shape,
        // never the same-named p.Shape in its own package.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "q.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node_in(1, 1, "p.Shape.draw", 40, "void draw()"));
        g.add_callable(java_node_in(2, 2, "p.Impl.draw", 70, "void draw()"));
        let mut qs = java_file(0, "q", "q/Shape.java");
        qs.definitions
            .push(java_def("draw", "q.Shape.draw", 10, &[], "void draw()"));
        java_class(&mut qs, "q.Shape", &[]);
        let mut ps = java_file(1, "p", "p/Shape.java");
        ps.definitions
            .push(java_def("draw", "p.Shape.draw", 40, &[], "void draw()"));
        java_class(&mut ps, "p.Shape", &[]);
        let mut imp = java_file(2, "p", "p/Impl.java");
        imp.imports.push(cgg_core::ImportRecord {
            scope: None,
            kind: "import".into(),
            path: "q.Shape".into(),
            alias: "Shape".into(),
            site_line: 1,
            site_byte: 0,
        });
        imp.definitions.push(java_def(
            "draw",
            "p.Impl.draw",
            70,
            &["Shape"],
            "void draw()",
        ));
        java_class(&mut imp, "p.Impl", &["Shape"]);
        let edges = inheritance_fanout(&g, &[qs, ps, imp]);
        assert_eq!(edge_pairs(&edges), vec![(0, 2)], "{edges:?}");
    }

    #[test]
    fn java_default_package_base_resolves() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "Base.draw", 10, "void draw()"));
        g.add_callable(java_node(1, "Child.draw", 40, "void draw()"));
        let mut f = java_file(0, "", "X.java");
        java_class(&mut f, "Base", &[]);
        java_class(&mut f, "Child", &["Base"]);
        f.definitions
            .push(java_def("draw", "Base.draw", 10, &[], "void draw()"));
        f.definitions
            .push(java_def("draw", "Child.draw", 40, &["Base"], "void draw()"));
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_anonymous_body_uses_its_own_base_not_the_enclosing_class() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Task.run", 10, "void run()"));
        g.add_callable(java_node(1, "p.Runner.run", 40, "void run()"));
        let mut f = java_file(0, "p", "p/Runner.java");
        java_class(&mut f, "p.Task", &[]);
        java_class(&mut f, "p.Runner", &[]);
        f.definitions
            .push(java_def("run", "p.Task.run", 10, &[], "void run()"));
        f.definitions
            .push(java_def("run", "p.Runner.run", 40, &["Task"], "void run()"));
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_anonymous_body_may_extend_the_class_it_stands_in() {
        // `interface F { F X = new F() {…}; F Y = new F() {…}; int check(); }`
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.F.check", 90, "int check()"));
        g.add_callable(java_node(1, "p.F.check", 20, "int check()"));
        g.add_callable(java_node(2, "p.F.check", 50, "int check()"));
        let mut f = java_file(0, "p", "p/F.java");
        java_class(&mut f, "p.F", &[]);
        for (start, bases) in [(20, &["F"][..]), (50, &["F"]), (90, &[])] {
            f.definitions.push(java_def(
                "check",
                "p.F.check",
                start,
                bases,
                "int check()",
            ));
        }
        // From the declaration to both bodies, never between the bodies.
        assert_eq!(
            edge_pairs(&inheritance_fanout(&g, &[f])),
            vec![(0, 1), (0, 2)]
        );
    }

    #[test]
    fn java_qualified_base_resolves() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "q.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node_in(2, 1, "p.Impl.draw", 40, "void draw()"));
        let mut qs = java_file(0, "q", "q/Shape.java");
        qs.definitions
            .push(java_def("draw", "q.Shape.draw", 10, &[], "void draw()"));
        let mut imp = java_file(2, "p", "p/Impl.java");
        imp.definitions.push(java_def(
            "draw",
            "p.Impl.draw",
            40,
            &["q.Shape"],
            "void draw()",
        ));
        java_class(&mut imp, "p.Impl", &["q.Shape"]);
        assert_eq!(
            edge_pairs(&inheritance_fanout(&g, &[qs, imp])),
            vec![(0, 1)]
        );
    }

    #[test]
    fn java_unresolved_base_does_not_bind_a_same_named_class_elsewhere() {
        // `class Impl extends Shape` with no `Shape` in p and no import:
        // the base lives outside the tree, so `q.Shape` is not it.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "q.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node_in(2, 1, "p.Impl.draw", 40, "void draw()"));
        let mut qs = java_file(0, "q", "q/Shape.java");
        qs.definitions
            .push(java_def("draw", "q.Shape.draw", 10, &[], "void draw()"));
        let mut imp = java_file(2, "p", "p/Impl.java");
        imp.definitions.push(java_def(
            "draw",
            "p.Impl.draw",
            40,
            &["Shape"],
            "void draw()",
        ));
        java_class(&mut imp, "p.Impl", &["Shape"]);
        assert!(inheritance_fanout(&g, &[qs, imp]).is_empty());
    }

    #[test]
    fn java_ambiguous_on_demand_import_does_not_bind() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "a.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node(1, "b.Shape.draw", 40, "void draw()"));
        g.add_callable(java_node_in(2, 2, "c.Impl.draw", 70, "void draw()"));
        let mut a = java_file(0, "a", "a/Shape.java");
        a.definitions
            .push(java_def("draw", "a.Shape.draw", 10, &[], "void draw()"));
        let mut b = java_file(1, "b", "b/Shape.java");
        b.definitions
            .push(java_def("draw", "b.Shape.draw", 40, &[], "void draw()"));
        let mut c = java_file(2, "c", "c/Impl.java");
        for path in ["a.*", "b.*"] {
            c.imports.push(cgg_core::ImportRecord {
                scope: None,
                kind: "import".into(),
                path: path.into(),
                alias: "*".into(),
                site_line: 1,
                site_byte: 0,
            });
        }
        c.definitions.push(java_def(
            "draw",
            "c.Impl.draw",
            70,
            &["Shape"],
            "void draw()",
        ));
        java_class(&mut c, "c.Impl", &["Shape"]);
        assert!(inheritance_fanout(&g, &[a, b, c]).is_empty());
    }

    #[test]
    fn java_single_on_demand_import_resolves() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "a.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node_in(2, 2, "c.Impl.draw", 70, "void draw()"));
        let mut a = java_file(0, "a", "a/Shape.java");
        a.definitions
            .push(java_def("draw", "a.Shape.draw", 10, &[], "void draw()"));
        let mut c = java_file(2, "c", "c/Impl.java");
        c.imports.push(cgg_core::ImportRecord {
            scope: None,
            kind: "import".into(),
            path: "a.*".into(),
            alias: "*".into(),
            site_line: 1,
            site_byte: 0,
        });
        c.definitions.push(java_def(
            "draw",
            "c.Impl.draw",
            70,
            &["Shape"],
            "void draw()",
        ));
        java_class(&mut c, "c.Impl", &["Shape"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[a, c])), vec![(0, 2)]);
    }

    #[test]
    fn java_nested_base_resolves_through_the_enclosing_scope() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Outer.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node(1, "p.Outer.Inner.draw", 40, "void draw()"));
        let mut f = java_file(0, "p", "p/Outer.java");
        java_class(&mut f, "p.Outer.Shape", &[]);
        f.definitions.push(java_def(
            "draw",
            "p.Outer.Shape.draw",
            10,
            &[],
            "void draw()",
        ));
        f.definitions.push(java_def(
            "draw",
            "p.Outer.Inner.draw",
            40,
            &["Shape"],
            "void draw()",
        ));
        java_class(&mut f, "p.Outer.Inner", &["Shape"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    // ---- Java: override signature proof (C2) ----

    #[test]
    fn java_incorrect_overload_of_same_arity_is_dropped() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "private void f(int value)"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(int value)"));
        g.add_callable(java_node(2, "p.Child.f", 60, "void f(String value)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions.push(java_def(
            "f",
            "p.Base.f",
            10,
            &[],
            "private void f(int value)",
        ));
        let mut same = java_def("f", "p.Child.f", 40, &["Base"], "void f(int value)");
        same.attributes.push("@Override".into());
        f.definitions.push(same);
        f.definitions.push(java_def(
            "f",
            "p.Child.f",
            60,
            &["Base"],
            "void f(String value)",
        ));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        let edges = inheritance_fanout(&g, &[f]);
        assert_eq!(edge_pairs(&edges), vec![(0, 1)], "{edges:?}");
    }

    #[test]
    fn java_different_arity_is_not_an_override() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(int value)"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f()"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(int value)"));
        f.definitions
            .push(java_def("f", "p.Child.f", 40, &["Base"], "void f()"));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        assert!(inheritance_fanout(&g, &[f]).is_empty());
    }

    #[test]
    fn java_unknown_signature_stays_possible() {
        // No parameter list readable on either side.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, ""));
        g.add_callable(java_node(1, "p.Child.f", 40, ""));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions.push(java_def("f", "p.Base.f", 10, &[], ""));
        f.definitions
            .push(java_def("f", "p.Child.f", 40, &["Base"], ""));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_type_variable_and_generic_arguments_stay_possible() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(T value)"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(String value)"));
        g.add_callable(java_node(2, "p.Base.g", 70, "void g(List<String> v)"));
        g.add_callable(java_node(3, "p.Child.g", 100, "void g(List<Integer> v)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(T value)"));
        f.definitions
            .push(java_def("g", "p.Base.g", 70, &[], "void g(List<String> v)"));
        f.definitions.push(java_def(
            "f",
            "p.Child.f",
            40,
            &["Base"],
            "void f(String value)",
        ));
        f.definitions.push(java_def(
            "g",
            "p.Child.g",
            100,
            &["Base"],
            "void g(List<Integer> v)",
        ));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        let mut pairs = edge_pairs(&inheritance_fanout(&g, &[f]));
        pairs.sort_unstable();
        assert_eq!(pairs, vec![(0, 1), (2, 3)]);
    }

    #[test]
    fn java_long_type_variable_is_not_a_settled_type() {
        // `Base<Element>.f(Element)` implemented as `f(String)`: the
        // erasure of `Element` is written nowhere, so the pair is an
        // override even though `Element` is longer than two letters.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(Element value)"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(String value)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(Element value)"));
        f.definitions.push(java_def(
            "f",
            "p.Child.f",
            40,
            &["Base<String>"],
            "void f(String value)",
        ));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base<String>"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_generic_rotation_and_qualified_spelling_stay_possible() {
        // Type variables swapped around, and the same type spelled with
        // and without its package: both are the same erasure.
        let mut g = Graph::new();
        g.add_callable(java_node(
            0,
            "p.Base.f",
            10,
            "void f(Element a, java.util.List<Element> b)",
        ));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(String a, Element b)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions.push(java_def(
            "f",
            "p.Base.f",
            10,
            &[],
            "void f(Element a, java.util.List<Element> b)",
        ));
        f.definitions.push(java_def(
            "f",
            "p.Child.f",
            40,
            &["Base<String>"],
            "void f(String a, java.util.List<Element> b)",
        ));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base<String>"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_post_name_array_is_the_same_erasure() {
        // `int x[]` and `int[] y` are one erased type: still an override.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(int x[])"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(int[] y)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(int x[])"));
        f.definitions
            .push(java_def("f", "p.Child.f", 40, &["Base"], "void f(int[] y)"));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        assert_eq!(edge_pairs(&inheritance_fanout(&g, &[f])), vec![(0, 1)]);
    }

    #[test]
    fn java_post_name_array_of_another_element_is_not_an_override() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(int x[])"));
        g.add_callable(java_node(1, "p.Child.f", 40, "void f(String[] y)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(int x[])"));
        f.definitions.push(java_def(
            "f",
            "p.Child.f",
            40,
            &["Base"],
            "void f(String[] y)",
        ));
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        assert!(inheritance_fanout(&g, &[f]).is_empty());
    }

    #[test]
    fn java_annotations_are_not_type_evidence() {
        // The base carries no `@Override` and the child does; the
        // annotation says nothing about the parameters, which differ, so
        // the methods are overloads.
        let mut g = Graph::new();
        g.add_callable(java_node(0, "p.Base.f", 10, "void f(int value)"));
        g.add_callable(java_node(2, "p.Child.f", 60, "void f(String value)"));
        let mut f = java_file(0, "p", "p/X.java");
        f.definitions
            .push(java_def("f", "p.Base.f", 10, &[], "void f(int value)"));
        let mut marked =
            java_def("f", "p.Child.f", 60, &["Base"], "void f(String value)");
        marked.attributes.push("@Override".into());
        f.definitions.push(marked);
        java_class(&mut f, "p.Base", &[]);
        java_class(&mut f, "p.Child", &["Base"]);
        assert!(inheritance_fanout(&g, &[f]).is_empty());
    }
}

/// A Kotlin Multiplatform modifier, `expect` or `actual`, read from a
/// declaration's head (`@Composable actual fun F()`): the words before
/// `fun`/`val`/`var`/`class`/`object`/`constructor`, annotation arguments
/// left out.
pub(crate) fn kotlin_platform_modifier(sig: &str) -> Option<&'static str> {
    let mut depth = 0usize;
    let mut word = String::new();
    let mut found = None;
    let mut flush = |w: &mut String| -> bool {
        let stop = matches!(
            w.as_str(),
            "fun" | "val" | "var" | "class" | "object" | "interface" | "constructor"
        );
        match w.as_str() {
            "expect" => found = Some("expect"),
            "actual" => found = Some("actual"),
            _ => {}
        }
        w.clear();
        stop
    };
    for ch in sig.chars() {
        match ch {
            '(' | '<' => depth += 1,
            ')' | '>' => depth = depth.saturating_sub(1),
            c if depth == 0 && (c.is_alphanumeric() || c == '_' || c == '@') => {
                word.push(c);
                continue;
            }
            _ => {}
        }
        if !word.is_empty() && flush(&mut word) {
            return found;
        }
    }
    if !word.is_empty() {
        flush(&mut word);
    }
    found
}

/// Kotlin Multiplatform: when `cids` are one `expect` declaration and
/// the `actual`s of its qualified name, and nothing else, the
/// declaration alone.
pub(crate) fn kotlin_expect_of(
    graph: &Graph,
    lang: &str,
    cids: &[CallableId],
) -> Option<Vec<CallableId>> {
    if lang != "kotlin" || cids.len() < 2 {
        return None;
    }
    let nodes: Vec<_> = cids.iter().filter_map(|c| graph.callables.get(c)).collect();
    if nodes.len() != cids.len()
        || nodes
            .iter()
            .any(|n| n.qualified_name != nodes[0].qualified_name)
    {
        return None;
    }
    let decls: Vec<CallableId> = nodes
        .iter()
        .filter(|n| kotlin_platform_modifier(&n.signature_hint) == Some("expect"))
        .map(|n| n.id)
        .collect();
    let actuals = nodes
        .iter()
        .filter(|n| kotlin_platform_modifier(&n.signature_hint) == Some("actual"))
        .count();
    (decls.len() == 1 && actuals + 1 == nodes.len()).then_some(decls)
}

/// Kotlin Multiplatform: `cids` without the `actual`s whose common
/// declaration is among them (the `expect`, or a member of an `expect`
/// class, which writes no modifier): a call names the declaration, and
/// each platform's body hangs off it by dispatch.
pub(crate) fn without_kotlin_actuals(
    graph: &Graph,
    cids: Vec<CallableId>,
) -> Vec<CallableId> {
    let node = |c: &CallableId| graph.callables.get(c);
    let actual = |c: &CallableId| {
        node(c).is_some_and(|n| {
            n.language == "kotlin"
                && kotlin_platform_modifier(&n.signature_hint) == Some("actual")
        })
    };
    let declared: std::collections::HashSet<&str> = cids
        .iter()
        .filter(|c| !actual(c))
        .filter_map(node)
        .map(|n| n.qualified_name.as_str())
        .collect();
    cids.iter()
        .copied()
        .filter(|c| {
            !actual(c)
                || node(c).is_none_or(|n| !declared.contains(n.qualified_name.as_str()))
        })
        .collect()
}

/// Kotlin Multiplatform: each `expect` declaration (or member of an
/// `expect` class) → the `actual` declarations of the same qualified name,
/// one per platform source set. The compiler links them by name; a call
/// is written against the declaration and runs the platform's actual.
pub fn kotlin_expect_actual(graph: &Graph) -> Vec<CallEdge> {
    let resolver = ResolverId::new("dispatch:expect-actual");
    let mut by_qn: HashMap<&str, (Vec<CallableId>, Vec<CallableId>)> = HashMap::new();
    for c in graph.callables.values() {
        if c.language != "kotlin" || c.synthetic {
            continue;
        }
        let slot = by_qn.entry(c.qualified_name.as_str()).or_default();
        if kotlin_platform_modifier(&c.signature_hint) == Some("actual") {
            slot.1.push(c.id);
        } else {
            slot.0.push(c.id);
        }
    }
    let mut keys: Vec<&str> = by_qn.keys().copied().collect();
    keys.sort_unstable();
    let mut edges = Vec::new();
    for qn in keys {
        let (decls, actuals) = &by_qn[qn];
        if decls.is_empty() || actuals.is_empty() {
            continue;
        }
        let mut decls = decls.clone();
        decls.sort_unstable();
        let mut actuals = actuals.clone();
        actuals.sort_unstable();
        for &d in &decls {
            let (site_line, site_byte) = graph
                .callables
                .get(&d)
                .map(|n| (n.start_line, n.start_byte))
                .unwrap_or((0, 0));
            for &a in &actuals {
                edges.push(CallEdge {
                    src: d,
                    dst: a,
                    site_line,
                    site_byte,
                    confidence: Confidence::Low,
                    via: Via::Dynamic,
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    edges
}

#[cfg(test)]
mod expect_actual_tests {
    use super::{kotlin_expect_of, kotlin_platform_modifier};
    use crate::deadcode::testutil::{graph_with, node};
    use cgg_core::ids::CallableId;

    #[test]
    fn an_expect_and_its_actuals_are_one_callee() {
        let mut e = node(0, "a.core", "core", "kotlin");
        e.signature_hint = "expect fun core(x: Int)".into();
        let mut a1 = node(1, "a.core", "core", "kotlin");
        a1.signature_hint = "actual fun core(x: Int)".into();
        let mut a2 = node(2, "a.core", "core", "kotlin");
        a2.signature_hint = "actual fun core(x: Int)".into();
        let mut other = node(3, "b.core", "core", "kotlin");
        other.signature_hint = "fun core(x: Int)".into();
        let g = graph_with(vec![e, a1, a2, other]);
        let ids = |v: &[u32]| v.iter().map(|i| CallableId::new(*i)).collect::<Vec<_>>();
        assert_eq!(
            kotlin_expect_of(&g, "kotlin", &ids(&[0, 1, 2])),
            Some(ids(&[0]))
        );
        // Another function of the name: no collapse.
        assert_eq!(kotlin_expect_of(&g, "kotlin", &ids(&[0, 1, 3])), None);
        // Actuals with no declaration among the candidates: no collapse.
        assert_eq!(kotlin_expect_of(&g, "kotlin", &ids(&[1, 2])), None);
        assert_eq!(kotlin_expect_of(&g, "java", &ids(&[0, 1, 2])), None);
    }

    #[test]
    fn platform_modifiers_are_read_from_the_head() {
        assert_eq!(
            kotlin_platform_modifier("@OptIn(X::class) @Composable actual fun F(a: Int)"),
            Some("actual")
        );
        assert_eq!(
            kotlin_platform_modifier("@Composable expect fun F()"),
            Some("expect")
        );
        assert_eq!(kotlin_platform_modifier("fun actual(x: Int)"), None);
        assert_eq!(kotlin_platform_modifier("fun f(actual: Boolean)"), None);
        assert_eq!(
            kotlin_platform_modifier("@Suppress(\"actual\") fun f()"),
            None
        );
        assert_eq!(
            kotlin_platform_modifier("internal actual fun f()"),
            Some("actual")
        );
    }
}
