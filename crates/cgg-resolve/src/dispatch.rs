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

use std::collections::{BTreeSet, HashMap};

use cgg_core::facts::DefVariant;
use cgg_core::{
    DefRecord, FileFacts,
    graph::{CallEdge, Confidence, Graph, Via},
    ids::{CallableId, ResolverId},
};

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
/// implementations name their trait (`fanout`).
pub(crate) const INHERITANCE_LANGS: &[&str] = &[
    "python",
    "java",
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
];

/// Languages whose plugin records every class with exactly its own bases
/// (`FileFacts::classes`). For them a method record's `base_types` is
/// not read into its owner's bases: a Java anonymous class body's
/// methods carry the anonymous class's base, which the enclosing class
/// does not have.
pub(crate) const CLASS_RECORDS_ARE_EXACT: &[&str] = &["java", "csharp"];

/// Every class the analyzed tree declares and the bases each names, per
/// language, keyed by bare class name (the form a qualified name's owner
/// segment and a base list both reduce to). Same-named classes in
/// different packages share a key; their bases are unioned, which can
/// only add an ancestor — the over-approximating direction, for a pass
/// whose edges only ever mark code live.
pub(crate) struct ClassHierarchy {
    /// (language, class) -> bases, filtered of trivial roots, sorted.
    /// Keyed by the bare class name: the form dead-code and the
    /// non-Java inheritance languages use.
    bases: HashMap<(String, String), Vec<String>>,
    /// (language, class) for every class declared in the tree: a class
    /// record, or the owner of a method definition.
    declared: std::collections::HashSet<(String, String)>,
    /// Java only: (language, package-qualified class) -> bases resolved
    /// to package-qualified class names. A simple base is resolved
    /// through the declaring file's package and imports; two unrelated
    /// `Shape` hierarchies in different packages therefore stay apart.
    java_bases: HashMap<(String, String), Vec<String>>,
    /// Java anonymous-class methods: (file, def start byte) -> the
    /// resolved base the anonymous body names. The enclosing class does
    /// not have that base, so it cannot come from the class record.
    java_anon_bases: HashMap<(cgg_core::ids::FileId, u32), Vec<String>>,
    /// Memoized [`ClassHierarchy::ancestors`]: dead-code asks for the same
    /// class's chain once per finding and per unresolved site.
    /// Keyed language → class, so a hit allocates nothing.
    #[allow(clippy::type_complexity)]
    memo: std::cell::RefCell<HashMap<String, HashMap<String, std::rc::Rc<Vec<String>>>>>,
    /// Memoized [`ClassHierarchy::qualified_ancestors`], keyed like
    /// `memo` on the package-qualified class.
    #[allow(clippy::type_complexity)]
    java_memo:
        std::cell::RefCell<HashMap<String, HashMap<String, std::rc::Rc<Vec<String>>>>>,
}

/// The name context of one Java file, for resolving a base as written:
/// its package and the single-type imports that can name one elsewhere.
struct JavaNames {
    package: String,
    /// Simple name -> package-qualified type (`import a.b.C;` -> `C`).
    imports: HashMap<String, String>,
    /// Packages an on-demand import exposes (`import a.b.*;`).
    wildcards: Vec<String>,
}

impl JavaNames {
    fn of(f: &FileFacts) -> Self {
        let package = f.packages.first().cloned().unwrap_or_default();
        let mut imports = HashMap::new();
        let mut wildcards = Vec::new();
        for imp in &f.imports {
            if imp.kind != "import" {
                // `import static …` names members, not types.
                continue;
            }
            let path = imp.path.trim();
            match path.strip_suffix(".*") {
                Some(pkg) if !pkg.is_empty() => wildcards.push(pkg.to_string()),
                _ => {
                    let alias = if imp.alias.is_empty() {
                        path.rsplit('.').next().unwrap_or("").to_string()
                    } else {
                        imp.alias.clone()
                    };
                    if !alias.is_empty() && !path.is_empty() {
                        imports.insert(alias, path.to_string());
                    }
                }
            }
        }
        JavaNames {
            package,
            imports,
            wildcards,
        }
    }
}

/// The package-qualified form of `qn` without type arguments or array
/// brackets.
fn clean_qualified(qn: &str) -> Option<String> {
    let q = qn.split(['<', '[']).next().unwrap_or(qn).trim();
    if q.is_empty() || !looks_like_type(type_stem(q)) {
        return None;
    }
    Some(q.to_string())
}

/// Enclosing scopes of a qualified owner, longest first: `a.B.C` yields
/// `a.B`, then `a`.
fn enclosing_scopes(qn: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for (i, _) in qn.match_indices('.').rev() {
        out.push(&qn[..i]);
    }
    out
}

/// Resolve a Java base type as written in `owner`'s file.
///
/// Only forms whose meaning the source settles are resolved: a nested
/// type of an enclosing scope, a single-type import, a type of the same
/// package, or one of a sole on-demand import that declares it. An
/// unqualified base naming nothing in view stays unresolved, so it
/// cannot bind to a same-named class in an unrelated package.
fn resolve_java_base(
    name: &str,
    owner: &str,
    names: &JavaNames,
    declared: &std::collections::HashSet<String>,
) -> Option<String> {
    let raw = name.split(['<', '[']).next().unwrap_or(name).trim();
    if raw.is_empty() {
        return None;
    }
    // Enclosing *types* shadow imports; the package scope comes later.
    for scope in enclosing_scopes(owner)
        .into_iter()
        .filter(|s| *s != names.package)
    {
        let q = format!("{scope}.{raw}");
        if declared.contains(&q) {
            return Some(q);
        }
    }
    // The same package (the default one adds no prefix at all).
    let same_package = |name: &str| {
        if names.package.is_empty() {
            name.to_string()
        } else {
            format!("{}.{}", names.package, name)
        }
    };
    if raw.contains('.') {
        let q = same_package(raw);
        if declared.contains(&q) {
            return Some(q);
        }
        // Already qualified: meaningful whether or not the tree holds it.
        return Some(raw.to_string());
    }
    // A single-type import shadows a same-package type of that name.
    if let Some(q) = names.imports.get(raw) {
        return Some(q.clone());
    }
    let q = same_package(raw);
    if declared.contains(&q) {
        return Some(q);
    }
    let mut hits = names
        .wildcards
        .iter()
        .map(|pkg| format!("{pkg}.{raw}"))
        .filter(|q| declared.contains(q));
    let first = hits.next()?;
    // Two on-demand imports that both declare the name are ambiguous.
    if hits.next().is_some() {
        return None;
    }
    Some(first)
}

impl ClassHierarchy {
    pub(crate) fn build(facts: &[FileFacts]) -> Self {
        let mut bases: HashMap<(String, String), Vec<String>> = HashMap::new();
        let mut declared: std::collections::HashSet<(String, String)> =
            std::collections::HashSet::new();
        let mut java_bases: HashMap<(String, String), Vec<String>> = HashMap::new();
        let mut java_anon_bases: HashMap<(cgg_core::ids::FileId, u32), Vec<String>> =
            HashMap::new();
        let mut add = |lang: &str, owner: &str, list: &[String]| {
            let slot = bases
                .entry((lang.to_string(), owner.to_string()))
                .or_default();
            for b in list {
                let s = type_stem(b);
                if is_inheritable_base(s) && s != owner && !slot.iter().any(|x| x == s) {
                    slot.push(s.to_string());
                }
            }
        };
        // Every package-qualified class name the tree declares, for the
        // Java resolution below. Collected first so an on-demand import
        // can be checked against it in either file order.
        let mut java_known: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        for f in facts {
            if f.language != "java" {
                continue;
            }
            for c in &f.classes {
                if let Some(q) = clean_qualified(&c.class_qn) {
                    java_known.insert(q);
                }
            }
            for d in &f.definitions {
                if let Some(q) = crate::names::split_last_segment(&d.qualified_name)
                    .and_then(|(prefix, _)| clean_qualified(prefix))
                {
                    java_known.insert(q);
                }
            }
        }
        for f in facts {
            if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
                continue;
            }
            let java = f.language == "java";
            let names = java.then(|| JavaNames::of(f));
            let mut add_java = |owner: &str, list: &[String]| {
                let Some(names) = names.as_ref() else { return };
                let slot = java_bases
                    .entry((f.language.clone(), owner.to_string()))
                    .or_default();
                for b in list {
                    let Some(q) = resolve_java_base(b, owner, names, &java_known) else {
                        continue;
                    };
                    if is_inheritable_base(type_stem(&q))
                        && q != owner
                        && !slot.iter().any(|x| x == &q)
                    {
                        slot.push(q);
                    }
                }
            };
            // Every class the plugin saw, including `class Middle(Base):
            // pass`. A bodiless class has no method record, so seeding
            // from definitions alone would end the chain at it and
            // `Leaf.run` would never link to `Base.run`.
            for c in &f.classes {
                let Some(qualified) = clean_qualified(&c.class_qn) else {
                    continue;
                };
                if !looks_like_type(type_stem(&qualified)) {
                    continue;
                }
                let name = type_stem(&qualified).to_string();
                declared.insert((f.language.clone(), name));
                add(&f.language, type_stem(&qualified), &c.base_types);
                if java {
                    add_java(&qualified, &c.base_types);
                }
            }
            for d in &f.definitions {
                let owner = if java {
                    crate::names::split_last_segment(&d.qualified_name)
                        .and_then(|(prefix, _)| clean_qualified(prefix))
                } else {
                    owner_from_qn(&d.qualified_name).map(|o| type_stem(o).to_string())
                };
                let Some(qualified) = owner else {
                    continue;
                };
                let name = type_stem(&qualified);
                if !looks_like_type(name) {
                    continue;
                }
                declared.insert((f.language.clone(), name.to_string()));
                if java {
                    java_bases
                        .entry((f.language.clone(), qualified.clone()))
                        .or_default();
                }
                if d.base_types.is_empty() {
                    continue;
                }
                if CLASS_RECORDS_ARE_EXACT.contains(&f.language.as_str()) {
                    // A Java anonymous body's own base: keep it on the
                    // method, resolved, rather than on its enclosing class.
                    if let Some(names) = names.as_ref() {
                        let resolved: Vec<String> = d
                            .base_types
                            .iter()
                            .filter_map(|b| {
                                resolve_java_base(b, &qualified, names, &java_known)
                            })
                            .collect();
                        if !resolved.is_empty() {
                            java_anon_bases.insert((f.file, d.start_byte), resolved);
                        }
                    }
                } else {
                    add(&f.language, name, &d.base_types);
                }
            }
        }
        for v in bases.values_mut() {
            v.sort();
        }
        for v in java_bases.values_mut() {
            v.sort();
        }

        ClassHierarchy {
            bases,
            declared,
            java_bases,
            java_anon_bases,
            memo: Default::default(),
            java_memo: Default::default(),
        }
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

    /// Like [`ClassHierarchy::ancestors`] but over the package-qualified
    /// Java hierarchy: `owner` is a package-qualified class and the
    /// result is package-qualified ancestors. Unresolved bases of the
    /// owner are already absent from the chain.
    pub(crate) fn qualified_ancestors(
        &self,
        language: &str,
        owner: &str,
    ) -> std::rc::Rc<Vec<String>> {
        if let Some(v) = self
            .java_memo
            .borrow()
            .get(language)
            .and_then(|m| m.get(owner))
        {
            return v.clone();
        }
        let mut v = walk_bases(language, owner, &self.java_bases);
        v.retain(|a| a != owner);
        let v = std::rc::Rc::new(v);
        self.java_memo
            .borrow_mut()
            .entry(language.to_string())
            .or_default()
            .insert(owner.to_string(), v.clone());
        v
    }

    /// The resolved bases of a Java anonymous class body at `(file,
    /// start)`, plus their own ancestors. Empty for a named class's
    /// methods, whose bases the owner already carries.
    pub(crate) fn anonymous_bases(
        &self,
        file: cgg_core::ids::FileId,
        start: u32,
    ) -> Vec<String> {
        let Some(bases) = self.java_anon_bases.get(&(file, start)) else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for b in bases {
            if !out.contains(b) {
                out.push(b.clone());
            }
            for a in self.qualified_ancestors("java", b).iter() {
                if !out.contains(a) {
                    out.push(a.clone());
                }
            }
        }
        out
    }

    /// Whether the tree declares a class of this name.
    pub(crate) fn declares(&self, language: &str, class: &str) -> bool {
        self.declared
            .contains(&(language.to_string(), class.to_string()))
    }

    /// Whether the tree declares this package-qualified Java class.
    /// Every declared class holds a `java_bases` entry, bases or not.
    pub(crate) fn declares_qualified(&self, language: &str, class: &str) -> bool {
        self.java_bases
            .contains_key(&(language.to_string(), class.to_string()))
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
/// Nested functions, constructors, static methods (outside Python, whose
/// `@staticmethod` is still looked up through `self`) and trivial bases
/// (`object`, `Exception`, …) are skipped: those are not virtual
/// overrides in the sense dead-code cares about.
pub fn inheritance_fanout(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    let resolver = ResolverId::new("dispatch:inheritance");

    let mut by_owner_method: HashMap<(String, String, String), Vec<CallableId>> =
        HashMap::new();
    let mut by_span: HashMap<(cgg_core::ids::FileId, u32), CallableId> = HashMap::new();
    for c in graph.callables.values() {
        if c.synthetic {
            continue;
        }
        by_span.insert((c.file, c.start_byte), c.id);
        // Java keeps the package: two unrelated `Shape`s are two owners.
        // `owner_from_qn` reduces to the bare segment, so the qualified
        // prefix is read directly instead. Other languages stay on the
        // bare name, as before.
        let owner = if c.language == "java" {
            crate::names::split_last_segment(&c.qualified_name)
                .and_then(|(prefix, _)| clean_qualified(prefix))
        } else {
            owner_from_qn(&c.qualified_name).map(|o| type_stem(o).to_string())
        };
        if let Some(owner) = owner {
            by_owner_method
                .entry((c.language.clone(), owner, c.simple_name.clone()))
                .or_default()
                .push(c.id);
        }
    }

    let hierarchy = ClassHierarchy::build(facts);

    let mut edges = Vec::new();
    let mut seen: BTreeSet<(CallableId, CallableId)> = BTreeSet::new();
    for f in facts {
        if !INHERITANCE_LANGS.contains(&f.language.as_str()) {
            continue;
        }
        let java = f.language == "java";
        for d in &f.definitions {
            if !is_override_candidate(&f.language, d) {
                continue;
            }
            let Some(&child) = by_span.get(&(f.file, d.start_byte)) else {
                continue;
            };
            let owner = if java {
                crate::names::split_last_segment(&d.qualified_name)
                    .and_then(|(prefix, _)| clean_qualified(prefix))
            } else {
                owner_from_qn(&d.qualified_name).map(|o| type_stem(o).to_string())
            };
            let Some(owner) = owner else {
                continue;
            };
            // The class's ancestors, plus — for a Java anonymous class
            // body — the anonymous class's base and its ancestors.
            let mut up: Vec<String> = if java {
                hierarchy.qualified_ancestors(&f.language, &owner).to_vec()
            } else {
                hierarchy.ancestors(&f.language, &owner).to_vec()
            };
            if java {
                for a in hierarchy.anonymous_bases(f.file, d.start_byte) {
                    if !up.contains(&a) {
                        up.push(a);
                    }
                }
            } else {
                for b in &d.base_types {
                    let b = type_stem(b);
                    if !is_inheritable_base(b) || b == type_stem(&owner) {
                        continue;
                    }
                    for a in std::iter::once(b.to_string())
                        .chain(hierarchy.ancestors(&f.language, b).iter().cloned())
                    {
                        if !up.contains(&a) {
                            up.push(a);
                        }
                    }
                }
            }
            for ancestor in up {
                if java && !hierarchy.declares_qualified(&f.language, &ancestor) {
                    continue;
                }
                let Some(parents) = by_owner_method.get(&(
                    f.language.clone(),
                    ancestor.clone(),
                    d.simple_name.clone(),
                )) else {
                    continue;
                };
                for &parent in parents {
                    if parent == child || !seen.insert((parent, child)) {
                        continue;
                    }
                    if java
                        && parent != child
                        && let Some(p) = graph.callables.get(&parent)
                        && overrides_are_incompatible(
                            &d.signature_hint,
                            &p.signature_hint,
                        )
                    {
                        continue;
                    }
                    let (site_line, site_byte) = graph
                        .callables
                        .get(&parent)
                        .map(|n| (n.start_line, n.start_byte))
                        .unwrap_or((0, 0));
                    edges.push(CallEdge {
                        src: parent,
                        dst: child,
                        site_line,
                        site_byte,
                        confidence: Confidence::Low,
                        via: Via::Dynamic,
                        resolver: resolver.clone(),
                        weight: 1,
                    });
                }
            }
        }
    }
    edges.sort_by_key(|e| (e.src, e.dst, e.site_byte));
    edges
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
    if d.variant == DefVariant::StaticMethod && language != "python" {
        return false;
    }
    // A C# accessor is named for its keyword (`get`/`set`), not its
    // property: two same-named accessors say nothing about each other.
    if d.variant == DefVariant::Property && language == "csharp" {
        return false;
    }
    if matches!(d.simple_name.as_str(), "__init__" | "__new__" | "__del__") {
        return false;
    }
    owner_from_qn(&d.qualified_name).is_some_and(|o| looks_like_type(type_stem(o)))
}

/// Whether two Java signatures prove their methods cannot override each
/// other: their parameter lists both read, and differ in count or in a
/// parameter's erasure with proof of a distinct type. `false` — still
/// possible — when either list is unreadable, or a position differs only
/// between bare names, which a type variable may be substituted to.
fn overrides_are_incompatible(child: &str, parent: &str) -> bool {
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

fn looks_like_type(name: &str) -> bool {
    cgg_core::looks_like_type_name(name)
}

fn is_inheritable_base(name: &str) -> bool {
    looks_like_type(name)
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
    fn java_same_named_classes_in_different_packages_do_not_cross() {
        let mut g = Graph::new();
        g.add_callable(java_node(0, "billing.Shape.draw", 10, "void draw()"));
        g.add_callable(java_node(1, "billing.Pen.draw", 40, "void draw()"));
        g.add_callable(java_node_in(2, 2, "drawing.Shape.draw", 70, "void draw()"));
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
        let edges = inheritance_fanout(&g, &[b, bs, d, ds]);
        assert_eq!(edge_pairs(&edges), vec![(0, 1), (2, 3)], "{edges:?}");
    }

    #[test]
    fn java_hierarchy_keeps_both_packages_declared() {
        let mut a = java_file(0, "billing", "billing/Shape.java");
        java_class(&mut a, "billing.Shape", &[]);
        let mut b = java_file(1, "drawing", "drawing/Shape.java");
        java_class(&mut b, "drawing.Shape", &[]);
        let h = ClassHierarchy::build(&[a, b]);
        assert!(h.declares_qualified("java", "billing.Shape"));
        assert!(h.declares_qualified("java", "drawing.Shape"));
        // The bare-name view dead-code uses still sees the name.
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
