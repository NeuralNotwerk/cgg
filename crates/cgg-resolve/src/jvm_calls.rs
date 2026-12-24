//! Calls between Java, Kotlin, Groovy and Scala.
//!
//! The resolver binds a call within its own language, so a Groovy local
//! typed as an in-tree Java class reached nothing. JVM languages share one
//! class namespace: a class named by its package-qualified name is the same
//! class whichever language declares it. This pass takes the sites no
//! earlier phase bound, reads the class the receiver's type names through
//! the file's package and imports, and looks the method up on that class
//! and its supertypes. An edge is minted only when the class or a supertype
//! on the way is in another language than the caller; a call that stays in
//! one language is the main resolver's to bind or refuse.
//!
//! `high`: a declared type, one class of that name, one method that takes
//! the arguments. `medium`: a guessed type, an overload set, an inherited
//! method below a supertype the tree does not hold, or a bare name (it may
//! belong to a closure's delegate). A Scala class is called from and
//! inherited through, never called into: its methods carry no package in
//! their names. One declaring the member ends the search there.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

use cgg_core::graph::{CallEdge, CallableNode, Confidence, Graph, Uncertainty, Via};
use cgg_core::ids::{CallableId, FileId, ResolverId};
use cgg_core::{FileFacts, RefRecord, TypeSpan, Vis};

use crate::cross_file::enclosing_callable_id;

const CALLERS: &[&str] = &["java", "kotlin", "groovy", "scala"];
const CALLEES: &[&str] = &["java", "kotlin", "groovy"];

/// A class of the tree, by package-qualified name.
#[derive(Default)]
struct Class<'a> {
    /// Its declarations: the file it sits in and the bases written there.
    decls: Vec<(usize, Vec<&'a str>)>,
    language: &'a str,
    methods: HashMap<&'a str, Vec<&'a CallableNode>>,
    /// The members a Scala class declares, by name.
    scala_members: HashSet<&'a str>,
}

/// The names one file can write for a class.
struct Names<'a> {
    package: String,
    singles: HashMap<&'a str, &'a str>,
    wildcards: Vec<&'a str>,
    /// Statically imported member name -> the class it comes from.
    statics: HashMap<&'a str, &'a str>,
}

fn owner_of(qn: &str) -> Option<&str> {
    qn.rsplit_once('.')
        .map(|(o, _)| o)
        .filter(|o| !o.is_empty())
}

fn last(path: &str) -> &str {
    path.rsplit('.').next().unwrap_or(path)
}

/// The package of a class name: the segments before the first type-like one.
fn package_of(class: &str) -> &str {
    let mut end = 0;
    for seg in class.split('.') {
        if cgg_core::looks_like_type_name(seg) {
            break;
        }
        end += seg.len() + 1;
    }
    class.get(..end.saturating_sub(1)).unwrap_or(class)
}

/// A type as written, without type arguments, nullability or `new`.
fn type_head(written: &str) -> Option<&str> {
    let t = written.trim();
    let t = t.strip_prefix("new ").unwrap_or(t).trim_start();
    let t = t
        .split(['<', '[', '('])
        .next()?
        .trim_end_matches(['?', '!', ' ']);
    let ok = !t.is_empty()
        && t.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$' | '.'))
        && cgg_core::looks_like_type_name(last(t));
    ok.then_some(t)
}

impl<'a> Names<'a> {
    fn of(f: &'a FileFacts) -> Self {
        let package = f
            .imports
            .iter()
            .find(|i| i.kind == "scala-package")
            .map(|i| i.path.trim().to_string())
            .or_else(|| f.packages.first().cloned())
            .unwrap_or_else(|| {
                // Groovy: only its qualified names carry the package.
                f.definitions
                    .iter()
                    .filter_map(|d| owner_of(&d.qualified_name))
                    .map(package_of)
                    .next()
                    .unwrap_or_default()
                    .to_string()
            });
        let mut names = Names {
            package,
            singles: HashMap::new(),
            wildcards: Vec::new(),
            statics: HashMap::new(),
        };
        for i in &f.imports {
            let path = i.path.trim();
            let alias = i.alias.trim();
            let local = if alias.is_empty() { last(path) } else { alias };
            match i.kind.as_str() {
                "from-import" if alias != "*" => {
                    if let Some(owner) = owner_of(path) {
                        names.statics.insert(local, owner);
                    }
                }
                "import" => {
                    let path = path.trim_end_matches(".*").trim_end_matches("._");
                    if path.contains(['{', ' ']) {
                        continue;
                    }
                    if cgg_core::looks_like_type_name(last(path)) {
                        let local = if alias.is_empty() { last(path) } else { local };
                        names.singles.insert(local, path);
                    } else {
                        names.wildcards.push(path);
                    }
                }
                _ => {}
            }
        }
        names
    }

    /// The tree's class `written` names here, seen from inside `owner`.
    fn class(
        &self,
        written: &str,
        owner: Option<&str>,
        classes: &HashMap<String, Class>,
    ) -> Option<String> {
        self.class_among(written, owner, |k| classes.contains_key(k))
    }

    /// [`Self::class`] among the names `declared` admits.
    fn class_among(
        &self,
        written: &str,
        owner: Option<&str>,
        declared: impl Fn(&str) -> bool,
    ) -> Option<String> {
        let t = type_head(written)?;
        let known = |k: String| declared(&k).then_some(k);
        let (head, rest) = t.split_once('.').unwrap_or((t, ""));
        let join = |base: &str| {
            if rest.is_empty() {
                base.to_string()
            } else {
                format!("{base}.{rest}")
            }
        };
        // A member type of the enclosing classes, innermost first.
        let mut o = owner;
        while let Some(c) = o {
            if let Some(k) = known(format!("{c}.{t}")) {
                return Some(k);
            }
            o = owner_of(c).filter(|c| cgg_core::looks_like_type_name(last(c)));
        }
        // An import settles the name, in the tree or out of it.
        if let Some(path) = self.singles.get(head) {
            return known(join(path));
        }
        let same = if self.package.is_empty() {
            t.to_string()
        } else {
            format!("{}.{t}", self.package)
        };
        if let Some(k) = known(same) {
            return Some(k);
        }
        let mut found = self
            .wildcards
            .iter()
            .filter_map(|w| known(format!("{w}.{t}")));
        match (found.next(), found.next()) {
            (Some(k), None) => Some(k),
            (None, _) if t.contains('.') => known(t.to_string()),
            _ => None,
        }
    }
}

/// Which JVM language declares the class a written type names, for a tree
/// with several: a member the resolver finds by the type's bare name in
/// the caller's own language is then another class's.
pub(crate) struct JvmScope<'a> {
    /// Package-qualified class name -> the languages declaring it.
    classes: HashMap<Cow<'a, str>, Vec<&'a str>>,
    names: HashMap<FileId, Names<'a>>,
}

impl<'a> JvmScope<'a> {
    /// `None` for a tree with one JVM language, or none.
    pub(crate) fn build(facts: &'a [FileFacts]) -> Option<Self> {
        if !several_jvm_languages(facts) {
            return None;
        }
        let mut classes: HashMap<Cow<str>, Vec<&str>> = HashMap::new();
        let mut names = HashMap::new();
        for f in facts {
            let lang = f.language.as_str();
            if CALLERS.contains(&lang) {
                names.insert(f.file, Names::of(f));
            }
            for t in scala_types(f) {
                let langs = classes.entry(Cow::Owned(t)).or_default();
                if !langs.contains(&lang) {
                    langs.push(lang);
                }
            }
            if !CALLEES.contains(&lang) {
                continue;
            }
            let owners = f.classes.iter().map(|c| c.class_qn.as_str()).chain(
                f.definitions
                    .iter()
                    .filter_map(|d| owner_of(&d.qualified_name))
                    .filter(|o| cgg_core::looks_like_type_name(last(o))),
            );
            for o in owners {
                let langs = classes.entry(Cow::Borrowed(o)).or_default();
                if !langs.contains(&lang) {
                    langs.push(lang);
                }
            }
        }
        Some(JvmScope { classes, names })
    }

    /// Whether `written`, in `file` inside the class `owner`, names a
    /// class only languages other than `lang` declare.
    pub(crate) fn is_foreign(
        &self,
        file: FileId,
        lang: &str,
        owner: Option<&str>,
        written: &str,
    ) -> bool {
        self.names
            .get(&file)
            .and_then(|n| n.class_among(written, owner, |k| self.classes.contains_key(k)))
            .and_then(|k| self.classes.get(k.as_str()))
            .is_some_and(|langs| !langs.contains(&lang))
    }
}

/// The Scala types a file declares, by package-qualified name.
fn scala_types(f: &FileFacts) -> impl Iterator<Item = String> {
    scala_spans(f).map(|(name, _)| name)
}

fn scala_spans(f: &FileFacts) -> impl Iterator<Item = (String, &TypeSpan)> {
    f.type_spans
        .iter()
        .filter(|t| f.language == "scala" && !t.name.is_empty() && t.kind != "anon")
        .map(|t| {
            let name = t.name.replace("::", ".");
            let name = if t.package.is_empty() {
                name
            } else {
                format!("{}.{name}", t.package)
            };
            (name, t)
        })
}

/// Adds the Scala classes and traits of `f` with their bases and the names
/// of the members written in them (a companion object's are its class's
/// statics). An object is no one's supertype.
fn add_scala_classes<'a>(
    classes: &mut HashMap<String, Class<'a>>,
    idx: usize,
    f: &'a FileFacts,
) {
    let spans: Vec<(String, &TypeSpan)> = scala_spans(f).collect();
    if spans.is_empty() {
        return;
    }
    let mut members: Vec<(u32, &str)> = f
        .definitions
        .iter()
        .map(|d| (d.start_byte, d.simple_name.as_str()))
        .collect();
    members.sort_unstable();
    for (name, t) in spans {
        let c = classes.entry(name).or_default();
        c.language = "scala";
        if t.kind != "object" {
            c.decls
                .push((idx, t.bases.iter().map(String::as_str).collect()));
        }
        let from = members.partition_point(|(at, _)| *at < t.start_byte);
        let inside = members[from..]
            .iter()
            .take_while(|(at, _)| *at < t.end_byte)
            .map(|(_, n)| *n);
        c.scala_members.extend(inside);
    }
}

fn several_jvm_languages(facts: &[FileFacts]) -> bool {
    let mut present: Vec<&str> = facts
        .iter()
        .map(|f| f.language.as_str())
        .filter(|l| CALLERS.contains(l))
        .collect();
    present.sort_unstable();
    present.dedup();
    present.len() > 1 && present.iter().any(|l| CALLEES.contains(l))
}

struct Found<'a> {
    methods: Vec<&'a CallableNode>,
    certain: bool,
}

pub fn edges(graph: &Graph, facts: &[FileFacts]) -> Vec<CallEdge> {
    if !several_jvm_languages(facts) {
        return Vec::new();
    }

    let mut classes: HashMap<String, Class> = HashMap::new();
    for (idx, f) in facts.iter().enumerate() {
        // Known by name alone, so that no other package's class is taken
        // for one.
        add_scala_classes(&mut classes, idx, f);
        if !CALLEES.contains(&f.language.as_str()) {
            continue;
        }
        let mut here: HashMap<&str, Vec<&str>> = HashMap::new();
        for c in &f.classes {
            here.entry(c.class_qn.as_str())
                .or_default()
                .extend(c.base_types.iter().map(String::as_str));
        }
        for d in &f.definitions {
            if let Some(owner) = owner_of(&d.qualified_name)
                .filter(|o| cgg_core::looks_like_type_name(last(o)))
            {
                let bases = here.entry(owner).or_default();
                if bases.is_empty() {
                    bases.extend(d.base_types.iter().map(String::as_str));
                }
            }
        }
        for (qn, bases) in here {
            let c = classes.entry(qn.to_string()).or_default();
            c.language = f.language.as_str();
            c.decls.push((idx, bases));
        }
    }
    for n in graph.callables.values() {
        if n.synthetic || !CALLEES.contains(&n.language.as_str()) {
            continue;
        }
        if let Some(c) = owner_of(&n.qualified_name).and_then(|o| classes.get_mut(o)) {
            c.methods.entry(n.simple_name.as_str()).or_default().push(n);
        }
        // A Kotlin class is its own constructor's callable.
        if let Some(c) = classes.get_mut(&n.qualified_name) {
            c.methods.entry(n.simple_name.as_str()).or_default().push(n);
        }
    }

    let mut by_span: HashMap<(FileId, u32, u32), CallableId> = HashMap::new();
    for c in graph.callables.values() {
        by_span
            .entry((c.file, c.start_byte, c.end_byte))
            .or_insert(c.id);
    }
    // Sites already bound to a callable of the name, or of the class.
    let mut bound: HashSet<(FileId, u32, &str)> = HashSet::new();
    for e in &graph.edges {
        if let (Some(s), Some(d)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        {
            bound.insert((s.file, e.site_byte, d.simple_name.as_str()));
        }
    }

    let names: Vec<Option<Names>> = facts
        .iter()
        .map(|f| CALLERS.contains(&f.language.as_str()).then(|| Names::of(f)))
        .collect();
    // The method `name` of `start` or its nearest supertype that has one.
    // `None` as well when the caller's language was never left.
    let find = |start: Vec<String>, r: &RefRecord, lang: &str| -> Option<Found> {
        let mut seen: HashSet<String> = HashSet::new();
        // (class, whether a class of another language is on the way to it)
        let mut level: Vec<(String, bool)> =
            start.into_iter().map(|c| (c, false)).collect();
        let mut certain = true;
        while !level.is_empty() {
            let mut hits: Vec<&CallableNode> = Vec::new();
            let mut left = false;
            let mut next = Vec::new();
            for (key, crossed) in level {
                if !seen.insert(key.clone()) {
                    continue;
                }
                let Some(c) = classes.get(&key) else { continue };
                let crossed = crossed || c.language != lang;
                certain &= c.decls.len() == 1;
                // `super.m()` starts above the class it is written in.
                let above = seen.len() == 1 && r.receiver_hint.trim() == "super";
                if let Some(ms) = c.methods.get(r.name.as_str()).filter(|_| !above) {
                    left |= crossed;
                    hits.extend(ms.iter().copied());
                    // Its supertypes are overridden here.
                    continue;
                }
                if !above && c.scala_members.contains(r.name.as_str()) {
                    return None;
                }
                for (idx, bases) in &c.decls {
                    let Some(n) = &names[*idx] else { continue };
                    for b in bases {
                        let found = n.class(b, Some(&key), &classes).or_else(|| {
                            // A Scala file may open one package in another.
                            let same = format!("{}.{}", package_of(&key), type_head(b)?);
                            (c.language == "scala" && classes.contains_key(&same))
                                .then_some(same)
                        });
                        match found {
                            Some(k) => next.push((k, crossed)),
                            None => certain = false,
                        }
                    }
                }
            }
            if !hits.is_empty() {
                if !left {
                    return None;
                }
                hits.retain(|m| {
                    // Groovy calls a Java private method; the others cannot.
                    (m.vis != Vis::Private || lang == "groovy")
                        && r.arity.is_none_or(|n| {
                            crate::type_hints::accepts_arity(&m.signature_hint, n)
                                != Some(false)
                        })
                });
                // The overloads a Kotlin call's argument types rule out.
                if let Some(k) = r.kotlin.as_deref()
                    && hits.iter().any(|m| k.may_call(m.file, m.start_byte))
                {
                    hits.retain(|m| k.may_call(m.file, m.start_byte));
                }
                hits.sort_by_key(|m| m.id);
                hits.dedup_by_key(|m| m.id);
                return (!hits.is_empty()).then_some(Found {
                    methods: hits,
                    certain,
                });
            }
            level = next;
        }
        None
    };

    let resolver = ResolverId::new("jvm-calls");
    let mut out = Vec::new();
    for (idx, f) in facts.iter().enumerate() {
        let Some(n) = &names[idx] else { continue };
        let lang = f.language.as_str();
        let locals = crate::scope::FileLocals::build(f);
        // The declared type of each field, by class.
        let fields: HashMap<(&str, &str), &str> = f
            .field_types
            .iter()
            .map(|t| ((t.owner.as_str(), t.field.as_str()), t.type_name.as_str()))
            .collect();
        for r in &f.references {
            let hint = r.receiver_hint.trim();
            if r.property_read
                || hint == cgg_core::VALUE_REF_HINT
                || hint == cgg_core::STRING_REF_HINT
                || bound.contains(&(f.file, r.site_byte, r.name.as_str()))
            {
                continue;
            }
            let Some(src) = enclosing_callable_id(&by_span, f, r.site_byte) else {
                continue;
            };
            let owner = graph
                .callables
                .get(&src)
                .and_then(|c| owner_of(&c.qualified_name));
            let mut call = r.clone();
            let mut sure = !r.weak_receiver_type;
            let start = if hint.is_empty() {
                if r.dot_call || locals.shadows_bare_call(r) {
                    continue;
                }
                if let Some(o) = n.statics.get(r.name.as_str()) {
                    // `import static a.B.m`: the class itself.
                    if !classes.contains_key(*o) {
                        continue;
                    }
                    vec![(*o).to_string()]
                } else if let Some(k) = (lang != "java")
                    .then(|| n.class(&r.name, owner, &classes))
                    .flatten()
                {
                    // Kotlin and Scala construct with a bare `Tool(…)`.
                    if lang == "groovy" {
                        continue;
                    }
                    call.name = last(&k).to_string();
                    vec![k]
                } else if let Some(o) = owner {
                    sure &= lang == "java";
                    vec![o.to_string()]
                } else {
                    continue;
                }
            } else if matches!(hint, "this" | "super") {
                let Some(o) = owner else { continue };
                vec![o.to_string()]
            } else if locals.shadows_receiver_head(r) && !r.typed_receiver {
                continue;
            } else if let Some(k) = n.class(
                fields
                    .get(&(
                        owner.unwrap_or_default(),
                        hint.strip_prefix("this.").unwrap_or(hint),
                    ))
                    .copied()
                    .unwrap_or(hint),
                owner,
                &classes,
            ) {
                // `new T(…)` under `import a.Tool as T`.
                if r.name == last(type_head(hint).unwrap_or(hint))
                    || n.singles.get(r.name.as_str()) == Some(&k.as_str())
                {
                    call.name = last(&k).to_string();
                }
                vec![k]
            } else {
                continue;
            };
            let Some(found) = find(start, &call, lang) else {
                continue;
            };
            let one = found.methods.len() == 1;
            let uncertain = if !one {
                Some(Uncertainty::Overloads)
            } else if !sure {
                Some(if hint.is_empty() {
                    Uncertainty::NameOnly
                } else {
                    Uncertainty::GuessedType
                })
            } else {
                (!found.certain).then_some(Uncertainty::Candidates)
            };
            for m in found.methods {
                if m.id == src {
                    continue;
                }
                out.push(CallEdge {
                    src,
                    dst: m.id,
                    site_line: r.site_line,
                    site_byte: r.site_byte,
                    confidence: if uncertain.is_none() {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    },
                    via: Via::Direct,
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain,
                });
            }
        }
    }
    out
}
