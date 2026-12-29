//! Intra-file linker.
//!
//! Ported from codescope's `get_containing_def_for_ref`, but byte-based
//! and strongly typed:
//!
//! * For every call site reference in a file, locate the **smallest**
//!   enclosing definition (the callable whose byte range tightly
//!   contains the ref's site byte).
//! * Match the ref's simple name against definitions in the same file.
//!   * **Exactly one match** → `CallEdge` with
//!     `confidence=high` / `resolver="intra-file"`.
//!   * **Zero matches** → `AuditUnresolvedCall` with
//!     `reason="no-candidate-in-scope"`.
//!   * **Two or more matches** → `AuditUnresolvedCall` with
//!     `reason="ambiguous-in-file"` (Task 6's scope-aware resolvers
//!     collapse these).
//!
//! Cycles — including self-calls (`fn f() { f(); }`) — are emitted
//! normally; no deduplication or cycle-breaking is performed.

use crate::spans::SpanIndex;
use cgg_core::{
    DefRecord, DefVariant, FileFacts, RefRecord,
    audit::{AuditUnresolvedCall, UnresolvedReason},
    graph::{CallEdge, CallableKind, Confidence, Uncertainty, Via},
    ids::{CallableId, FileId, ResolverId},
};

use crate::names::owner_from_qn;

/// Map from a file's definition index (matching `FileFacts.definitions`
/// order) to the final `CallableId` assigned when inserting into the
/// graph. Keyed outside this module by the driver.
pub type DefIdMap = std::collections::HashMap<(FileId, u32), CallableId>;

/// Outcome of linking a single file.
#[derive(Debug, Default)]
pub struct LinkOutcome {
    pub edges: Vec<CallEdge>,
    pub unresolved: Vec<AuditUnresolvedCall>,
    /// Handler-factory calls outside every callable and what they bound
    /// to (`crate::factories`); empty in a file with no handler factory.
    pub top_level: Vec<crate::factories::TopLevelBinding>,
}

/// Languages where a bare `name(...)` can never reach an instance
/// method — there is no implicit-receiver call form, so the only things
/// in scope are module-level.
///
/// Deliberately an allowlist. Ruby's `foo` inside a class *is*
/// `self.foo`, and Java and C# resolve a bare name to an instance method
/// of the enclosing type, so filtering those would lose real edges.
fn bare_call_is_never_a_method(language: &str) -> bool {
    matches!(
        language,
        "python" | "rust" | "go" | "javascript" | "typescript" | "php" | "lua" | "r"
    )
}

/// How far a bare call (no receiver) reaches into the members of the types
/// or modules declared in its own file.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MemberScope {
    /// The calling type, the types and modules enclosing it, the types
    /// they inherit, and (by dispatch) the overrides below them: Java,
    /// Apex, C#, Scala, Swift, Dart, Solidity, QL and Fortran (a module
    /// procedure, its host module or a `use`d one).
    Lexical,
    /// The calling type or module itself and what it inherits or mixes
    /// in; nesting gives no access (Ruby: method lookup is not lexical;
    /// Elixir: a nested module does not see its parent's functions).
    Own,
    /// As `Lexical`, but a lambda with receiver (Kotlin's `with(x) { … }`,
    /// any `T.() -> R` parameter) or a closure delegate (Groovy) can
    /// supply another receiver: a member outside that scope is kept, at
    /// `medium`.
    Delegating,
    /// Never a member: PowerShell members need `$this` or their type
    /// (`$this.M()`, `[T]::M()`), Objective-C methods a message.
    Never,
    /// Zig: qualified names carry no container, so the container is read
    /// from `FileFacts::type_spans`. A declaration of a container is in
    /// scope by bare name only inside it.
    Span,
}

fn member_scope(language: &str) -> Option<MemberScope> {
    Some(match language {
        "java" | "apex" | "csharp" | "scala" | "swift" | "dart" | "solidity" | "ql"
        | "fortran" => MemberScope::Lexical,
        // F#: a class `let` and a `member` are recorded alike, and the
        // first is in scope by bare name in its own type.
        "ruby" | "elixir" | "fsharp" => MemberScope::Own,
        // C++: namespace functions are recorded like members, an
        // out-of-line definition's name may lose the namespace block it
        // sits in, and argument-dependent lookup reaches functions no
        // enclosing scope names, so the qualified names cannot rule a
        // candidate out; one outside the calling scope stays a guess.
        "kotlin" | "groovy" | "cpp" => MemberScope::Delegating,
        // Objective-C: a bare call is a C function's; a method is reached
        // only by a message (`[self m]`).
        "powershell" | "objc" => MemberScope::Never,
        "zig" => MemberScope::Span,
        _ => return None,
    })
}

/// Import-record kinds that describe the file itself (its package,
/// module or library, what it exports) rather than an import.
const DECLARATION_RECORD_KINDS: &[&str] = &[
    "package",
    "package-root",
    "package-path",
    "package-name",
    "package-export",
    "scala-package",
    "elixir-module",
    "elixir-impl",
    "perl-package",
    "zig-module",
    "zig-instance",
    "crate-root",
    "library",
    "local-export",
    "re-export",
    "pub-use",
    "__all__",
    "view",
    "mvc-view",
    "throw",
    "advice",
    "anon",
];

/// The bases a file's classes write that are no class of this file: the
/// file imports the name, or the name is qualified by something the file
/// does not declare (`ext.Widget`). `Widget` beside them, nested in
/// another class or namespace, is a namesake, and what the class inherits
/// is for the cross-file resolver, which reads where each base leads.
struct BasesElsewhere<'f> {
    /// Imported name -> what it is called where it is declared.
    imported: std::collections::HashMap<&'f str, &'f str>,
    /// The names of the file's scopes, for a file that qualifies a base.
    scopes: std::collections::HashSet<&'f str>,
    qualified: bool,
}

/// Marks a base in the tables below that is a class of another file.
const ELSEWHERE: char = '^';

impl<'f> BasesElsewhere<'f> {
    fn of(facts: &'f FileFacts) -> Self {
        let lang = facts.language.as_str();
        let imports_types = matches!(
            lang,
            "java"
                | "kotlin"
                | "groovy"
                | "scala"
                | "csharp"
                | "python"
                | "javascript"
                | "typescript"
                | "php"
        );
        let qualified =
            imports_types || matches!(lang, "ruby" | "cpp" | "dart" | "swift");
        let mut imported = std::collections::HashMap::new();
        for i in facts.imports.iter().filter(|_| imports_types) {
            // C# imports a type only under an alias.
            if lang == "csharp" && i.alias.is_empty() {
                continue;
            }
            let last = i.path.rsplit(['.', '\\', '/']).next().unwrap_or("");
            let names = if i.alias.is_empty() { last } else { &i.alias };
            for n in names.split(',') {
                let n = n.trim().trim_matches(['(', ')', '{', '}']).trim();
                let (declared, local) = match n.split_once(" as ") {
                    Some((d, l)) => (d.trim(), l.trim()),
                    // An alias of the whole path (`using W = Ext.Widget;`).
                    None if matches!(lang, "python" | "javascript" | "typescript") => {
                        (n, n)
                    }
                    None => (last, n),
                };
                imported.insert(local, declared);
            }
        }
        let mut scopes = std::collections::HashSet::new();
        if qualified {
            let qns = facts
                .classes
                .iter()
                .map(|c| c.class_qn.as_str())
                .chain(facts.definitions.iter().map(|d| d.qualified_name.as_str()))
                .chain(facts.packages.iter().map(String::as_str))
                .chain(facts.type_spans.iter().map(|t| t.name.as_str()));
            for q in qns {
                scopes.extend(q.split(['.', ':', '\\', '/']));
            }
        }
        BasesElsewhere {
            imported,
            scopes,
            qualified,
        }
    }

    /// `name`, the bare name of the base `written`, as the tables hold it.
    fn read(&self, written: &str, name: &str) -> String {
        let path = written.trim().trim_start_matches([':', '\\']);
        let path = path.split(['<', '[', '(']).next().unwrap_or(path);
        let head = path.split(['.', ':', '\\']).next().unwrap_or(path).trim();
        let elsewhere = if head.len() < path.trim().len() {
            (self.qualified && !self.scopes.contains(head)).then_some(name)
        } else {
            self.imported.get(head).copied()
        };
        match elsewhere {
            Some(declared) if !name.is_empty() => format!("{ELSEWHERE}{declared}"),
            _ => name.to_string(),
        }
    }
}

/// A type's or module's name as the file's bases name it: the last path
/// segment, without type or constructor arguments.
pub(crate) fn bare_type_name(t: &str) -> &str {
    let t = t.split(['<', '[', '(']).next().unwrap_or(t).trim();
    t.rsplit(['.', ':', '\\']).next().unwrap_or(t).trim()
}

/// The receiver type a Kotlin extension declares, from its signature:
/// `Preference` in `operator fun <T> Preference<Set<T>>.plusAssign(item: T)`.
fn kotlin_extension_receiver<'s>(sig: &'s str, name: &str) -> Option<&'s str> {
    let recv = kotlin_extension_receiver_path(sig, name)?;
    recv.rsplit('.').next()
}

/// [`kotlin_extension_receiver`] with the path as written (`Outer.Inner`).
pub(crate) fn kotlin_extension_receiver_path<'s>(
    sig: &'s str,
    name: &str,
) -> Option<&'s str> {
    let at = sig.find("fun ")? + 4;
    let mut rest = sig[at..].trim_start();
    if rest.starts_with('<') {
        let mut depth = 0usize;
        let mut end = None;
        for (i, ch) in rest.char_indices() {
            match ch {
                '<' => depth += 1,
                '>' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = Some(i + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = rest[end?..].trim_start();
    }
    let recv = &rest[..rest.find(&format!(".{name}("))?];
    let recv = recv.split('<').next()?.trim().trim_end_matches('?');
    recv.split('.')
        .all(|s| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_'))
        .then_some(recv)
}

/// The innermost Zig container around `start..end`; `(0, u32::MAX)` is
/// the file itself.
fn zig_innermost(facts: &FileFacts, start: u32, end: u32) -> (u32, u32) {
    facts
        .type_spans
        .iter()
        .filter(|t| t.start_byte <= start && end <= t.end_byte && !zig_file_alias(t))
        .map(|t| (t.start_byte, t.end_byte))
        .min_by_key(|(s, e)| e - s)
        .unwrap_or((0, u32::MAX))
}

/// A file-level `const Self = @This();`: the span of the whole file.
fn zig_file_alias(t: &cgg_core::TypeSpan) -> bool {
    t.start_byte == 0 && !t.name.contains('.')
}

/// Whether `d` is the function read off an unnamed struct
/// (`const f = struct { fn f() … }.f;`) and `site` is where that constant
/// is in scope: the function and the container around the struct.
fn zig_picked(
    facts: &FileFacts,
    d: &DefRecord,
    around: Option<usize>,
    site: u32,
) -> bool {
    let (start, end) = zig_innermost(facts, d.start_byte, d.end_byte);
    let picked = facts
        .type_spans
        .iter()
        .any(|t| t.start_byte == start && t.end_byte == end && t.kind == d.simple_name);
    let holds = |s: u32, e: u32| s <= site && site < e;
    picked
        && around.is_none_or(|p| {
            let p = &facts.definitions[p];
            holds(p.start_byte, p.end_byte)
        })
        && facts
            .type_spans
            .iter()
            .filter(|t| {
                t.start_byte <= start
                    && end <= t.end_byte
                    && (t.start_byte, t.end_byte) != (start, end)
            })
            .min_by_key(|t| t.end_byte - t.start_byte)
            .is_none_or(|t| holds(t.start_byte, t.end_byte))
}

/// The containers one Zig file names.
struct ZigTypes<'a> {
    facts: &'a FileFacts,
    /// By path (`Tree.Node`), with the containers and functions around
    /// each declaration written out. Two share one when each is declared
    /// in a block of its own (`const H = struct { … }` in two tests).
    by_path: std::collections::HashMap<&'a str, Vec<(u32, u32)>>,
    /// The paths a name can be looked up through: `(path, start, end)`,
    /// innermost first.
    scopes: Vec<(&'a str, u32, u32)>,
}

impl<'a> ZigTypes<'a> {
    fn build(facts: &'a FileFacts) -> Self {
        let mut by_path: std::collections::HashMap<&str, Vec<(u32, u32)>> =
            std::collections::HashMap::new();
        for t in facts.type_spans.iter().filter(|t| !t.name.is_empty()) {
            let span = if zig_file_alias(t) {
                (0, u32::MAX)
            } else {
                (t.start_byte, t.end_byte)
            };
            let spans = by_path.entry(t.name.as_str()).or_default();
            if !spans.contains(&span) {
                spans.push(span);
            }
        }
        let parents: std::collections::HashSet<&str> = by_path
            .keys()
            .filter_map(|n| n.rsplit_once('.').map(|(p, _)| p))
            .collect();
        let mut scopes: Vec<(&str, u32, u32)> = facts
            .type_spans
            .iter()
            .map(|t| (t.name.as_str(), t.start_byte, t.end_byte))
            .chain(
                facts
                    .definitions
                    .iter()
                    .map(|d| (d.qualified_name.as_str(), d.start_byte, d.end_byte)),
            )
            .filter(|(n, _, _)| parents.contains(n))
            .collect();
        scopes.sort_by_key(|(_, s, e)| (e - s, *s));
        Self {
            facts,
            by_path,
            scopes,
        }
    }

    /// The container `recv` (`Node`, `Tree.Node`, `Self`, `@This()`)
    /// names at byte `site`; a `self` of no written type is an instance
    /// of the one around it.
    fn container(&self, recv: &str, site: u32) -> Option<(u32, u32)> {
        if recv == "self" || recv.starts_with("@This") {
            return Some(zig_innermost(self.facts, site, site + 1));
        }
        let spans = self
            .scopes
            .iter()
            .filter(|(_, s, e)| *s <= site && site < *e)
            .find_map(|(n, _, _)| self.by_path.get(format!("{n}.{recv}").as_str()))
            .or_else(|| self.by_path.get(recv))?;
        match spans.as_slice() {
            [one] => Some(*one),
            // The one the call is written in, or none of them.
            many => many
                .iter()
                .filter(|(s, e)| *s <= site && site < *e)
                .min_by_key(|(s, e)| e - s)
                .copied(),
        }
    }
}

/// The callers a bare call is written in: the enclosing definition and
/// the definitions around it (a closure minted inside a method, a local
/// function), innermost first.
fn caller_chain<'d>(
    defs: &'d [DefRecord],
    nesting: &Nesting,
    enclosing: Option<usize>,
) -> Vec<&'d DefRecord> {
    let mut out = Vec::new();
    let mut cur = enclosing;
    while let Some(i) = cur {
        if defs[i]
            .attributes
            .iter()
            .any(|a| a == cgg_core::MODULE_SCOPE_ATTR)
        {
            break;
        }
        out.push(&defs[i]);
        cur = nesting.parent[i];
    }
    out
}

/// What one file says about which members a bare call can reach: each
/// type's bases (class records and the bases its members carry) and the
/// names its imports write.
struct MemberReach {
    bases: std::collections::HashMap<String, Vec<String>>,
    /// Bases as written that [`BasesElsewhere`] finds in no class of the
    /// file.
    elsewhere: std::collections::HashSet<String>,
    import_segments: std::collections::HashSet<String>,
    /// `bases` the other way round: the types that name each one.
    below: std::collections::HashMap<String, Vec<String>>,
    /// The place of the last bare call. A type's methods stand together
    /// and share it, and what it reaches walks the bases each time.
    place: Option<std::rc::Rc<Place>>,
    /// Whether an import is in effect in part of the file only.
    scoped_imports: bool,
}

/// The type bodies of a file by place.
type TypeBodies = cgg_core::nesting::NestedSpans;

/// What [`MemberReach::in_scope`] reads of the place a bare call is
/// written in, beside the calling definitions' spans.
struct Place {
    scope: MemberScope,
    /// No definition holds the call.
    outside: bool,
    own_paths: Vec<String>,
    enclosing: Vec<String>,
    receivers: Vec<String>,
    /// The type bodies holding the call, by index.
    bodies: Vec<u32>,
    /// Every type a member in scope by its type can have.
    reached: std::collections::HashSet<String>,
    /// The answers for the candidates asked about so far, and the calling
    /// definition they hold for where a scoped import may tell two apart.
    memo: std::cell::RefCell<(Option<usize>, std::collections::HashMap<usize, bool>)>,
}

impl MemberReach {
    fn build(facts: &FileFacts) -> Self {
        let mut bases: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let elsewhere = BasesElsewhere::of(facts);
        let mut push = |owner: &str, b: &str| {
            let b = elsewhere.read(b, bare_type_name(b));
            if b.is_empty() {
                return;
            }
            let slot = bases.entry(bare_type_name(owner).to_string()).or_default();
            if !slot.contains(&b) {
                slot.push(b);
            }
        };
        for c in &facts.classes {
            for b in &c.base_types {
                push(&c.class_qn, b);
            }
        }
        for d in &facts.definitions {
            if d.base_types.is_empty() {
                continue;
            }
            if let Some((owner, _)) = crate::names::split_last_segment(&d.qualified_name)
            {
                for b in &d.base_types {
                    push(owner, b);
                }
            }
        }
        let fold = facts.language == "fortran";
        let mut import_segments = std::collections::HashSet::new();
        for imp in &facts.imports {
            // Records of what the file itself declares or exports, not
            // of names it brings into scope.
            // Solidity `using L for T` attaches `L`'s functions to values
            // of `T` (`x.f()`); a bare `f()` still names no library member.
            // A C# namespace the project opens brings types, not members.
            if DECLARATION_RECORD_KINDS.contains(&imp.kind.as_str())
                || imp.kind == "using-for"
                || imp.kind == "using" && imp.alias.is_empty() && imp.is_ambient()
            {
                continue;
            }
            for seg in imp
                .path
                .split(['.', ':', '/', '\\', ' ', ',', '{', '}', '*'])
                .chain(std::iter::once(imp.alias.as_str()))
            {
                let seg = seg.trim();
                if !seg.is_empty() {
                    import_segments.insert(if fold {
                        seg.to_ascii_lowercase()
                    } else {
                        seg.to_string()
                    });
                }
            }
        }
        let mut below: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        for (t, bs) in &bases {
            for b in bs {
                below.entry(b.clone()).or_default().push(t.clone());
            }
        }
        MemberReach {
            bases,
            below,
            elsewhere: facts
                .definitions
                .iter()
                .flat_map(|d| &d.base_types)
                .chain(facts.type_spans.iter().flat_map(|t| &t.bases))
                .flat_map(|b| b.split(" with "))
                .filter(|b| elsewhere.read(b, "x").starts_with(ELSEWHERE))
                .map(str::to_string)
                .collect(),
            import_segments,
            place: None,
            scoped_imports: facts.imports.iter().any(|i| i.scope.is_some()),
        }
    }

    /// The types reached from `start` through at least one recorded base
    /// (depth 8).
    fn ancestors(&self, start: &[&str]) -> std::collections::HashSet<String> {
        Self::reached(&self.bases, start)
    }

    fn reached(
        links: &std::collections::HashMap<String, Vec<String>>,
        start: &[&str],
    ) -> std::collections::HashSet<String> {
        let mut seen: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut reached: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut frontier: Vec<String> = start.iter().map(|s| s.to_string()).collect();
        for _ in 0..8 {
            let mut next = Vec::new();
            for t in std::mem::take(&mut frontier) {
                if !seen.insert(t.clone()) {
                    continue;
                }
                if let Some(bs) = links.get(&t) {
                    for b in bs {
                        reached.insert(b.clone());
                        next.push(b.clone());
                    }
                }
            }
            if next.is_empty() {
                break;
            }
            frontier = next;
        }
        reached
    }

    /// Those of `candidates` the nearest type declares that has one with a
    /// body, from `owner` through its bases in the order they are recorded;
    /// else the nearest declaration. None where a base another file may
    /// declare is nearer.
    fn nearest_members<'d>(
        &self,
        owner: &str,
        candidates: &[(u32, &'d DefRecord)],
    ) -> Vec<(u32, &'d DefRecord)> {
        let mut abstracts = Vec::new();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let mut frontier: Vec<&str> = vec![owner];
        for _ in 0..8 {
            let mut next: Vec<&str> = Vec::new();
            for t in frontier {
                if t.starts_with(ELSEWHERE) {
                    return Vec::new();
                }
                if !seen.insert(t) {
                    continue;
                }
                let (declared, own): (Vec<_>, Vec<_>) = candidates
                    .iter()
                    .copied()
                    .filter(|(_, d)| owner_from_qn(&d.qualified_name) == Some(t))
                    .partition(|(_, d)| d.attributes.iter().any(|a| a == "abstract"));
                if !own.is_empty() {
                    return own;
                }
                if abstracts.is_empty() {
                    abstracts = declared;
                }
                next.extend(self.bases.get(t).into_iter().flatten().map(String::as_str));
            }
            frontier = next;
        }
        abstracts
    }

    /// The place of the bare call at `site`, written in `callers` (innermost
    /// first) and in the type bodies `bodies`.
    fn place(
        &mut self,
        scope: MemberScope,
        facts: &FileFacts,
        callers: &[&DefRecord],
        bodies: Vec<u32>,
    ) -> std::rc::Rc<Place> {
        let strip_anon = |s: &str| -> String {
            if facts.language == "cpp" {
                without_anonymous(s)
            } else {
                s.to_string()
            }
        };
        // The owner paths of the calling definitions: the type each one is
        // a member of and every type or module enclosing that.
        let mut own_paths: Vec<String> = Vec::new();
        let mut enclosing: Vec<String> = Vec::new();
        // Types whose members the calling body sees as its own: an
        // extension's receiver, the bases a definition records.
        let mut receivers: Vec<String> = Vec::new();
        for c in callers {
            let qn = strip_anon(&c.qualified_name);
            if let Some((p, _)) = crate::names::split_last_segment(&qn) {
                own_paths.push(p.to_string());
            }
            // A Kotlin constructor is recorded under its class's own path.
            if facts.language == "kotlin" && c.variant == DefVariant::Constructor {
                enclosing.push(bare_type_name(&qn).to_string());
                own_paths.push(qn.clone());
            }
            let mut cut = qn.as_str();
            while let Some((prefix, _)) = crate::names::split_last_segment(cut) {
                let o = bare_type_name(prefix);
                if !o.is_empty() && !enclosing.iter().any(|e| e == o) {
                    enclosing.push(o.to_string());
                }
                cut = prefix;
            }
            // A Kotlin extension's body sees its receiver's members.
            if facts.language == "kotlin"
                && let Some(recv) =
                    kotlin_extension_receiver(&c.signature_hint, &c.simple_name)
                && !receivers.iter().any(|e| e == recv)
            {
                receivers.push(recv.to_string());
            }
            // The bases a definition's own record names: a Java anonymous
            // class body's base, an extension's conformances.
            for b in c.base_types.iter().filter(|b| !self.elsewhere.contains(*b)) {
                let b = bare_type_name(b);
                if !b.is_empty() && !receivers.iter().any(|e| e == b) {
                    receivers.push(b.to_string());
                }
            }
        }
        if let Some(p) = &self.place
            && p.scope == scope
            && p.outside == callers.is_empty()
            && p.own_paths == own_paths
            && p.enclosing == enclosing
            && p.receivers == receivers
            && p.bodies == bodies
        {
            return p.clone();
        }
        // The types whose bodies hold the call, where the plugin records
        // them (Scala, Zig): a definition local to a block may carry no
        // owner in its name. With them, the bases they record (an
        // anonymous class `new T { … }` names no type of its own) and the
        // types a Scala self-type names, whose members the body sees.
        let mut span_types: Vec<&str> = Vec::new();
        for t in bodies.iter().map(|&i| &facts.type_spans[i as usize]) {
            // An anonymous class's bases are written as one compound type
            // (`Publisher[T] with Probe`).
            for n in std::iter::once(t.name.as_str())
                .chain(
                    t.bases
                        .iter()
                        .flat_map(|b| b.split(" with "))
                        .filter(|b| !self.elsewhere.contains(*b)),
                )
                .chain(t.self_types.iter().map(String::as_str))
                .map(|n| bare_type_name(n.split(['[', '(']).next().unwrap_or(n)))
            {
                if !n.is_empty() && !span_types.contains(&n) {
                    span_types.push(n);
                }
            }
        }
        let mut reached = self.ancestors(&span_types);
        reached.extend(span_types.iter().map(|t| t.to_string()));
        let recv: Vec<&str> = receivers.iter().map(String::as_str).collect();
        reached.extend(self.ancestors(&recv));
        reached.extend(receivers.iter().cloned());
        if scope == MemberScope::Own {
            let own: Vec<&str> = own_paths.iter().map(|p| bare_type_name(p)).collect();
            reached.extend(self.ancestors(&own));
        } else {
            // Inherited by the calling type or one enclosing it, or (by
            // dispatch) an override below it.
            let enc: Vec<&str> =
                enclosing.iter().map(String::as_str).chain(recv).collect();
            reached.extend(self.ancestors(&enc));
            reached.extend(Self::reached(&self.below, &enc));
        }
        let place = std::rc::Rc::new(Place {
            scope,
            outside: callers.is_empty(),
            own_paths,
            enclosing,
            receivers,
            bodies,
            reached,
            memo: Default::default(),
        });
        self.place = Some(place.clone());
        place
    }

    /// Whether a bare call at `site`, written in `callers` (innermost
    /// first), can name `d` unqualified. Anything that is not a member of
    /// a type or module (a free function, a constructor, which a
    /// construction names by its class) is not judged here.
    /// [`MemberReach::in_scope`], memoized per place, calling definition
    /// and candidate (`callers` is a function of `enclosing`).
    #[allow(clippy::too_many_arguments)]
    fn in_scope_at(
        &self,
        scope: MemberScope,
        (facts, bodies): (&FileFacts, &TypeBodies),
        enclosing: Option<usize>,
        callers: &[&DefRecord],
        place: &Place,
        d_index: usize,
        d: &DefRecord,
        site: u32,
    ) -> bool {
        // What the calling definitions themselves decide, apart from their
        // place.
        if d.variant == DefVariant::Constructor || d.is_nested_fn() {
            return true;
        }
        if scope == MemberScope::Span {
            return self.in_scope(scope, (facts, bodies), place, d, site);
        }
        // A function a macro defines (gtest `TEST_F(Fixture, Name)`, an
        // ALL-CAPS name) is a member of a class the source does not
        // write: not judged.
        if facts.language == "cpp"
            && callers.iter().any(|c| {
                c.simple_name.len() > 1
                    && c.simple_name.chars().all(|ch| {
                        ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_'
                    })
            })
        {
            return true;
        }
        // A definition nested in the calling one is in its lexical scope,
        // whatever its qualified name says. A Scala or Kotlin constructor
        // spans its class: what a type nested in the class declares is not
        // in the class's scope.
        if callers.iter().any(|c| {
            c.start_byte <= d.start_byte
                && d.end_byte <= c.end_byte
                && !c.is_object_initializer()
                && !(c.variant == DefVariant::Constructor
                    && matches!(facts.language.as_str(), "scala" | "kotlin"))
        }) {
            return true;
        }
        let mut memo = place.memo.borrow_mut();
        if self.scoped_imports && memo.0 != enclosing {
            *memo = (enclosing, Default::default());
        }
        *memo
            .1
            .entry(d_index)
            .or_insert_with(|| self.in_scope(scope, (facts, bodies), place, d, site))
    }

    /// [`MemberReach::in_scope_at`] by the place of the call alone.
    fn in_scope(
        &self,
        scope: MemberScope,
        (facts, bodies): (&FileFacts, &TypeBodies),
        place: &Place,
        d: &DefRecord,
        site: u32,
    ) -> bool {
        if scope == MemberScope::Span {
            // The innermost container holding the declaration must hold
            // the call too.
            let container = facts
                .type_spans
                .iter()
                .filter(|t| t.start_byte <= d.start_byte && d.end_byte <= t.end_byte)
                .min_by_key(|t| t.end_byte - t.start_byte);
            return container.is_none_or(|t| t.start_byte <= site && site < t.end_byte);
        }
        if !is_judged_member(facts, d) {
            return true;
        }
        if scope == MemberScope::Never {
            return false;
        }
        // Outside every definition (a module or class body under
        // `--module-scope-calls`): which type or module the call is
        // written in is not known from the qualified names; not judged.
        if place.outside {
            return true;
        }
        // Scala: a class and its companion object share an owner name
        // (`Circle::unit`), but neither body sees the other's members
        // unqualified; only an import (`import Circle._`) brings them in.
        if facts.language == "scala" && scala_companion_apart(facts, bodies, d, site) {
            return false;
        }
        let d_qn = if facts.language == "cpp" {
            without_anonymous(&d.qualified_name)
        } else {
            d.qualified_name.clone()
        };
        let Some((owner_path, simple)) = crate::names::split_last_segment(&d_qn) else {
            return true;
        };
        // A member named like its type is its constructor (`Node(…)`
        // constructs a Dart `Node`), which a construction names by class.
        // An owner that is a reserved word is no type (a Dart top-level
        // function the grammar read after a `const` declaration).
        if bare_type_name(owner_path) == simple
            || facts.language == "dart"
                && matches!(
                    bare_type_name(owner_path),
                    "const" | "final" | "var" | "late" | "static" | "external"
                )
        {
            return true;
        }
        // A Kotlin companion object's members are its class's.
        let owner_path = if facts.language == "kotlin" {
            owner_path.strip_suffix(".Companion").unwrap_or(owner_path)
        } else {
            owner_path
        };
        let owner = bare_type_name(owner_path);
        // By the type itself, then by the path of a type around the call.
        if place.reached.contains(owner)
            || place.own_paths.iter().any(|p| {
                p == owner_path
                    || scope != MemberScope::Own
                        && p.strip_prefix(owner_path)
                            .is_some_and(|r| r.starts_with('.') || r.starts_with(':'))
            })
        {
            return true;
        }
        // Brought into scope by an import the file writes (`using static
        // A.Other;`, `import static p.Other.helper;`, `import Other`,
        // `use other`, `import Obj._`).
        let key = if facts.language == "fortran" {
            owner.to_ascii_lowercase()
        } else {
            owner.to_string()
        };
        self.import_segments.contains(&key)
    }
}

/// Whether `d` is a member of a type or module, which a bare call reaches
/// by its place. A constructor is named by its class and not judged so.
pub(crate) fn is_judged_member(facts: &FileFacts, d: &DefRecord) -> bool {
    // Scala, Elixir and Fortran record a member as a function with an
    // owner in its qualified name; elsewhere the variant says.
    if matches!(facts.language.as_str(), "scala" | "elixir" | "fortran") {
        crate::names::split_last_segment(&d.qualified_name).is_some()
    } else {
        (is_method_variant(d.variant) || is_async_method(d))
            && !d.attributes.iter().any(|a| a == cgg_core::FRIEND_ATTR)
    }
}

/// Whether `d` is a member of a Scala class, trait or object whose
/// companion (the same name, the other kind) holds `site`, with no import
/// of the type's members in the file.
fn scala_companion_apart(
    facts: &FileFacts,
    bodies: &TypeBodies,
    d: &DefRecord,
    site: u32,
) -> bool {
    // A case class's synthesized `apply`/`unapply` are its companion
    // object's members, though recorded at the class.
    if scala_companion_synthesized(&d.simple_name, &d.attributes) {
        return false;
    }
    let innermost = |b: u32| {
        bodies
            .holding(b)
            .into_iter()
            .map(|i| &facts.type_spans[i as usize])
            .filter(|t| {
                !t.name.is_empty()
                    && matches!(t.kind.as_str(), "class" | "trait" | "object" | "enum")
            })
            .min_by_key(|t| t.end_byte - t.start_byte)
    };
    let (Some(def_ty), Some(site_ty)) = (innermost(d.start_byte), innermost(site)) else {
        return false;
    };
    if def_ty.name != site_ty.name
        || def_ty.start_byte == site_ty.start_byte
        || (def_ty.kind == "object") == (site_ty.kind == "object")
    {
        return false;
    }
    let last = def_ty.name.rsplit('.').next().unwrap_or(&def_ty.name);
    !facts
        .imports
        .iter()
        .filter(|i| i.visible_at(site))
        .any(|i| i.path.split(['.', ' ', '{', '}', ',']).any(|s| s == last))
}

/// A member Scala synthesizes in a case class's companion object
/// (`apply`, `unapply`), which cgg records at the class.
pub(crate) fn scala_companion_synthesized(name: &str, attributes: &[String]) -> bool {
    matches!(name, "apply" | "unapply")
        && attributes.iter().any(|a| a == "derive:scala.case")
}

/// How a file's definitions nest, computed once per file: each
/// definition's innermost strictly-enclosing definition (an identical
/// span — an overload, a re-declaration — does not enclose).
struct Nesting {
    parent: Vec<Option<usize>>,
    /// Definition indices by start byte (outermost first at equal starts).
    by_start: Vec<usize>,
}

impl Nesting {
    fn build(defs: &[DefRecord]) -> Self {
        let mut by_start: Vec<usize> = (0..defs.len()).collect();
        by_start.sort_by(|&a, &b| {
            defs[a]
                .start_byte
                .cmp(&defs[b].start_byte)
                .then(defs[b].end_byte.cmp(&defs[a].end_byte))
                .then(a.cmp(&b))
        });
        // `innermost` must never return the module scope either — a
        // caller of last resort is not a lexical container. Nor is what
        // an object runs the function its members are declared in.
        by_start.retain(|&i| {
            !defs[i].is_object_initializer()
                && !defs[i]
                    .attributes
                    .iter()
                    .any(|a| a == cgg_core::MODULE_SCOPE_ATTR)
        });
        let mut parent = vec![None; defs.len()];
        let mut open: Vec<usize> = Vec::new();
        for &i in &by_start {
            // The synthetic module-scope definition encloses every span
            // by construction (see
            // `FileFacts::inject_module_scope_def`). Nesting must not
            // see it: a parent for every top-level definition would
            // change what the parent-based rules below answer.
            // `enclosing_def_index` is the only reader that must find
            // it, and it walks `facts.definitions` directly.
            if defs[i]
                .attributes
                .iter()
                .any(|a| a == cgg_core::MODULE_SCOPE_ATTR)
            {
                continue;
            }
            let (s, e) = (defs[i].start_byte, defs[i].end_byte);
            while open
                .last()
                .is_some_and(|&o| !(defs[o].start_byte <= s && e <= defs[o].end_byte))
            {
                open.pop();
            }
            // The innermost open span that strictly encloses this one.
            parent[i] = open.iter().rev().copied().find(|&o| {
                let (os, oe) = (defs[o].start_byte, defs[o].end_byte);
                os <= s && e <= oe && (os, oe) != (s, e) && !Self::beside(defs, o, i)
            });
            open.push(i);
        }
        Nesting { parent, by_start }
    }

    /// Whether `inner` is a member of the type whose merged initializer
    /// `outer` is (`plugins::merge_class_initializers`): one that spans it,
    /// written between two properties, and is no function around it.
    fn beside(defs: &[DefRecord], outer: usize, inner: usize) -> bool {
        let (o, i) = (&defs[outer], &defs[inner]);
        matches!(
            o.simple_name.as_str(),
            cgg_core::STATIC_INITIALIZER_NAME | cgg_core::INSTANCE_INITIALIZER_NAME
        ) && !i.is_minted_closure()
            && !i.is_nested_fn()
            && o.qualified_name.strip_suffix(&o.simple_name)
                == i.qualified_name.strip_suffix(&i.simple_name)
    }

    /// The innermost definition containing `byte`.
    fn innermost(&self, defs: &[DefRecord], byte: u32) -> Option<usize> {
        let pos = self
            .by_start
            .partition_point(|&i| defs[i].start_byte <= byte);
        // Walk back from the last definition starting at or before
        // `byte`; climb its parents until one contains the byte.
        for &start in self.by_start[..pos].iter().rev().take(64) {
            let mut cur = Some(start);
            while let Some(i) = cur {
                if defs[i].start_byte <= byte && byte < defs[i].end_byte {
                    return Some(i);
                }
                cur = self.parent[i];
            }
        }
        None
    }
}

/// Languages whose functions nest lexically: a function declared inside
/// another is visible by bare name only within it, and the innermost
/// declaration shadows outer ones (an OCaml `let rec go` in each of three
/// functions of one file; a JavaScript helper nested in a component).
/// Go (WS27): a `name := func(…) {…}` closure is a definition nested in
/// its function, visible by name only there; six tests of one file each
/// declaring `httpStubs := func…` are six scopes, not one ambiguous name.
pub(crate) fn lexically_scoped(language: &str) -> bool {
    matches!(
        language,
        "python"
            | "go"
            | "javascript"
            | "typescript"
            | "lua"
            | "ocaml"
            | "fsharp"
            | "scala"
            | "kotlin"
            | "swift"
            | "rust"
            | "dart"
            | "haskell"
            | "julia"
            | "nix"
            | "starlark"
            | "r"
            // A function declared in another is gone when that one returns;
            // what it calls meanwhile still sees it, so one out of scope is
            // a guess, not refused.
            | "powershell"
            // Only its `letfn` local functions nest (WS37).
            | "clojure"
    )
}

/// Whether the PowerShell member call `r` can be a call of the method
/// `qualified`, as far as its name goes. Every .NET value has a `ToString`,
/// so on a receiver of unknown type that name says nothing about a class.
pub(crate) fn powershell_member_reaches(r: &RefRecord, qualified: &str) -> bool {
    const ANY_VALUE: &[&str] = &["ToString", "Equals", "GetHashCode", "GetType"];
    r.typed_receiver
        || r.receiver_hint.eq_ignore_ascii_case("this")
        || !ANY_VALUE.iter().any(|m| r.name.eq_ignore_ascii_case(m))
        || owner_from_qn(qualified) == Some(r.receiver_hint.as_str())
}

/// Julia: whether code of the function `caller_qn` sees the function
/// `callee_qn` by its bare name. Each is in the module its qualified name
/// is under (`Outer.Inner.deep` in `Outer.Inner`); a definition in no
/// module (a file `include`d into one) is visible, and code in none sees
/// any. Otherwise the modules are the same, or the callee's is one the
/// file `using`s (relative `.M`/`..M` too) at the site, or the name is
/// selected (`using M: f`, `import M: f`).
pub(crate) fn julia_module_sees(
    facts: &FileFacts,
    caller_qn: &str,
    callee_qn: &str,
    site: u32,
) -> bool {
    let module = |qn: &str| qn.rsplit_once('.').map(|(m, _)| m.to_string());
    let (Some(from), Some(to)) = (module(caller_qn), module(callee_qn)) else {
        return true;
    };
    // The caller's own module, or one enclosing it: a method extending
    // another module's function (`Genie.Router.error(…) = …` written in
    // module `Json`) is named under that module but runs in the module
    // writing it, which a qualified name cannot tell from a submodule.
    if from == to
        || from
            .strip_prefix(to.as_str())
            .is_some_and(|r| r.starts_with('.'))
    {
        return true;
    }
    // A path ends `to` on a segment boundary: `Inner` and `Outer.Inner`
    // both name `Outer.Inner`.
    let names = |path: &str, target: &str| {
        let p = path.trim().trim_start_matches('.');
        !p.is_empty()
            && (target == p
                || target
                    .strip_suffix(p)
                    .is_some_and(|head| head.ends_with('.')))
    };
    facts
        .imports
        .iter()
        .filter(|i| i.visible_at(site))
        .any(|i| {
            match i.kind.as_str() {
                // `import M` binds `M` only; `using M` brings its names.
                "using" => names(&i.path, &to),
                "import-name" => names(&i.path, callee_qn),
                _ => false,
            }
        })
}

/// Whether an F# callable is a `let`, not a member: only its own scope or
/// the path of its module names it, never a value (`x.f`).
pub(crate) fn fsharp_let(signature: &str) -> bool {
    let mut s = signature.trim_start();
    while let Some((_, rest)) = s.strip_prefix("[<").and_then(|r| r.split_once(">]")) {
        s = rest.trim_start();
    }
    matches!(s.split_whitespace().next(), Some("let" | "and"))
}

/// Whether an F# `let` is in scope in its own body: `let rec`, or an `and`
/// after one.
fn fsharp_let_rec(signature: &str) -> bool {
    signature
        .split_whitespace()
        .find(|w| matches!(*w, "let" | "and"))
        .is_some_and(|w| w == "and")
        || signature.split_whitespace().any(|w| w == "rec")
}

/// Whether the F# call `recv.f` can reach `callee_qn`, a `let` of module
/// (or type) `M` named `M.f`: when `M` is what `recv` ends in.
pub(crate) fn fsharp_let_through(receiver: &str, callee_qn: &str) -> bool {
    let last = |p: &str| p.rsplit('.').next().unwrap_or(p).trim().to_string();
    callee_qn
        .rsplit_once('.')
        .is_some_and(|(module, _)| last(module) == last(receiver))
}

/// F#: the byte at which the bare name of the function `callee_qn`, written
/// at `written`, comes into scope for code of `caller_qn` at `site`: where
/// it is written when its module is the caller's or one around it, else the
/// last `open` of its module before the site. `None` when neither holds. A
/// later binding hides an earlier one.
fn fsharp_bound_at(
    facts: &FileFacts,
    caller_qn: &str,
    callee_qn: &str,
    written: u32,
    site: u32,
) -> Option<u32> {
    let module = |qn: &'_ str| qn.rsplit_once('.').map_or(0, |(m, _)| m.len());
    let from = &caller_qn[..module(caller_qn)];
    let to = &callee_qn[..module(callee_qn)];
    let around = to.is_empty()
        || from
            .strip_prefix(to)
            .is_some_and(|r| r.is_empty() || r.starts_with('.'));
    if around {
        return (written <= site).then_some(written);
    }
    facts
        .imports
        .iter()
        .filter(|i| i.kind == "open" && i.site_byte <= site && i.visible_at(site))
        .filter(|i| {
            let p = i.path.trim();
            to.strip_suffix(p)
                .is_some_and(|head| head.is_empty() || head.ends_with('.'))
        })
        .map(|i| i.site_byte)
        .max()
}

/// The candidates for a bare Rust name that the inline modules of the file
/// leave in scope at `rref` (`RustModules::in_scope`). Macros, code a macro
/// generated, and calls inside it have no module of their own to judge by
/// and pass through.
fn rust_in_scope<'f>(
    facts: &'f FileFacts,
    modules: &crate::rust_modules::RustModules<'_>,
    nesting: &Nesting,
    candidates: Vec<Candidate<'f>>,
    enclosing: Option<usize>,
    rref: &cgg_core::RefRecord,
) -> Vec<Candidate<'f>> {
    use crate::rust_modules::scoped_by_module;
    if candidates.is_empty()
        || !candidates
            .iter()
            .all(|(_, d)| scoped_by_module(&d.attributes))
        || enclosing.is_some_and(|i| !scoped_by_module(&facts.definitions[i].attributes))
    {
        return candidates;
    }
    // A function nested in another is an item of that function's body, not
    // of the module; one whose function does not hold the site is a last
    // resort, for a name no `use` brings (the lexical scoping marks it).
    let site = rref.site_byte;
    let (local, items): (Vec<Candidate>, Vec<Candidate>) = candidates
        .into_iter()
        .partition(|(i, _)| nesting.parent[*i as usize].is_some());
    let around: Vec<Candidate> = local
        .iter()
        .copied()
        .filter(|(i, _)| {
            nesting.parent[*i as usize].is_some_and(|p| {
                let p = &facts.definitions[p];
                p.start_byte <= site && site < p.end_byte
            })
        })
        .collect();
    if !around.is_empty() {
        return around;
    }
    let def = |c: Candidate<'f>| (c.1.start_byte, c.1.qualified_name.as_str());
    if let Some(found) = modules.in_scope(&items, def, &rref.name, site) {
        return found;
    }
    if local.is_empty() || modules.imports_name(&rref.name, site) {
        return Vec::new();
    }
    local
}

/// The candidates left once the functions local to a block
/// ([`FileFacts::local_functions`]) are judged by it. A bare name is the
/// one of the innermost block holding the call, over any function outside
/// it (Kotlin: that takes the arguments); a local whose block does not
/// hold the call is nothing it can reach, and neither is one through a
/// receiver, unless it is a Kotlin extension.
fn by_block_scope<'f>(
    facts: &FileFacts,
    mut candidates: Vec<Candidate<'f>>,
    rref: &cgg_core::RefRecord,
    bare: bool,
) -> Vec<Candidate<'f>> {
    if facts.local_functions.is_empty() {
        return candidates;
    }
    let kotlin = facts.language == "kotlin";
    let scope = |d: &DefRecord| facts.local_functions.get(&d.start_byte).copied();
    let site = rref.site_byte;
    candidates.retain(|(_, d)| {
        scope(d).is_none_or(|(from, to)| {
            from <= site
                && site < to
                && (bare
                    || kotlin
                        && crate::cross_file::is_kotlin_extension(
                            &d.signature_hint,
                            &d.simple_name,
                        ))
                && !(kotlin
                    && rref.arity.is_some_and(|n| {
                        crate::type_hints::accepts_arity(d.arity_signature(), n)
                            == Some(false)
                    }))
        })
    });
    let innermost = candidates
        .iter()
        .filter_map(|(_, d)| scope(d))
        .map(|(_, to)| to)
        .min();
    if bare && innermost.is_some() {
        candidates.retain(|(_, d)| scope(d).map(|(_, to)| to) == innermost);
    }
    candidates
}

/// Lua: where a `local` function's binding comes into scope, `None` for
/// any other definition. `local function f` is in scope from its own
/// start (its body may recurse); `local f = function … end` only after the
/// declaration. The plugin reads both signatures off the declaration, so
/// both start `local `.
pub(crate) fn lua_local_scope_start(d: &DefRecord) -> Option<u32> {
    let sig = d.signature_hint.trim_start();
    if sig.starts_with("local function") {
        Some(d.start_byte)
    } else if sig.starts_with("local ") {
        Some(d.end_byte)
    } else {
        None
    }
}

/// Whether a definition is a member of a type rather than a free
/// function.
/// A same-name candidate: its index in `definitions`, and the record.
type Candidate<'a> = (u32, &'a DefRecord);
/// A byte range, `start..end`.
type Span = (u32, u32);

fn is_method_variant(v: DefVariant) -> bool {
    matches!(
        v,
        DefVariant::InherentMethod
            | DefVariant::TraitMethod
            | DefVariant::TraitDefaultMethod
            | DefVariant::StaticMethod
            | DefVariant::ClassMethod
            | DefVariant::Constructor
            | DefVariant::Destructor
            | DefVariant::Property
    )
}

/// `async` replaces the scope-derived variant (`AsyncFunction` for an
/// `async fn` in an `impl` as much as for a free one), so the variant
/// alone cannot say "method". The qualified name can: an owner that is a
/// type — capitalised, or a `<T as Trait>` wrapper — makes it one.
fn is_async_method(d: &DefRecord) -> bool {
    if d.variant != DefVariant::AsyncFunction {
        return false;
    }
    let qn = d.qualified_name.as_str();
    let prefix = qn
        .strip_suffix(d.simple_name.as_str())
        .unwrap_or(qn)
        .trim_end_matches([':', '.']);
    if prefix.ends_with('>') {
        return true;
    }
    prefix
        .rsplit(['.', ':'])
        .next()
        .is_some_and(|owner| owner.starts_with(|c: char| c.is_uppercase()))
}

/// The scope declaring the class a constructor makes: `p.Outer` for Java's
/// `p.Outer.C.C` and for Kotlin's `p.Outer.C`, whose class is its own
/// constructor. `None` at the top of the default package.
fn jvm_class_scope<'q>(language: &str, constructor_qn: &'q str) -> Option<&'q str> {
    let class = match language {
        "kotlin" => constructor_qn,
        _ => constructor_qn.rsplit_once('.')?.0,
    };
    Some(class.rsplit_once('.')?.0)
}

/// Languages whose class records ([`FileFacts::classes`]) list every
/// class a file declares with all its bases: a class with no recorded
/// base has none, so a `self` call in it reaches no other class of the
/// file.
const CLASS_RECORD_LANGS: &[&str] =
    &["python", "java", "apex", "kotlin", "csharp", "php", "ruby"];

/// Languages whose `self`/`this` call reaches the calling class's
/// members: the
/// class, its bases and, by dispatch, the classes derived from it. Not
/// Rust or Go, whose methods are no class's inheritance, nor C++, whose
/// bare calls `c_member_in_scope` scopes already.
const SELF_SCOPED_LANGS: &[&str] = &[
    "python",
    "java",
    "apex",
    "kotlin",
    "csharp",
    "php",
    "ruby",
    "javascript",
    "typescript",
    "dart",
    "swift",
    "scala",
    "groovy",
];

/// Whether a `self`/`this` call the intra-file linker left goes to the
/// calling class's base chain in cross-file. Scala (`resolve_scala_bare`)
/// and PHP (`libscope`) have their own, and Rust's `self` is no class's.
/// Languages whose overload resolution reads the members a class
/// inherits beside its own, so a call none of the class's own overloads
/// can take is to an inherited one. Not C++ (a derived member of the name
/// hides every base overload) nor TypeScript (an override must take the
/// base's calls). Kept in step with `cross_file::OverloadFit::new`.
pub(crate) fn inherits_overloads(lang: &str) -> bool {
    matches!(
        lang,
        "java" | "apex" | "csharp" | "kotlin" | "groovy" | "scala" | "swift" | "ql"
    )
}

pub(crate) fn self_receiver_reaches_bases(lang: &str, receiver: &str) -> bool {
    let this = match lang {
        "python" | "ruby" | "swift" => "self",
        "java" | "apex" | "kotlin" | "csharp" | "dart" | "javascript" | "typescript"
        | "groovy" => "this",
        _ => return false,
    };
    receiver == this
}

/// Whether `d` is a member of a class for the `self`/`this` scoping:
/// a method variant, or a Scala `def` with an owner (the Scala plugin
/// records class members as free functions under their type's name).
fn is_class_member(language: &str, d: &DefRecord) -> bool {
    is_method_variant(d.variant)
        || is_async_method(d)
        || (language == "scala"
            && d.variant == DefVariant::FreeFunction
            && owner_from_qn(&d.qualified_name).is_some())
}

/// How the owner of a candidate member stands to the calling class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClassRelation {
    /// The calling class, one of its bases, or a class lexically
    /// enclosing it (and their bases).
    InScope,
    /// A class derived from the calling class: reached only by dispatch
    /// on the object's run-time type.
    Derived,
    /// Any other class of the file.
    Unrelated,
}

/// The classes a file declares, by simple name, with the bases each
/// names (simple names), read from the file's class records and the
/// bases its methods carry: what a `self`/`this` call can reach.
#[derive(Default)]
struct FileClasses {
    bases: std::collections::HashMap<String, Vec<String>>,
    /// Classes with a class record of their own.
    recorded: std::collections::HashSet<String>,
    /// Python classes with a base a call computes (`class
    /// A(make_base())`): which class that is is known only at run time,
    /// so a chain through one is open.
    computed: std::collections::HashSet<String>,
    /// JS/TS classes whose base is a mixin call (`extends Boot(Rest)`):
    /// what they inherit is read across files (`js_mixins`).
    mixed: std::collections::HashSet<String>,
    /// JS/TS: the fields a class's constructor keeps a parameter in.
    stored: std::collections::HashSet<(String, String)>,
    /// Some class has a base [`BasesElsewhere`] finds in no class of the
    /// file.
    leaves_file: bool,
    /// [`FileClasses::with_ancestors`], by class.
    chains: std::cell::RefCell<
        std::collections::HashMap<String, std::rc::Rc<std::collections::HashSet<String>>>,
    >,
}

/// A Python base the plugin recorded as the call that computes it
/// (`make_base()`, `six.with_metaclass(M, B)`), not a class name. Not
/// Kotlin or Scala, whose `Base()` is the base class's constructor, nor
/// Ruby, whose computed bases (`Struct.new(:a)`, `Data.define(:a)`) are
/// the library's classes, never one of the file's.
fn is_computed_base(language: &str, b: &str) -> bool {
    language == "python" && b.contains('(')
}

/// A type as written in a class header, reduced to its simple name:
/// `nn.Module` → `Module`, `Base<T>`/`Generic[T]` → `Base`/`Generic`,
/// Kotlin `Base()` → `Base`, PHP `\P\Base` → `Base`.
fn class_simple_name(t: &str) -> &str {
    let t = t.trim();
    let t = t.find(['<', '[', '(']).map_or(t, |i| &t[..i]).trim_end();
    t.rsplit(['.', ':', '\\', ' ']).next().unwrap_or(t).trim()
}

impl FileClasses {
    fn build(facts: &FileFacts) -> Self {
        let mut out = FileClasses::default();
        let elsewhere = BasesElsewhere::of(facts);
        for c in &facts.classes {
            let name = class_simple_name(&c.class_qn).to_string();
            if name.is_empty() {
                continue;
            }
            out.recorded.insert(name.clone());
            if c.base_types
                .iter()
                .any(|b| is_computed_base(&facts.language, b))
            {
                out.computed.insert(name.clone());
            }
            let bases = out.bases.entry(name).or_default();
            for b in &c.base_types {
                if is_computed_base(&facts.language, b) {
                    continue;
                }
                let b = elsewhere.read(b, class_simple_name(b));
                if !b.is_empty() && !bases.contains(&b) {
                    bases.push(b);
                }
            }
        }
        for d in &facts.definitions {
            if !(is_class_member(&facts.language, d)) {
                continue;
            }
            let Some(owner) = owner_from_qn(&d.qualified_name) else {
                continue;
            };
            let owner = class_simple_name(owner);
            if owner.is_empty() {
                continue;
            }
            if d.base_types
                .iter()
                .any(|b| is_computed_base(&facts.language, b))
            {
                out.computed.insert(owner.to_string());
            }
            let bases = out.bases.entry(owner.to_string()).or_default();
            for b in &d.base_types {
                if is_computed_base(&facts.language, b) {
                    continue;
                }
                let b = elsewhere.read(b, class_simple_name(b));
                if !b.is_empty() && b != owner && !bases.contains(&b) {
                    bases.push(b);
                }
            }
        }
        if matches!(facts.language.as_str(), "javascript" | "typescript") {
            out.read_js(facts);
        }
        out.leaves_file = out
            .bases
            .values()
            .flatten()
            .any(|b| b.starts_with(ELSEWHERE));
        out
    }

    fn read_js(&mut self, facts: &FileFacts) {
        for v in &facts.view_refs {
            if v.kind == cgg_lang::plugins::CLASS_BASES_KIND
                && v.detail
                    .lines()
                    .any(|l| l.starts_with(cgg_lang::plugins::MIXIN_CALL))
            {
                self.mixed.insert(class_simple_name(&v.name).to_string());
            }
        }
        let params = facts.js.iter().flat_map(|j| &j.stored_params);
        let mut fields: std::collections::HashMap<u32, Vec<&str>> =
            std::collections::HashMap::new();
        for p in params {
            fields.entry(p.method).or_default().push(&p.field);
        }
        if fields.is_empty() {
            return;
        }
        for d in &facts.definitions {
            if let (Some(kept), Some(owner)) =
                (fields.get(&d.start_byte), owner_from_qn(&d.qualified_name))
            {
                let owner = class_simple_name(owner);
                self.stored
                    .extend(kept.iter().map(|f| (owner.to_string(), f.to_string())));
            }
        }
    }

    /// JS/TS: whether `this.name()` in the class `c` is read across files
    /// unless a class of its chain in this file declares it: a mixin may
    /// add it, or the constructor was handed it.
    fn js_open(&self, c: &str, name: &str) -> bool {
        (!self.mixed.is_empty() || !self.stored.is_empty())
            && self.with_ancestors(c).iter().any(|c| {
                self.mixed.contains(c)
                    || self.stored.contains(&(c.clone(), name.to_string()))
            })
    }

    fn is_class(&self, name: &str) -> bool {
        self.bases.contains_key(name)
    }

    /// `c` and every class its bases reach through the file's classes.
    fn with_ancestors(&self, c: &str) -> std::rc::Rc<std::collections::HashSet<String>> {
        if let Some(chain) = self.chains.borrow().get(c) {
            return chain.clone();
        }
        let mut seen = std::collections::HashSet::new();
        let mut stack = vec![(c.to_string(), 0u8)];
        while let Some((t, depth)) = stack.pop() {
            if depth > 16 || !seen.insert(t.clone()) {
                continue;
            }
            for b in self.bases.get(&t).into_iter().flatten() {
                stack.push((b.clone(), depth + 1));
            }
        }
        let chain = std::rc::Rc::new(seen);
        self.chains
            .borrow_mut()
            .insert(c.to_string(), chain.clone());
        chain
    }

    /// Whether `c` names a base, so its inheritance is written in the
    /// file (a class of a language without class records, whose base
    /// list may otherwise just be unread).
    fn has_bases(&self, c: &str) -> bool {
        self.bases.get(c).is_some_and(|b| !b.is_empty())
    }

    /// The classes whose members code in `caller_class` sees as its own.
    /// Its qualified name is `caller_qn`, whose other segments name the
    /// classes lexically enclosing it.
    fn seen_from(
        &self,
        caller_class: &str,
        caller_qn: &str,
    ) -> std::collections::HashSet<String> {
        let mut in_scope = (*self.with_ancestors(caller_class)).clone();
        for seg in caller_qn.split(['.', ':', '\\', '#']) {
            let seg = class_simple_name(seg);
            if seg != caller_class && self.is_class(seg) {
                in_scope.extend(self.with_ancestors(seg).iter().cloned());
            }
        }
        in_scope
    }

    /// How a member of `owner` stands to code in `caller_class`, which sees
    /// the members of `in_scope`.
    fn relation(
        &self,
        caller_class: &str,
        in_scope: &std::collections::HashSet<String>,
        owner: &str,
    ) -> ClassRelation {
        if in_scope.contains(owner) {
            ClassRelation::InScope
        } else if self.with_ancestors(owner).contains(caller_class) {
            ClassRelation::Derived
        } else {
            ClassRelation::Unrelated
        }
    }
}

/// The class code at `enclosing` runs in, with the qualified name of the
/// method that places it there: the innermost enclosing definition that
/// is a member of a class of the file (a closure or nested function
/// inside a method runs in the method's class). A Kotlin class is its
/// own constructor callable (`p.S`), named by the class.
fn calling_class<'a>(
    facts: &'a FileFacts,
    nesting: &Nesting,
    classes: &FileClasses,
    enclosing: Option<usize>,
) -> Option<(&'a str, &'a str)> {
    let mut cur = enclosing;
    while let Some(i) = cur {
        let d = &facts.definitions[i];
        if is_class_member(&facts.language, d) {
            let owner = owner_from_qn(&d.qualified_name).map(class_simple_name);
            if let Some(o) = owner.filter(|o| classes.is_class(o)) {
                return Some((o, d.qualified_name.as_str()));
            }
            if d.variant == DefVariant::Constructor && classes.is_class(&d.simple_name) {
                return Some((d.simple_name.as_str(), d.qualified_name.as_str()));
            }
        }
        cur = nesting.parent[i];
    }
    None
}

/// Run the intra-file linker over a single file.
///
/// `def_ids` must contain entries for every `(facts.file, idx)` pair
/// where `idx` is a valid index into `facts.definitions`. Overload sets
/// are bounded by the default fan-out cap; [`link_file_with_cap`] takes
/// the run's `--fanout-cap`.
pub fn link_file(facts: &FileFacts, def_ids: &DefIdMap) -> LinkOutcome {
    link_file_with_cap(facts, def_ids, crate::cross_file::DEFAULT_FANOUT_CAP)
}

/// [`link_file`] with an explicit fan-out cap for overload sets.
pub fn link_file_with_cap(
    facts: &FileFacts,
    def_ids: &DefIdMap,
    fanout_cap: usize,
) -> LinkOutcome {
    link_file_in(facts, def_ids, fanout_cap, None)
}

/// [`link_file_with_cap`] with the run's C++ scopes, by which the names of a
/// C++ file are looked up.
pub fn link_file_in(
    facts: &FileFacts,
    def_ids: &DefIdMap,
    fanout_cap: usize,
    cpp: Option<crate::cpp_scope::CppScope<'_>>,
) -> LinkOutcome {
    let mut out = LinkOutcome::default();
    let resolver_id = ResolverId::new("intra-file");

    let locals = crate::scope::FileLocals::build(facts);
    let nesting = Nesting::build(&facts.definitions);
    let rust_modules = crate::rust_modules::RustModules::build(facts);
    let spans = SpanIndex::build(&facts.definitions);
    // Definition indices by simple name, in order.
    let mut defs_named: std::collections::HashMap<&str, Vec<usize>> =
        std::collections::HashMap::new();
    for (i, d) in facts.definitions.iter().enumerate() {
        defs_named.entry(&d.simple_name).or_default().push(i);
    }
    // Built on the first `self`/`this` call that needs it.
    let file_classes: std::cell::OnceCell<FileClasses> = std::cell::OnceCell::new();
    let zig_types: std::cell::OnceCell<ZigTypes> = std::cell::OnceCell::new();
    // Scala records a class's methods as `FreeFunction`s under the class
    // path: the class, object and trait paths declared here (`Outer::Inner`,
    // as a qualified name spells them), built on first use by the
    // inherited-overload check below.
    let scala_classes: std::cell::OnceCell<std::collections::HashSet<String>> =
        std::cell::OnceCell::new();
    // Names the open-chain test below reads, indexed once per file: it
    // runs for every `self`/`this` site, and scanning every local and
    // definition there made a large class file quadratic.
    type OpenChainNames<'a> = (
        std::collections::HashMap<&'a str, Vec<(u32, u32)>>,
        std::collections::HashSet<&'a str>,
    );
    let open_chain_names: std::cell::OnceCell<OpenChainNames<'_>> =
        std::cell::OnceCell::new();
    // The synthetic module-scope definition, when the run injected one
    // (`--module-scope-calls`): the caller of last resort for references
    // outside every real definition. Absent otherwise — every drop
    // below then behaves exactly as it did before the flag existed.
    let module_src = facts.module_scope.as_ref().and_then(|_| {
        def_ids
            .get(&(facts.file, cgg_core::MODULE_SCOPE_DEF_INDEX))
            .copied()
    });
    // Definitions by start byte, for the calls `ts_namespaces` settled.
    let mut defs_at: std::collections::HashMap<u32, Vec<u32>> =
        std::collections::HashMap::new();
    if !facts.ns_calls.is_empty() {
        for (i, d) in facts.definitions.iter().enumerate() {
            defs_at.entry(d.start_byte).or_default().push(i as u32);
        }
    }
    let object_functions: std::collections::HashSet<u32> =
        crate::js_objects::functions(facts)
            .map(|(start, _)| start)
            .collect();
    // Call sites by callee name, sorted by byte: what a local's
    // initializer calls (WS33).
    let mut calls_named: std::collections::HashMap<&str, Vec<u32>> =
        std::collections::HashMap::new();
    for r in &facts.references {
        // A property read is no more a call than a value ref is: it must
        // not count as "a call to this name" for the local-initializer
        // check either.
        if !r.value_ref && !r.paren_less && !r.property_read {
            calls_named
                .entry(r.name.as_str())
                .or_default()
                .push(r.site_byte);
        }
    }
    for v in calls_named.values_mut() {
        v.sort_unstable();
    }
    let cpp = cpp.filter(|_| facts.language == "cpp");
    let cpp_using: Vec<&cgg_core::CppUsing> = facts.cpp_using.iter().collect();
    let cpp_rooted: std::collections::HashSet<(u32, &str)> = facts
        .cpp_rooted
        .iter()
        .map(|(b, n)| (*b, n.as_str()))
        .collect();
    let cpp_of_constant: std::collections::HashSet<u32> = facts
        .constructions
        .iter()
        .filter(|c| c.literal)
        .map(|c| c.site_byte)
        .collect();
    let cpp_of_object: std::collections::HashMap<u32, &str> = facts
        .constructions
        .iter()
        .filter(|c| c.arity == 1)
        .filter_map(|c| Some((c.site_byte, c.argument.as_deref()?)))
        .collect();
    // A PHP file declaring several namespaces: which function or class a
    // name means there takes the namespace and its `use`s, which
    // `libscope::PhpIndex` reads; a name match in the file does not.
    let php_namespaces = facts.language == "php"
        && facts.imports.iter().filter(|i| i.kind == "package").count() > 1;
    // JS/TS: what a `require` or `await import` in a function binds there.
    let mut scoped_imports: std::collections::HashMap<&str, Vec<(u32, u32)>> =
        Default::default();
    if matches!(facts.language.as_str(), "javascript" | "typescript") {
        for (i, span) in facts.imports.iter().filter_map(|i| Some((i, i.scope?))) {
            for item in i.alias.split(',') {
                let local = item.rsplit_once(" as ").map_or(item, |(_, l)| l).trim();
                scoped_imports.entry(local).or_default().push(span);
            }
        }
        scoped_imports.values_mut().for_each(|v| v.sort_unstable());
    }
    // Built on the first bare call that needs it.
    let mut member_reach: Option<MemberReach> = None;
    let calls_between = |name: &str, from: u32, to: u32| -> bool {
        calls_named.get(name).is_some_and(|v| {
            let i = v.partition_point(|&b| b < from);
            v.get(i).is_some_and(|&b| b < to)
        })
    };
    // At top level a binding has no edge to carry it, so it is reported
    // apart: every bound call (the dead-code pass credits its target),
    // and a handler-factory call (`app.get("/x", makeHandler())`) also
    // when its candidates were not narrowed.
    let factory_sites = facts.factory_call_sites();
    let top_level_binding = |ri: usize,
                             rref: &cgg_core::RefRecord,
                             targets: Vec<CallableId>,
                             confidence: Confidence,
                             bound: bool|
     -> Option<crate::factories::TopLevelBinding> {
        (bound || factory_sites.contains(&ri)).then(|| {
            crate::factories::TopLevelBinding {
                file: facts.file,
                site_byte: rref.site_byte,
                site_line: rref.site_line,
                name: rref.name.clone(),
                targets,
                confidence,
                bound,
                exclusive: false,
            }
        })
    };
    let fsharp_rec = facts.language == "fsharp"
        && facts
            .attributed_containers
            .iter()
            .any(|c| c.attributes.iter().any(|a| a == cgg_core::FSHARP_REC_ATTR));
    let fsharp_extensions = crate::libscope::fs_extension_spans(facts);
    let type_bodies = cgg_core::nesting::NestedSpans::new(
        facts
            .type_spans
            .iter()
            .map(|t| (t.start_byte, t.end_byte))
            .collect(),
    );
    let mut crowds = crate::crowd::Crowds::new(facts);
    let mut refs = facts
        .references
        .iter()
        .enumerate()
        .map(|(ri, rref)| (ri, rref, false))
        .chain(
            facts
                .c_macro_body_refs
                .iter()
                .map(|r| (usize::MAX, r, true)),
        );
    // A call of a name many definitions share (`crowd`) is linked against
    // those of the owner it can mean first, and again against all of them
    // where that leaves nothing.
    let mut again = None;
    while let Some((ri, rref, macro_body, all_named)) = again
        .take()
        .or_else(|| refs.next().map(|(ri, r, body)| (ri, r, body, false)))
    {
        let enclosing = enclosing_def_index(&facts.definitions, &spans, rref);
        let src = enclosing.and_then(|i| def_ids.get(&(facts.file, i as u32)).copied());

        // Value-reference (Issue 4): `register(handler)` names `handler`
        // as a value. Resolve it by name to a same-file callable and emit
        // a `Via::Reference` edge; if it names no known callable, drop it
        // silently — value refs must never reach the unresolved/external
        // buckets.
        // String-reference (shape E): a literal that *names* a callable.
        // Suppression-and-entry-node only, by explicit contract — it
        // never becomes an edge, and it must never reach the unresolved
        // / external buckets either, where it would be reported as a
        // call into third-party code that does not exist.
        if rref.receiver_hint == cgg_core::STRING_REF_HINT {
            continue;
        }

        // A property read (`voxel.feats`) is the property-edge pass's
        // input (`--property-edges`), not an intra-file call. Resolving
        // it here would bind the attribute name to any same-named
        // callable in the file.
        if rref.property_read {
            continue;
        }

        if rref.receiver_hint == cgg_core::VALUE_REF_HINT {
            // Starlark: what the value holds is known (`starlark_names`);
            // cross-file binds it.
            // Fortran likewise (`fortran_names`).
            if matches!(facts.language.as_str(), "starlark" | "fortran")
                && facts.ns_calls.contains_key(&ri)
            {
                continue;
            }
            let Some(src_id) = src.or(module_src) else {
                continue;
            };
            // Rust: a function handed over by its path (`crate::a::settle`)
            // is that module's or type's, whatever this file has.
            let of = rref
                .receiver_module
                .as_deref()
                .filter(|_| facts.language == "rust")
                .map(|q| q.rsplit("::").next().unwrap_or(q))
                .filter(|o| !matches!(*o, "self" | "Self" | "super" | "crate"));
            let matches: Vec<Candidate> = defs_named
                .get(rref.name.as_str())
                .into_iter()
                .flatten()
                .map(|&i| (i, &facts.definitions[i]))
                .filter(|(_, d)| {
                    of.is_none_or(|o| owner_from_qn(&d.qualified_name) == Some(o))
                })
                .map(|(i, d)| (i as u32, d))
                .collect();
            let matches: Vec<u32> = by_block_scope(facts, matches, rref, true)
                .into_iter()
                .map(|(i, _)| i)
                .collect();
            let matches = match &rust_modules {
                Some(m) => {
                    let named = matches
                        .into_iter()
                        .map(|i| (i, &facts.definitions[i as usize]))
                        .collect();
                    rust_in_scope(facts, m, &nesting, named, enclosing, rref)
                        .into_iter()
                        .map(|(i, _)| i)
                        .collect()
                }
                None => matches,
            };
            if let [cand_idx] = matches.as_slice() {
                let dst_def = &facts.definitions[*cand_idx as usize];
                // Anything but a closure bound to the same simple name is
                // a real target for a value-reference edge — a function,
                // a method, a constructor, a property. See the matching
                // check in `cross_file::resolve`.
                if dst_def.variant.to_callable_kind() != CallableKind::Closure {
                    let dst_id = def_ids[&(facts.file, *cand_idx)];
                    out.edges.push(CallEdge {
                        src: src_id,
                        dst: dst_id,
                        site_line: rref.site_line,
                        site_byte: rref.site_byte,
                        confidence: Confidence::Medium,
                        via: Via::Reference,
                        resolver: resolver_id.clone(),
                        weight: 1,
                        uncertain: None,
                        removed: false,
                    });
                }
            }
            continue;
        }

        // SQL routines are named by schema, whatever file creates them: the
        // cross-file pass binds every SQL call (`sql_names`), with the
        // whole run in view. VHDL's design units likewise (`vhdl`), where
        // `f(x)` is as often an array element as a call.
        if matches!(facts.language.as_str(), "vhdl" | "verilog") && rref.paren_less {
            continue;
        }
        // Lean's names depend on namespaces and imports (`lean_names`), which
        // also binds what an attribute names.
        if facts.language == "lean" && rref.value_ref {
            continue;
        }
        if matches!(facts.language.as_str(), "sql" | "vhdl" | "verilog" | "lean") {
            out.unresolved.push(AuditUnresolvedCall::new(
                src.or(module_src),
                facts.file,
                rref.site_line,
                rref.site_byte,
                rref.name.clone(),
                rref.receiver_hint.clone(),
                UnresolvedReason::NoCandidateInFile,
            ));
            continue;
        }

        // Candidate defs by simple-name match in this file — or, for an
        // Erlang `m:f(…)` naming this file's own module, by qualified name.
        let erlang_own = facts.language == "erlang" && rref.name.contains(':');
        // A TypeScript namespace member, settled by scope: the callee is
        // its definition here, or another file's (cross-file binds it), or
        // nothing callable. None of the readings by name below applies.
        // Where another file holds some of the definitions, cross-file
        // binds the call to all of them at once.
        let by_place =
            crate::modules::SETTLED_BY_PLACE.contains(&facts.language.as_str());
        let settled: Option<Vec<(u32, &DefRecord)>> = facts.ns_calls.get(&ri).map(|ns| {
            if by_place && ns.defs.iter().any(|(file, _)| *file != facts.file) {
                return Vec::new();
            }
            ns.defs
                .iter()
                .filter(|(file, _)| *file == facts.file)
                .filter_map(|(_, start)| defs_at.get(start))
                .flatten()
                .map(|&i| (i, &facts.definitions[i as usize]))
                .filter(|(_, d)| by_place || ns.names().any(|n| d.qualified_name == n))
                .collect()
        });
        let ns_hidden = facts.ns_hidden.contains_key(&ri);
        let every: Vec<usize>;
        let by_name = if settled.is_some() || facts.dep_receivers.contains_key(&ri) {
            &[]
        } else if erlang_own {
            every = (0..facts.definitions.len()).collect();
            every.as_slice()
        } else {
            defs_named.get(rref.name.as_str()).map_or(&[][..], |v| v)
        };
        let rust_file = facts.language == "rust";
        let lua_file = facts.language == "lua";
        let few: Option<Vec<usize>> = if all_named
            || by_name.len() < crate::crowd::CROWD
            || erlang_own
            || macro_body
            || ns_hidden
            || rref.not_def.is_some()
            || rust_modules.is_some()
            || cpp.is_some() && cpp_rooted.contains(&(rref.site_byte, rref.name.as_str()))
        {
            None
        } else if let Some(scope) = cpp
            && matches!(rref.receiver_hint.as_str(), "" | "this")
        {
            // Without a `using` of one function, what C++ lookup finds is of
            // a class around the caller or a base of one, or no member.
            src.filter(|_| !rref.dot_call && cpp_using.iter().all(|u| u.directive))
                .and_then(|caller| scope.classes_seen(caller))
                .and_then(|classes| {
                    let id = |i: usize| def_ids[&(facts.file, i as u32)];
                    crowds.of_classes(
                        &rref.name,
                        by_name,
                        &nesting.parent,
                        &classes,
                        scope,
                        id,
                    )
                })
        } else {
            match rref.receiver_hint.as_str() {
                "" => match member_scope(&facts.language) {
                    Some(scope)
                        if !rref.dot_call
                            && enclosing.is_some()
                            && !matches!(
                                scope,
                                MemberScope::Never | MemberScope::Span
                            )
                            && !locals.shadows_bare_call(rref) =>
                    {
                        let callers =
                            caller_chain(&facts.definitions, &nesting, enclosing);
                        let reach =
                            member_reach.get_or_insert_with(|| MemberReach::build(facts));
                        let holding = type_bodies.holding(rref.site_byte);
                        let place = reach.place(scope, facts, &callers, holding);
                        let around = place.own_paths.iter().map(|p| bare_type_name(p));
                        let around =
                            around.chain(place.enclosing.iter().map(String::as_str));
                        (!callers.is_empty())
                            .then(|| {
                                crowds.of_types(
                                    &rref.name,
                                    by_name,
                                    &nesting.parent,
                                    around
                                        .chain(place.reached.iter().map(String::as_str)),
                                    &reach.import_segments,
                                )
                            })
                            .flatten()
                    }
                    _ => None,
                },
                "self" | "Self" | "cls" | "this" => enclosing
                    .and_then(|i| owner_from_qn(&facts.definitions[i].qualified_name))
                    .and_then(|o| {
                        crowds.of_owner(&rref.name, by_name, &nesting.parent, o)
                    }),
                rh => crowds.of_owner(&rref.name, by_name, &nesting.parent, rh),
            }
        };
        // How many of the name's definitions were left aside.
        let mut left_aside = few.as_ref().map_or(0, |f| by_name.len() - f.len());
        let mut candidates: Vec<(u32, &DefRecord)> = few
            .as_deref()
            .unwrap_or(by_name)
            .iter()
            .map(|&i| (i, &facts.definitions[i]))
            .filter(|(_, d)| {
                d.simple_name == rref.name
                    || (erlang_own && d.qualified_name == rref.name)
            })
            // A non-recursive binding is not in scope in its own body
            // (OCaml `let f x = f …` without `rec`, WS14b).
            .filter(|(_, d)| rref.not_def != Some(d.start_byte))
            // Nor a namespace's member where a parameter or a local hides
            // the name it is called through.
            .filter(|(_, d)| !(ns_hidden && facts.ns_members.contains(&d.start_byte)))
            .filter(|(_, d)| !macro_body || !d.attributes.iter().any(|a| a == "macro"))
            // Rust: `reply!(…)` runs the macro, `reply(…)` the function.
            .filter(|(_, d)| {
                !rust_file || d.attributes.iter().any(|a| a == "macro") == rref.macro_call
            })
            // A Clojure `letfn` function is a candidate only inside its
            // form (WS37).
            .filter(|(_, d)| clojure_letfn_visible(facts, d, rref.site_byte))
            // Nor is a var of another namespace the file declares.
            .filter(|(_, d)| {
                facts.language != "clojure"
                    || enclosing.is_none_or(|i| {
                        crate::clojure_ns::namespace(&facts.definitions[i].qualified_name)
                            == crate::clojure_ns::namespace(&d.qualified_name)
                    })
            })
            .filter(|(_, d)| {
                !lua_file || !d.attributes.iter().any(|a| a == cgg_core::LUA_KEYED_ATTR)
            })
            .map(|(i, d)| (i as u32, d))
            .collect();
        // CMake: a command that replaces another calls it as `_name`.
        if facts.language == "cmake"
            && candidates.is_empty()
            && let Some(name) = rref.name.strip_prefix('_')
            && let Some(me) = enclosing.map(|i| &facts.definitions[i])
            && me.simple_name == name
        {
            candidates.extend(
                facts
                    .definitions
                    .iter()
                    .enumerate()
                    .map(|(i, d)| (i as u32, d))
                    .rfind(|(_, d)| {
                        d.simple_name == name && d.start_byte < me.start_byte
                    }),
            );
        }
        if php_namespaces && !rref.value_ref && !rref.receiver_hint.starts_with('$') {
            candidates.clear();
        }
        // PowerShell: `$x.M()` runs a method of a class, never a function,
        // whatever `$x` is.
        if facts.language == "powershell"
            && !rref.value_ref
            && (rref.dot_call || !rref.receiver_hint.is_empty())
        {
            candidates.retain(|(_, d)| {
                d.variant != DefVariant::FreeFunction
                    && powershell_member_reaches(rref, &d.qualified_name)
            });
        }

        // C#: a receiver that names a type of this file means it only when
        // no scope between the site and the type can hold another of the
        // name; otherwise cross-file, which sees every file, decides.
        if facts.language == "csharp"
            && !facts.inline_modules.is_empty()
            && !candidates.is_empty()
            && !matches!(rref.receiver_hint.as_str(), "" | "this" | "super")
        {
            let around = enclosing.map_or("", |i| {
                crate::names::split_last_segment(&facts.definitions[i].qualified_name)
                    .map_or("", |(o, _)| o)
            });
            let ns = crate::cs_types::namespace_at(facts, rref.site_byte);
            candidates.retain(|(_, d)| {
                let Some((owner, _)) =
                    crate::names::split_last_segment(&d.qualified_name)
                else {
                    return true;
                };
                let scope = owner.rsplit_once('.').map_or("", |(o, _)| o);
                scope == ns
                    || scope.len() > ns.len()
                        && (around == scope
                            || around
                                .strip_prefix(scope)
                                .is_some_and(|r| r.starts_with('.')))
            });
        }

        // Scala, Swift, Dart: a function declared in another's body is
        // called bare from inside that function only, where it hides
        // everything of its name further out.
        if candidates.iter().any(|(_, d)| d.is_nested_fn()) {
            let bare = rref.receiver_hint.is_empty() && !rref.dot_call;
            // The span the function is declared for, where the call is in it.
            let around = |d: &DefRecord| {
                d.nested_in
                    .filter(|(a, b)| (*a..*b).contains(&rref.site_byte))
                    .map(|(a, b)| b - a)
            };
            candidates.retain(|(_, d)| !d.is_nested_fn() || bare && around(d).is_some());
            if let Some(nearest) = candidates.iter().filter_map(|(_, d)| around(d)).min()
            {
                candidates.retain(|(_, d)| around(d) == Some(nearest));
            }
        }

        // JS/TS: `const { save } = require('./a')` in a function hides the
        // file's own `save` there.
        if !rref.dot_call
            && rref.receiver_hint.is_empty()
            && let Some(spans) = scoped_imports.get(rref.name.as_str())
            // Past a few siblings none is around it.
            && let Some((s, e)) = spans[..spans.partition_point(|s| s.0 <= rref.site_byte)]
                .iter()
                .rev()
                .take(16)
                .find(|(_, e)| rref.site_byte < *e)
        {
            candidates.retain(|(_, d)| *s < d.start_byte && d.end_byte <= *e);
        }

        // A local may hold a function another returned: judged below.
        if !locals.shadows_bare_call(rref) {
            let bare = rref.receiver_hint.is_empty() && !rref.dot_call;
            candidates = by_block_scope(facts, candidates, rref, bare);
            // Kotlin: a local extension in scope is the nearest of its
            // name. Certain on the very type it extends; else a member of
            // the receiver's type may win over it.
            if !bare
                && let Some(src_id) = src
                && let Some((i, d)) = candidates
                    .iter()
                    .find(|(_, d)| facts.local_functions.contains_key(&d.start_byte))
            {
                let on = kotlin_extension_receiver(&d.signature_hint, &d.simple_name);
                let exact = !rref.weak_receiver_type
                    && on.is_some_and(|t| {
                        t == rref.receiver_hint
                            || t == "String" && rref.receiver_hint == "\"\""
                    });
                out.edges.push(CallEdge {
                    src: src_id,
                    dst: def_ids[&(facts.file, *i)],
                    site_line: rref.site_line,
                    site_byte: rref.site_byte,
                    confidence: if exact {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    },
                    via: Via::Direct,
                    resolver: resolver_id.clone(),
                    weight: 1,
                    uncertain: (!exact).then_some(Uncertainty::GuessedType),
                    removed: false,
                });
                continue;
            }
        }

        // A bare call through a parameter or local calls the value it
        // holds: a definition declared outside the binding's scope is
        // not the callee (`cb()` with a parameter `cb` and a function
        // `cb` at module level). One declared inside it — the arrow
        // function `const cb = () => …` the binding names, a nested
        // function — still is (WS14).
        let mut shadowed_by_local = false;
        let c_family = matches!(facts.language.as_str(), "c" | "cpp" | "objc");
        if crate::scope::calls_kotlin_value(rref) {
            shadowed_by_local = !candidates.is_empty();
            candidates.clear();
        } else if locals.shadows_bare_call(rref)
            && let Some(binding) = locals.binding_decl_at(&rref.name, rref.site_byte)
        {
            let (ls, le, decl) = (binding.start, binding.end, binding.decl);
            // A parameter's scope is its whole function — a named one, or
            // a lambda or closure (`(go) => go()`, `lambda go: go()`,
            // `|go| go()`, `fun go -> go ()`), which `locals` marks as
            // such: only a definition inside that callable can be what
            // the caller passed. A local is bound by an assignment, and
            // may hold a closure another function of the file returns
            // (`is_valid = is_valid_factory(x)` then `is_valid(i)` enters
            // the nested `is_valid`): a definition nested in some other
            // function stays a candidate for it.
            let is_param = binding.param;
            // The function the binding lives in: a definition nested in it
            // is a value the binding may hold (Python `def f` in one branch
            // and `f = g` in another), one outside it is shadowed.
            let (fs, fe) = if is_param {
                (ls, le)
            } else {
                nesting
                    .innermost(&facts.definitions, ls)
                    .map(|i| {
                        (
                            facts.definitions[i].start_byte,
                            facts.definitions[i].end_byte,
                        )
                    })
                    .unwrap_or((ls, le))
            };
            let before = candidates.len();
            // A local holds another function's nested definition only
            // when its initializer calls that function: `teardown :=
            // setupDB(t)`, `is_valid = is_valid_factory(x)`, `const {
            // a } = await make()` (WS33). Destructured props (`const {
            // close } = props`), a capture (`|f|`) or an unrelated call
            // (`scale = d3.scale.linear()`) shadow instead.
            //
            // A member of a type (its parent spans a type, a Kotlin
            // primary constructor) is no other function's closure: kept
            // as before. Haskell runs an action without parentheses
            // (`(rec, r) <- mkAppend`), which leaves no call record to
            // read: there the old reading stands.
            let returned_by_initializer = |i: u32| -> bool {
                nesting.parent[i as usize].is_some_and(|p| {
                    let parent = &facts.definitions[p];
                    parent.variant == DefVariant::Constructor
                        || facts.language == "haskell"
                        || calls_between(&parent.simple_name, decl, ls.max(decl + 1))
                })
            };
            // The local is that definition: a `let rec f … and g …`
            // binding whose definition sits in its own scope, in the
            // function that holds the declaration.
            let is_the_binding = |i: u32, d: &DefRecord| -> bool {
                decl <= d.start_byte
                    && d.start_byte < le
                    && nesting.parent[i as usize].is_some_and(|p| {
                        let pd = &facts.definitions[p];
                        pd.start_byte <= decl && decl < pd.end_byte
                    })
            };
            candidates.retain(|(i, d)| {
                (fs <= d.start_byte && d.start_byte < fe)
                    // The function the declaration itself binds
                    // (`const lim = (v) => …`).
                    || (decl <= d.start_byte && d.start_byte < ls)
                    || (!is_param && is_the_binding(*i, d))
                    || (!is_param && returned_by_initializer(*i))
                    // A C-family function-like macro expands before any
                    // scope applies: `data(ctx)` beside a parameter `data`
                    // is the macro (WS27).
                    || (c_family && d.attributes.iter().any(|a| a == "macro"))
            });
            shadowed_by_local = before > 0 && candidates.is_empty();
            // Haskell: two equations of one function may each have a
            // `where go`; the one in scope at the call is its own's.
            if facts.language == "haskell" && !is_param {
                let own = |d: &DefRecord| ls <= d.start_byte && d.start_byte < le;
                if candidates.iter().any(|(_, d)| own(d)) {
                    candidates.retain(|(_, d)| own(d));
                }
            }
            // Go: `name := func(…) {…}` is the closure its own
            // declaration defines. Two such locals in sibling `t.Run`
            // literals of one test share an enclosing definition; the
            // binding in scope at the call names its own (WS27).
            if facts.language == "go" {
                let own: Vec<(u32, &DefRecord)> = candidates
                    .iter()
                    .filter(|(_, d)| decl <= d.start_byte && d.start_byte < ls)
                    .copied()
                    .collect();
                if !own.is_empty() {
                    candidates = own;
                }
            }
        }

        // `this.f()` is a member or an extension, never a function of the
        // file's own level.
        if matches!(rref.receiver_hint.as_str(), "this" | "self") {
            candidates.retain(|(_, d)| !is_plain_top_level(facts, d));
        }

        // Haskell: a class method's bodies are the class's, in whichever
        // files they are; cross-file binds them all.
        if facts.language == "haskell" {
            candidates.retain(|(_, d)| {
                crate::haskell_modules::class_of(&d.attributes).is_none()
            });
        }

        // A bare identifier is not a method call in these languages:
        // `helper(2)` inside a class reaches a module-level `helper`,
        // never `self.helper`. Without this a same-file method with a
        // colliding name captured the call — and, because same-file
        // resolution scores `high` and the cross-file import scores
        // `medium`, the *wrong* target outranked the right one. Only
        // languages with no implicit-self call form are listed; Ruby,
        // Java and C# do resolve a bare name to a method and must not
        // be filtered.
        let mut methods_out_of_scope = 0u32;
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && bare_call_is_never_a_method(&facts.language)
        {
            let before = candidates.len();
            // Rust: a function nested in a method's body is recorded under
            // the method's type; inside that body it is called bare.
            // A method of an `impl` written in that body is not: its owner
            // differs from the enclosing function's.
            let nested_here = |i: u32| {
                let owner = |d: &'_ DefRecord| -> usize {
                    d.qualified_name.len() - d.simple_name.len()
                };
                facts.language == "rust"
                    && nesting.parent[i as usize].is_some_and(|p| {
                        let (d, p) =
                            (&facts.definitions[i as usize], &facts.definitions[p]);
                        p.start_byte <= rref.site_byte
                            && rref.site_byte < p.end_byte
                            && d.qualified_name.get(..owner(d))
                                == p.qualified_name.get(..owner(p))
                    })
            };
            candidates.retain(|(i, d)| {
                (!is_method_variant(d.variant) && !is_async_method(d)) || nested_here(*i)
            });
            methods_out_of_scope = (before - candidates.len()) as u32;
            // TypeScript: a namespace's function is in scope by bare name
            // only inside the namespace.
            if !facts.ts_scopes.is_empty() {
                candidates.retain(|(_, d)| {
                    crate::ts_namespaces::bare_call_reaches(
                        facts,
                        d.start_byte,
                        rref.site_byte,
                    )
                });
            }
        }

        // A bare call reaches the members of the calling type, the types
        // enclosing it, the types they inherit and (by dispatch) the
        // overrides below them, never a member of an unrelated type of
        // the same file: `Helper()` in `Svc.Run` is not `Other.Helper`.
        // A member the file's own structure does not show in scope is
        // left to cross-file, which judges it with every file's bases;
        // where a lambda with receiver or a closure delegate can supply
        // the receiver (Kotlin, Groovy) it is kept, but never `high`.
        let mut member_doubt = false;
        let copies = |d: &DefRecord| {
            d.variant == DefVariant::Constructor
                && crate::cpp_construct::takes_a_reference_to(
                    &d.signature_hint,
                    &d.simple_name,
                )
        };
        // C++ `new T(t)`: an object of the class is copied or moved.
        if cpp_of_object
            .get(&rref.site_byte)
            .is_some_and(|ty| *ty == rref.name)
        {
            candidates.retain(|(_, d)| d.variant != DefVariant::Constructor || copies(d));
        }
        // C++ `T(3)`, `new T(3)`: a constant is no object to copy or move.
        if cpp_of_constant.contains(&rref.site_byte)
            && !candidates.iter().all(|(_, d)| copies(d))
        {
            candidates.retain(|(_, d)| !copies(d));
        }
        // C++ names are looked up as `cpp_scope` does for every file. A
        // named closure is no name of a scope it knows.
        let mut looked_up = false;
        if let Some(scope) = cpp
            && !macro_body
            && !rref.dot_call
            && !candidates.is_empty()
            && !candidates.iter().any(|(_, d)| {
                matches!(
                    d.variant,
                    DefVariant::NamedClosure | DefVariant::NamedLambda
                )
            })
        {
            let ids: Vec<CallableId> = candidates
                .iter()
                .map(|(i, _)| def_ids[&(facts.file, *i)])
                .collect();
            let found = if cpp_rooted.contains(&(rref.site_byte, rref.name.as_str())) {
                Some((scope.rooted(&rref.receiver_hint, &cpp_using, &ids), false))
            } else if let Some(caller) = src {
                match rref.receiver_hint.as_str() {
                    // Any member may answer.
                    "this" if left_aside > 0 && scope.of_this(caller, &ids).is_none() => {
                        None
                    }
                    "this" => scope
                        .of_this(caller, &ids)
                        .or_else(|| Some(scope.members(&ids)).filter(|m| !m.is_empty()))
                        .map(|m| {
                            let doubt = !scope.this_settled(caller, &m);
                            (m, doubt)
                        }),
                    "" => scope
                        .lookup(
                            &crate::cpp_scope::NameCall {
                                caller,
                                site: rref.site_byte,
                                arity: rref.arity,
                                using: &cpp_using,
                            },
                            &ids,
                        )
                        .map(|f| (f.cids, f.doubt)),
                    _ => None,
                }
            } else {
                None
            };
            if let Some((keep, doubt)) = found {
                let before = candidates.len();
                candidates.retain(|(i, _)| keep.contains(&def_ids[&(facts.file, *i)]));
                methods_out_of_scope += (before - candidates.len()) as u32;
                member_doubt = doubt;
                looked_up = true;
            }
        }
        if left_aside > 0
            && !looked_up
            && cpp.is_some()
            && matches!(rref.receiver_hint.as_str(), "" | "this")
        {
            again = Some((ri, rref, macro_body, true));
            continue;
        }
        if !looked_up
            && rref.receiver_hint.is_empty()
            && !rref.dot_call
            && let Some(scope) = member_scope(&facts.language)
            && !candidates.is_empty()
        {
            // Inside a C++ member of an Objective-C++ file, C++'s rules.
            let in_cpp = enclosing.is_some_and(|d| facts.definitions[d].cpp_member);
            let scope = if in_cpp {
                MemberScope::Delegating
            } else {
                scope
            };
            if in_cpp {
                candidates.retain(|(_, d)| d.cpp_member || !is_method_variant(d.variant));
            }
            let callers = caller_chain(&facts.definitions, &nesting, enclosing);
            let holding = type_bodies.holding(rref.site_byte);
            let in_no_body = holding.is_empty();
            let reach = member_reach.get_or_insert_with(|| MemberReach::build(facts));
            let place = reach.place(scope, facts, &callers, holding);
            let before = candidates.len();
            let mut doubt = false;
            // No calling definition names a type and no recorded type body
            // holds the call: a top-level function, or a method whose type
            // the grammar lost (a parse error). Which it is cannot be
            // told, so a candidate outside its reach stays a guess.
            // Dart and Solidity record a member whose type the name lost
            // (a Dart extension's) as a method; a chain of free functions
            // is top-level code, which names no member bare.
            // So does a Swift function of a file read without errors.
            let told = match facts.language.as_str() {
                "dart" | "solidity" => true,
                "swift" => !facts.parse_errors,
                _ => false,
            };
            let top_level_code = told
                && callers
                    .iter()
                    .all(|c| c.variant == DefVariant::FreeFunction);
            let typeless = !matches!(scope, MemberScope::Span | MemberScope::Never)
                && !top_level_code
                && callers.iter().all(|c| {
                    crate::names::split_last_segment(&without_anonymous(
                        &c.qualified_name,
                    ))
                    .is_none()
                })
                && in_no_body;
            candidates.retain(|(i, d)| {
                // A definition nested in another is a local function, which
                // the lexical scoping below judges (a Kotlin primary
                // constructor spans its class: no function holds members).
                // A Zig one is always a container's, also in a function.
                if scope != MemberScope::Span
                    && nesting.parent[*i as usize].is_some_and(|p| {
                        facts.definitions[p].variant != DefVariant::Constructor
                    })
                    || reach.in_scope_at(
                        scope,
                        (facts, &type_bodies),
                        enclosing,
                        &callers,
                        &place,
                        *i as usize,
                        d,
                        rref.site_byte,
                    )
                    || scope == MemberScope::Span
                        && zig_picked(
                            facts,
                            d,
                            nesting.parent[*i as usize],
                            rref.site_byte,
                        )
                {
                    return true;
                }
                if scope == MemberScope::Delegating || typeless || rref.loose_self {
                    doubt = true;
                    return true;
                }
                false
            });
            // One left aside is out of scope.
            if left_aside > 0
                && (scope == MemberScope::Delegating || typeless || rref.loose_self)
            {
                doubt = true;
            }
            // Kept out-of-scope candidates beside in-scope ones: the
            // in-scope reading is preferred, but a receiver the source
            // does not write (a lambda with receiver) may still supply
            // the other, so it is not certain either.
            if doubt {
                let in_scope: Vec<(u32, &DefRecord)> = candidates
                    .iter()
                    .filter(|(i, d)| {
                        nesting.parent[*i as usize].is_some_and(|p| {
                            facts.definitions[p].variant != DefVariant::Constructor
                        }) || reach.in_scope_at(
                            scope,
                            (facts, &type_bodies),
                            enclosing,
                            &callers,
                            &place,
                            *i as usize,
                            d,
                            rref.site_byte,
                        )
                    })
                    .copied()
                    .collect();
                if left_aside > 0 && in_scope.is_empty() {
                    again = Some((ri, rref, macro_body, true));
                    continue;
                }
                if !in_scope.is_empty() {
                    candidates = in_scope;
                    // C++ stops name lookup at the first scope declaring
                    // the name (a class member hides namespace functions
                    // and argument-dependent lookup): what the calling
                    // scope reaches is the callee. A Ruby block or
                    // reopened class (`loose_self`) keeps the other only
                    // when the calling scope reaches nothing of the name.
                    // Outside every closure Groovy has no delegate: the
                    // name is the calling object's.
                    if (facts.language == "cpp"
                        || in_cpp
                        || facts.language == "groovy" && !rref.loose_self
                        || rref.loose_self && scope != MemberScope::Delegating)
                        && !typeless
                    {
                        doubt = false;
                    }
                }
            }
            // Kotlin: an imported function of the name is called where none
            // of the file's can take the arguments.
            if facts.language == "kotlin"
                && !candidates.is_empty()
                && facts.imports.iter().any(|i| i.alias == rref.name)
                && rref.arity.is_some_and(|n| {
                    candidates.iter().all(|(_, d)| {
                        crate::type_hints::rejects_arity(d.arity_signature(), n)
                    })
                })
            {
                candidates.clear();
                doubt = false;
            }
            // Kotlin's classes and their bases are read by path across
            // files (`kotlin_scope`), an enclosing class's members among
            // them: left to cross-file. In a lambda the receiver is not
            // shown, and the file's own candidate stays the guess, unless
            // the file imports the name.
            if doubt
                && facts.language == "kotlin"
                && (!rref.loose_self
                    || facts.imports.iter().any(|i| i.alias == rref.name))
            {
                candidates.clear();
                doubt = false;
            }
            // Outside every closure of a Groovy file no delegate answers: a
            // class nested in the calling one, or any other of the file,
            // gives the name nothing, and what the calling class inherits
            // from another file is read across files.
            if doubt && facts.language == "groovy" && !rref.loose_self {
                candidates.clear();
                doubt = false;
            }
            member_doubt = doubt;
            methods_out_of_scope += (before - candidates.len()) as u32;
            // They are out of scope, and what is left is what judging all of
            // them leaves.
            methods_out_of_scope += std::mem::take(&mut left_aside) as u32;
        }

        // Perl resolves a bare sub name in the calling package only:
        // `zlist($d)` in `package main` is `main::zlist`, never the
        // `Repo::zlist` declared further up the same file — that one is
        // reached as `Repo::zlist(…)`, `Repo->zlist`, or through an import
        // (FINDINGS A6).
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && facts.language == "perl"
            && !rref.name.contains("::")
            && let Some(caller) = enclosing
        {
            let package = |qn: &str| match qn.rsplit_once("::") {
                Some(("main", _)) | None => String::new(),
                Some((p, _)) => p.to_string(),
            };
            let own = package(&facts.definitions[caller].qualified_name);
            let before = candidates.len();
            candidates.retain(|(_, d)| package(&d.qualified_name) == own);
            // `open(…)` is the built-in, whatever sub of the package has the
            // name (`&open(…)` is recorded with its package).
            if !candidates.is_empty()
                && cgg_core::stdlib::PERL_CORE_FUNCTIONS.contains(&rref.name.as_str())
                && !crate::heads::imports_name(facts, &rref.name)
            {
                candidates.clear();
            }
            methods_out_of_scope += (before - candidates.len()) as u32;
        }

        // Erlang/Elixir: arity is part of a function's identity. A call no
        // clause of a candidate accepts (an Elixir default argument
        // counted) is not that function.
        if matches!(facts.language.as_str(), "erlang" | "elixir")
            && let Some(a) = rref.arity
        {
            candidates
                .retain(|(_, d)| arity_admits(&d.signature_hint, &d.simple_name, a));
        }

        // Rust: `use a::f as g; g()` calls `a::f`, and `use a::E as H`
        // makes `H` that type: a `g` or `H` some other inline module of the
        // file declares is not in scope by its bare name.
        if facts.language == "rust"
            && !candidates.is_empty()
            && let Some(caller) = enclosing
        {
            let rh = rref.receiver_hint.as_str();
            let written = if rh.is_empty() { &rref.name } else { rh };
            let renamed = !written.contains("::")
                && facts.imports.iter().any(|i| {
                    i.alias == written
                        && i.visible_at(rref.site_byte)
                        && i.path.rsplit("::").next() != Some(written)
                });
            if renamed {
                let caller_qn = facts.definitions[caller].qualified_name.as_str();
                let in_scope = |qn: &str| {
                    // The module declaring the function, or the type.
                    let mut module = qn.rsplit_once("::").map_or("", |(m, _)| m);
                    if !rh.is_empty() {
                        module = module.rsplit_once("::").map_or("", |(m, _)| m);
                    }
                    module.is_empty()
                        || caller_qn
                            .strip_prefix(module)
                            .is_some_and(|r| r.starts_with("::"))
                };
                candidates.retain(|(_, d)| in_scope(&d.qualified_name));
            }
        }

        // Elixir: a bare call reaches the calling module's own function,
        // else one of a module the file `import`s or `use`s — never
        // another module's function written further up the same file.
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && facts.language == "elixir"
            && let Some(caller) = enclosing
        {
            let module = |qn: &str| qn.rsplit_once("::").map(|(m, _)| m.to_string());
            let own = module(&facts.definitions[caller].qualified_name);
            let site = rref.site_byte;
            // An `import` brings in the public functions its list allows, a
            // `use` those the module's macro writes in a `quote`.
            let imported = |m: &str, d: &DefRecord| {
                let m = m.replace("::", ".");
                facts.imports.iter().any(|i| {
                    if i.path != m || site < i.site_byte || !i.visible_at(site) {
                        return false;
                    }
                    match i.kind.as_str() {
                        "import" => {
                            !cgg_lang::plugins::elixir::is_private(&d.signature_hint)
                                && facts
                                    .import_lists
                                    .iter()
                                    .find(|l| {
                                        l.site_byte == i.site_byte && l.path == i.path
                                    })
                                    .is_none_or(|l| {
                                        crate::libscope::elixir_list_admits(
                                            l, &rref.name, rref.arity,
                                        )
                                    })
                        }
                        "use" => facts.definitions.iter().any(|o| {
                            o.start_byte < d.start_byte && d.end_byte <= o.end_byte
                        }),
                        _ => false,
                    }
                })
            };
            let before = candidates.len();
            let declared = own.is_some()
                && candidates
                    .iter()
                    .any(|(_, d)| module(&d.qualified_name) == own);
            candidates.retain(|(_, d)| match module(&d.qualified_name) {
                None => !declared,
                Some(m) => {
                    own.as_deref() == Some(m.as_str())
                        || !declared && (imported(&m, d) || rref.loose_self)
                }
            });
            methods_out_of_scope += (before - candidates.len()) as u32;
        }

        // Elixir `M.f(…)`: a function of the module `M` names, through the
        // file's aliases or as a module nested in this one; never one of
        // the calling module's own because `M` heads its name
        // (`MyWeb.f()` inside `MyWeb.Page`).
        if rref.path_receiver
            && facts.language == "elixir"
            && rref.receiver_hint.starts_with(char::is_uppercase)
        {
            let written = rref.receiver_hint.as_str();
            let (head, rest) = written
                .split_once('.')
                .map_or((written, ""), |(h, _)| (h, &written[h.len()..]));
            // The alias written most narrowly around the call, the last of
            // several.
            let aliased = facts
                .imports
                .iter()
                .enumerate()
                .filter(|(_, i)| {
                    i.kind == "alias" && i.alias == head && i.visible_at(rref.site_byte)
                })
                .min_by_key(|(n, i)| {
                    (
                        i.scope.map_or(u32::MAX, |(s, e)| e - s),
                        std::cmp::Reverse(*n),
                    )
                })
                .map(|(_, i)| format!("{}{rest}", i.path));
            let own = enclosing
                .and_then(|c| facts.definitions[c].qualified_name.rsplit_once("::"))
                .map_or("", |(m, _)| m);
            // A module written inside one around the caller goes by its own
            // name there: `Repo` in `defmodule App do defmodule Repo …`,
            // never `App.Enum` by `Enum`.
            let nested = |m: &str| {
                m.rmatch_indices("::").any(|(at, _)| {
                    let around = &m[..at];
                    (own == around
                        || own
                            .strip_prefix(around)
                            .is_some_and(|r| r.starts_with("::")))
                        && m[at + 2..].replace("::", ".") == written
                })
            };
            candidates.retain(|(_, d)| {
                let Some((m, _)) = d.qualified_name.rsplit_once("::") else {
                    return true;
                };
                if m != own && cgg_lang::plugins::elixir::is_private(&d.signature_hint) {
                    return false;
                }
                match &aliased {
                    Some(a) => *a == m.replace("::", "."),
                    None => nested(m) || m.replace("::", ".") == written,
                }
            });
        }

        // F#: only `let rec` puts a function in its own body (or `module
        // rec` around it); `let f x = f x` calls the `f` before it.
        if facts.language == "fsharp" && !fsharp_rec && rref.receiver_hint.is_empty() {
            let site = rref.site_byte;
            candidates.retain(|(_, d)| {
                let around = d.start_byte <= site && site < d.end_byte;
                !around
                    || !fsharp_let(&d.signature_hint)
                    || fsharp_let_rec(&d.signature_hint)
            });
        }
        if facts.language == "fsharp" && !rref.receiver_hint.is_empty() {
            // `T.M` with `M` added to a type of another file: the type's
            // own `M` may be meant (`LibIndex::resolve_fsharp`).
            if !fsharp_extensions.is_empty()
                && rref.receiver_hint.starts_with(|c: char| c.is_uppercase())
            {
                candidates.retain(|(_, d)| {
                    !crate::libscope::fs_within(
                        &fsharp_extensions,
                        d.start_byte,
                        d.end_byte,
                    )
                });
            }
            candidates.retain(|(_, d)| {
                !fsharp_let(&d.signature_hint)
                    || fsharp_let_through(&rref.receiver_hint, &d.qualified_name)
            });
        }

        // Java, Kotlin: a bare construction reaches a class declared in a
        // scope around it. A class nested in another one of the file is
        // reached only by inheriting it, which the cross-file resolver reads.
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && matches!(facts.language.as_str(), "java" | "kotlin")
            && let Some(caller) = enclosing
        {
            let caller_qn = facts.definitions[caller].qualified_name.as_str();
            let before = candidates.len();
            candidates.retain(|(_, d)| {
                d.variant != DefVariant::Constructor
                    || jvm_class_scope(&facts.language, &d.qualified_name).is_none_or(
                        |scope| {
                            caller_qn
                                .strip_prefix(scope)
                                .is_some_and(|r| r.is_empty() || r.starts_with('.'))
                        },
                    )
            });
            methods_out_of_scope += (before - candidates.len()) as u32;
        }

        // Julia: a module's bare names are its own and those its `using`
        // and `import` bring in; a function of another module of the same
        // file (a nested `module Inner`) is not one of them.
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && facts.language == "julia"
            && let Some(caller) = enclosing
        {
            let caller_qn = facts.definitions[caller].qualified_name.as_str();
            let before = candidates.len();
            candidates.retain(|(_, d)| {
                julia_module_sees(facts, caller_qn, &d.qualified_name, rref.site_byte)
            });
            methods_out_of_scope += (before - candidates.len()) as u32;
        }

        // Rust: an inline module sees its own items and what its `use`s
        // bring, never a sibling module's function, nor one of the module
        // around it.
        if rref.receiver_hint.is_empty()
            && !rref.dot_call
            && let Some(m) = &rust_modules
        {
            let before = candidates.len();
            candidates = rust_in_scope(facts, m, &nesting, candidates, enclosing, rref);
            methods_out_of_scope += (before - candidates.len()) as u32;
        }

        // Julia: inside an outer constructor (`Circle(r::Int) =
        // Circle(Float64(r))`) a call of the type's name is another
        // method — the struct's default constructor, which is no callable
        // — never the constructor itself.
        if facts.language == "julia"
            && rref.receiver_hint.is_empty()
            && let Some(caller) = enclosing
            && facts.type_names.contains(&rref.name)
        {
            candidates.retain(|(i, _)| *i as usize != caller);
        }

        // Lua: a `local` binding is in scope from its declaration on. A
        // call written before `local function f` (or inside or before
        // `local f = function … end`, whose own body does not see it) is
        // the global `f`'s, never that local's.
        if rref.receiver_hint.is_empty() && !rref.dot_call && facts.language == "lua" {
            let site = rref.site_byte;
            candidates.retain(|(_, d)| {
                lua_local_scope_start(d).is_none_or(|from| from <= site)
            });
        }

        // Lexical scope for a bare call (Python; WS14: every language in
        // `lexically_scoped`). A function nested inside
        // another is visible by name only within it, and the innermost
        // definition shadows outer ones: `_scan()` inside the method that
        // defines `_scan` is that local, and `_scan()` anywhere else is
        // the module's. Without this, same-named nested definitions were
        // ambiguous or bound across scopes. Deliberately NOT applied to
        // `obj.name()` calls: a nested function escapes its scope when
        // passed as a value (`XMODEM(getc, putc)` then `self.getc()`),
        // and name lookup is the only thing that finds it there.
        //
        // A lone candidate is checked too (WS19): a function nested in
        // another that does not enclose the site is not visible there by
        // name. It is kept — a closure that function returns, called
        // through a same-named local, is real (see `is_param` above) —
        // but it is a guess, so it binds at medium, never high.
        let mut lexically_hidden = false;
        if rref.receiver_hint.is_empty()
            && (!rref.dot_call || facts.language == "python")
            && lexically_scoped(&facts.language)
            // JS/TS: only where the file's scopes were read (a minified
            // bundle records none and keeps its old reading).
            && (!matches!(facts.language.as_str(), "javascript" | "typescript")
                || !facts.locals.is_empty())
            && !candidates.is_empty()
        {
            // A definition whose span is a whole type (a Kotlin primary
            // constructor recorded over its class) is not a lexical scope:
            // its members are the type's, not locals of a function.
            // Clojure (WS37): only a `letfn` function is local to the form
            // around it; any other definition is a namespace var, wherever
            // it is written (a `defn` inside a `let` is still global).
            let clojure = facts.language == "clojure";
            let parent_span = |i: u32| -> Option<(u32, u32)> {
                if clojure
                    && !facts.definitions[i as usize]
                        .attributes
                        .iter()
                        .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
                {
                    return None;
                }
                nesting.parent[i as usize]
                    .map(|p| &facts.definitions[p])
                    .filter(|d| d.variant != DefVariant::Constructor)
                    .map(|d| (d.start_byte, d.end_byte))
            };
            let site = rref.site_byte;
            let visible: Vec<(Candidate<'_>, Option<Span>)> = candidates
                .iter()
                .map(|c| (*c, parent_span(c.0)))
                .filter(|(_, parent)| parent.is_none_or(|(a, b)| a <= site && site < b))
                .collect();
            lexically_hidden = candidates.len() == 1 && visible.is_empty();
            // Haskell: with no local of the name in scope the call is an
            // imported function's, or a class method's.
            if visible.is_empty()
                && facts.language == "haskell"
                && !locals.shadows_bare_call(rref)
            {
                lexically_hidden = false;
                candidates.clear();
            }
            // Innermost enclosing scope first: the smallest parent span,
            // and module level (no parent) last.
            if let Some(best) = visible
                .iter()
                .map(|(_, p)| p.map_or(u32::MAX, |(a, b)| b - a))
                .min()
            {
                let narrowed: Vec<(u32, &DefRecord)> = visible
                    .iter()
                    .filter(|(_, p)| p.map_or(u32::MAX, |(a, b)| b - a) == best)
                    .map(|(c, _)| *c)
                    .collect();
                if !narrowed.is_empty() {
                    candidates = narrowed;
                }
            }
            // ML-style `let` (and Lua's `local function`): a later binding
            // of the name in the same scope shadows an earlier one, so the
            // call is the last one bound before it (two `let pkgVer` in two
            // `do` blocks of one test). Constructors of one type are an
            // overload set, never bindings that shadow each other.
            // F#: a function of another module comes into scope at the
            // `open` that brings it, not where it is written.
            if !candidates.is_empty()
                && facts.language == "fsharp"
                && candidates.iter().all(|(i, d)| {
                    nesting.parent[*i as usize].is_none()
                        && d.variant == DefVariant::FreeFunction
                })
                && let Some(caller) = enclosing
            {
                // A member is named by its type, which says nothing of the
                // module holding it.
                let caller_function =
                    facts.definitions[caller].variant == DefVariant::FreeFunction;
                let caller = facts.definitions[caller].qualified_name.as_str();
                let bound = |d: &DefRecord| {
                    fsharp_bound_at(facts, caller, &d.qualified_name, d.start_byte, site)
                };
                if let Some(best) = candidates
                    .iter()
                    .filter_map(|c| bound(c.1).map(|at| (at, *c)))
                    .max_by_key(|(at, (_, d))| (*at, d.start_byte))
                {
                    candidates = vec![best.1];
                } else if caller_function
                    // `let rec f … and g …`: `f` sees the `g` below it.
                    && !candidates
                        .iter()
                        .any(|(_, d)| d.signature_hint.starts_with("and "))
                {
                    // A module of the file the call's place does not open:
                    // `LibIndex::resolve_fsharp_bare` reads the modules in
                    // scope there, `[<AutoOpen>]` ones included.
                    candidates.clear();
                }
            }
            if candidates.len() > 1
                && matches!(facts.language.as_str(), "ocaml" | "fsharp" | "lua")
                && !candidates
                    .iter()
                    .all(|(_, d)| d.variant == DefVariant::Constructor)
            {
                if let Some(last) = candidates
                    .iter()
                    .filter(|(_, d)| d.start_byte <= site)
                    .max_by_key(|(_, d)| d.start_byte)
                    .copied()
                {
                    candidates = vec![last];
                }
            }
        }

        // Receiver-based narrowing (Issue 1). A call of the form
        // `Foo::bar()` or `obj.bar()` carries a receiver_hint that names
        // the owning type. We resolve it to a target owner and narrow:
        //
        //   * empty receiver            -> no narrowing.
        //   * `self`/`Self`/`cls`/`this`-> owner is the *enclosing*
        //                                  impl/class's owner type.
        //   * anything else             -> owner is the receiver hint.
        //
        // We first try a strict match (the candidate's *owner* segment —
        // the one right before the simple name — equals the target),
        // which alone disambiguates `Parser::new` vs `Cursor::new` and
        // `Self::new`. Only if that yields nothing do we fall back to
        // the looser "any path segment equals owner" match, which keeps
        // module-qualified forms reachable.
        // An Erlang `m:f` that matched names this module: `m` is the
        // module, not a receiver to narrow by.
        let rh = if erlang_own {
            ""
        } else {
            rref.receiver_hint.as_str()
        };
        // Nix: `x.f` selects the attribute `f` of the set `x` is, and the
        // file's definitions are named by attribute path (`attrs.inner.fn`,
        // `self.f`): only the definition of that exact path can be it.
        // `self` is no receiver of its own, and a `let` binding (`inner`)
        // is no attribute of any set (`self.inner` bound it, at high).
        if !rh.is_empty() && facts.language == "nix" {
            let want = format!("{rh}.{}", rref.name);
            candidates.retain(|(_, d)| d.qualified_name == want);
        }
        // A bare call in a Dart method is first the enclosing class's
        // member (implicit `this`), then the nearest base's.
        if rh.is_empty() && facts.language == "dart" && candidates.len() > 1 {
            if let Some(owner) = enclosing
                .and_then(|i| owner_from_qn(&facts.definitions[i].qualified_name))
            {
                let members = member_reach
                    .get_or_insert_with(|| MemberReach::build(facts))
                    .nearest_members(owner, &candidates);
                if !members.is_empty() {
                    candidates = members;
                }
            }
        }
        // QL: an unqualified `p()` is the `p` of the innermost enclosing
        // module (or class: an implicit `this.p()`) that declares one.
        // Candidates in a sibling module are not in scope while an
        // enclosing one declares the name; when none encloses the caller,
        // the set stands.
        if rh.is_empty()
            && facts.language == "ql"
            && candidates.len() > 1
            && let Some(caller) =
                enclosing.map(|i| facts.definitions[i].qualified_name.as_str())
        {
            let encloses = |d: &DefRecord| -> Option<usize> {
                let (path, _) = crate::names::split_last_segment(&d.qualified_name)?;
                (caller.len() > path.len()
                    && caller.starts_with(path)
                    && caller[path.len()..].starts_with("::"))
                .then_some(path.len())
            };
            if let Some(best) = candidates.iter().filter_map(|(_, d)| encloses(d)).max() {
                candidates.retain(|(_, d)| encloses(d) == Some(best));
            }
        }
        // Rust: `super::f()`, `self::a::f()` and `crate::x::f()` written in
        // an inline module name one path of the tree; a type named bare is
        // the module's own before one of the same name in another module.
        let mut rust_path = false;
        if let Some(m) = &rust_modules
            && !rh.is_empty()
            && candidates
                .iter()
                .any(|(_, d)| crate::rust_modules::scoped_by_module(&d.attributes))
        {
            let written = rref
                .path_receiver
                .then(|| m.receiver_path(rh, rref.site_byte))
                .flatten();
            let want = written.or_else(|| {
                (candidates.len() > 1 && rh.starts_with(char::is_uppercase))
                    .then(|| m.own_path(rh, rref.site_byte))
            });
            if let Some(want) = want {
                let want = format!("{want}::{}", rref.name);
                let exact: Vec<(u32, &DefRecord)> = candidates
                    .iter()
                    .copied()
                    .filter(|(_, d)| d.qualified_name == want)
                    .collect();
                if !exact.is_empty() {
                    candidates = exact;
                    rust_path = true;
                }
            }
        }
        let is_self = rh == "self" || rh == "Self" || rh == "cls" || rh == "this";
        // A Rust value whose type is only guessed from its name.
        let mut named_for_module = false;
        // Zig: the receiver names a container, found from the call's scope
        // outward, and only that container's own functions are its
        // members. One this file does not declare is the cross-file
        // resolver's (`LibIndex::resolve_zig`).
        if facts.language == "zig" && !rh.is_empty() && !candidates.is_empty() {
            let want = zig_types
                .get_or_init(|| ZigTypes::build(facts))
                .container(rh, rref.site_byte);
            candidates.retain(|(_, d)| {
                want.is_some_and(|w| w == zig_innermost(facts, d.start_byte, d.end_byte))
            });
        }
        // `.init(1)` is one of the type its place expects, which the
        // cross-file resolver reads; where that is not written, the file's
        // one `init` is a guess.
        if facts.language == "zig" && rh.is_empty() && rref.dot_call {
            if facts.zig_receiver(rref).is_some_and(|t| !t.is_empty()) {
                candidates.clear();
            } else {
                named_for_module = true;
            }
        }
        if rust_path || facts.language == "zig" {
            // Settled above.
        } else if is_self {
            // `self`/`Self`-qualified call. The owner is the *enclosing
            // method's* type. We resolve it from the enclosing definition,
            // but that owner is **derived** (and wrong when the enclosing
            // def is a nested function whose owner segment is the outer
            // function, not the class), so we narrow ONLY on an exact
            // owner match and never fall back to the looser segment match —
            // a wrong derived owner must not drop otherwise-valid
            // candidates. When no candidate matches, we leave the set
            // unnarrowed (resolve by name), which is the historical
            // behavior for `self` receivers.
            if let Some(owner) = enclosing
                .and_then(|i| owner_from_qn(&facts.definitions[i].qualified_name))
            {
                let strict: Vec<(u32, &DefRecord)> = candidates
                    .iter()
                    .copied()
                    .filter(|(_, d)| owner_from_qn(&d.qualified_name) == Some(owner))
                    .collect();
                if left_aside > 0 && strict.is_empty() {
                    again = Some((ri, rref, macro_body, true));
                    continue;
                }
                if !strict.is_empty() {
                    candidates = strict;
                }
            }
            // Two impls of one trait on one type (`PartialOrd` and
            // `PartialOrd<i32>`) both provide the method; inside one of
            // them, `self.partial_cmp(other)` is that impl's — its argument
            // types are the ones in scope. One-sided like the rest. A
            // prefix that is a path suffix of the other names the same
            // type: a C++ in-class declaration is `(anonymous)::Target::f`
            // while its out-of-line definition is `Target::f`, and
            // narrowing to one would drop the definition.
            if candidates.len() > 1
                && let Some(prefix) = enclosing.and_then(|i| {
                    crate::names::split_last_segment(&facts.definitions[i].qualified_name)
                        .map(|(p, _)| p)
                })
            {
                let same_impl: Vec<(u32, &DefRecord)> = candidates
                    .iter()
                    .copied()
                    .filter(|(_, d)| {
                        crate::names::split_last_segment(&d.qualified_name)
                            .is_some_and(|(p, _)| same_type_prefix(p, prefix))
                    })
                    .collect();
                if same_impl.len() == 1 {
                    candidates = same_impl;
                }
            }
        } else if !rh.is_empty() {
            // A C++ scope-qualified call (`std::to_string(i)`) names a
            // namespace or class path. A declaration the grammar mis-split
            // under a macro carries its return type in its qualified name
            // (`MACRO std::string to_string(…)` read as the name
            // `std::string to_string`), so its apparent owner, `std`, is
            // not a scope at all; such a candidate qualifies only when the
            // scope it really sits in (its name minus the return type the
            // signature shows) is the one the call names.
            let cpp_path = facts.language == "cpp" && rref.path_receiver;
            if cpp_path {
                candidates.retain(|(_, d)| {
                    is_scope_path_qn(d)
                        || misparsed_scope(d).is_some_and(|s| {
                            let s = without_anonymous(&format!("{s}::"));
                            s == format!("{rh}::") || s.ends_with(&format!("::{rh}::"))
                        })
                });
            }
            // Explicit qualifier names the owner. Try a strict owner match
            // first (disambiguates `Parser::new` vs `Cursor::new`); only
            // if that yields nothing fall back to the looser "any path
            // segment equals the qualifier" match, which keeps
            // module-qualified forms reachable.
            let strict: Vec<(u32, &DefRecord)> = candidates
                .iter()
                .copied()
                .filter(|(_, d)| owner_from_qn(&d.qualified_name) == Some(rh))
                .collect();
            if left_aside > 0 && strict.is_empty() {
                again = Some((ri, rref, macro_body, true));
                continue;
            }
            if !strict.is_empty() {
                candidates = strict;
            } else if cpp_path {
                // `ns::f()` is `f` declared in the scope the call spells —
                // `a::b::f`, `ctype<char>::f` — never a member of a class
                // inside it (`ranges::begin` is not
                // `ranges::drop_view::begin`); the one deeper reading is a
                // constructor, `ns::Klass(…)` entering `ns::Klass::Klass`.
                let direct = format!("{rh}::{}", rref.name);
                let ctor = format!("{rh}::{}::{}", rref.name, rref.name);
                candidates.retain(|(_, d)| {
                    // A mis-split candidate already proved its real scope
                    // above; its qualified name ends in `RetType name`.
                    if !is_scope_path_qn(d) {
                        return true;
                    }
                    let qn = without_anonymous(&d.qualified_name);
                    [direct.as_str(), ctor.as_str()].iter().any(|path| {
                        qn == *path
                            || qn.strip_suffix(path).is_some_and(|p| p.ends_with("::"))
                    })
                });
            } else {
                // Segments split at `::`, `.` and a lone `:` (Lua's
                // `Repo:zlist` method is the `zlist` field of `Repo`).
                // A receiver that is a type is never the candidate's own
                // name: `new Foo()` in a class with a method named `Foo`
                // does not call that method.
                // On the JVM a segment further out is a package
                // (`filter.f()` in package `query.filter`) or a class whose
                // nested class the member is in, neither of which the
                // receiver calls it on; but Kotlin's `C.f()` reaches a
                // companion object, `C.Factory.f`.
                // C# is the same: `sel.LookAt()` on a `Sel` is no member of
                // the nested `Sel.NullSel`.
                let owner_only =
                    matches!(facts.language.as_str(), "java" | "groovy" | "csharp");
                let kotlin = facts.language == "kotlin";
                // Nor a member of a class nested in the receiver's, or of one
                // in a module of the receiver's name: `json.dumps()` in
                // `provider/json.py` is not that file's `Provider.dumps`,
                // and a re-export (`a::f()` for `a::b::f`) is cross-file's.
                // What is left is an owner written as the receiver is, with
                // its type arguments (`Args<'t>`).
                let owner_as_written = matches!(
                    facts.language.as_str(),
                    "python"
                        | "typescript"
                        | "javascript"
                        | "rust"
                        | "swift"
                        | "apex"
                        | "perl"
                        | "ruby"
                );
                // An untyped Rust value named as the module of the member's
                // type (`info.host()` in `info.rs`) is most often of that
                // type: a guess, `medium`. A path (`info::host()`) names the
                // module itself, whose types' members it does not reach.
                named_for_module = facts.language == "rust"
                    && !rref.path_receiver
                    && !rref.typed_receiver
                    && rh.starts_with(char::is_lowercase);
                // Nor is a C++ `s.look()` a member of the nested `Sel::Null`,
                // but `ns::Vec<T>`, written or declared, is the owner `Vec`.
                let cpp = facts.language == "cpp";
                let owner = |d: &DefRecord| {
                    crate::names::split_last_segment(&d.qualified_name)
                        .map_or(String::new(), |(o, _)| o.to_string())
                };
                // Beside the member of the plain `Vec`, `Vec<T>::push` is its
                // definition outside the class, not a specialization's.
                let primary = cpp
                    && candidates.iter().any(|(_, d)| {
                        !d.qualified_name.contains('<') && cpp_same_class(&owner(d), rh)
                    });
                candidates.retain(|(_, d)| {
                    if owner_only {
                        return false;
                    }
                    if cpp {
                        let owner = owner(d);
                        return cpp_same_class(&owner, rh)
                            || primary && same_type_prefix(&owner, rh);
                    }
                    if owner_as_written {
                        return crate::names::raw_owner(&d.qualified_name) == Some(rh)
                            || named_for_module && owner(d).split("::").any(|s| s == rh);
                    }
                    // `Outer.Item(…)` constructs the nested `Outer::Item`;
                    // an `object ->` is no path the lookups above split.
                    if facts.language == "scala" {
                        return crate::names::raw_owner(&d.qualified_name) == Some(rh)
                            || d.variant == DefVariant::Constructor
                                && crate::names::raw_owner(&owner(d)) == Some(rh);
                    }
                    let mut segs: Vec<&str> =
                        d.qualified_name.split([':', '.']).collect();
                    if kotlin {
                        return rh.starts_with(char::is_uppercase)
                            && segs.iter().rev().nth(2) == Some(&rh);
                    }
                    if rref.typed_receiver {
                        segs.pop();
                    }
                    segs.contains(&rh)
                });
            }
            // JVM, C#: `C.f()` in a file that declares `Outer.C` means that
            // class only inside `Outer`. Elsewhere `C` is an inherited, an
            // imported or a package's class: cross-file reads the scopes.
            if matches!(
                facts.language.as_str(),
                "java" | "groovy" | "kotlin" | "csharp"
            ) && !rref.weak_receiver_type
                && let Some(caller) = enclosing
            {
                let caller_qn = facts.definitions[caller].qualified_name.as_str();
                // A C# record's own constructor carries the file-scoped
                // namespace its other names leave out.
                let ns = if facts.language == "csharp" {
                    crate::cs_types::file_scoped_namespace(facts)
                } else {
                    ""
                };
                let bare = |qn| crate::cs_types::below_namespace(ns, qn);
                let caller_qn = bare(caller_qn);
                candidates.retain(|(_, d)| {
                    crate::names::split_last_segment(bare(&d.qualified_name))
                        .filter(|(owner, _)| {
                            owner_from_qn(&d.qualified_name) == Some(rh)
                                && owner.ends_with(rh)
                        })
                        .and_then(|(owner, _)| owner.rsplit_once('.'))
                        .is_none_or(|(scope, _)| {
                            caller_qn
                                .strip_prefix(scope)
                                .is_some_and(|r| r.is_empty() || r.starts_with('.'))
                        })
                });
            }
            // C#: the type of an inherited field is the one the file that
            // declares it means, which cross-file looks up by its path.
            if facts.language == "csharp"
                && rref.retyped_receiver
                && rref.receiver_module.is_some()
            {
                candidates.clear();
            }
        }

        // A class whose base is another file's (or none of the tree's)
        // inherits nothing from a class of this file with that name:
        // cross-file reads where the base leads.
        if !candidates.is_empty()
            && (is_self
                || matches!(rh, "" | "$this" | "base")
                || rh.starts_with("super")
                || facts.language == "cpp")
        {
            let classes = file_classes.get_or_init(|| FileClasses::build(facts));
            if classes.leaves_file
                && let Some((caller_class, _)) =
                    calling_class(facts, &nesting, classes, enclosing)
            {
                let chain = classes.with_ancestors(caller_class);
                candidates.retain(|(_, d)| {
                    !is_class_member(&facts.language, d)
                        || owner_from_qn(&d.qualified_name)
                            .map(class_simple_name)
                            .is_none_or(|o| {
                                chain.contains(o)
                                    || !chain.contains(&format!("{ELSEWHERE}{o}"))
                            })
                });
            }
        }

        // JS/TS: what a mixin adds, or a function the constructor keeps, is
        // no member of another class of the file.
        if is_self
            && !candidates.is_empty()
            && matches!(facts.language.as_str(), "javascript" | "typescript")
        {
            let classes = file_classes.get_or_init(|| FileClasses::build(facts));
            if let Some((c, _)) = calling_class(facts, &nesting, classes, enclosing)
                && classes.js_open(c, &rref.name)
            {
                let chain = classes.with_ancestors(c);
                candidates.retain(|(_, d)| {
                    owner_from_qn(&d.qualified_name)
                        .is_some_and(|o| chain.contains(class_simple_name(o)))
                });
            }
        }

        // `self`/`this` reaches the calling class's members: its own, its
        // bases' and, by dispatch on the object's run-time type, those of
        // a class derived from it. A member of any other class of the file
        // is not the callee: `self.inh()` in `S(Base)` is `Base.inh`,
        // wherever `Base` is declared, never the `inh` of an unrelated
        // class beside `S`. (Bare calls are scoped by `member_scope`.)
        // With nothing of the file left, the call is the cross-file resolver's, which follows the
        // base chain out of the file. A derived class's member is a guess
        // about the run-time type: `medium`.
        let mut dispatch_guess = named_for_module;
        let lang = facts.language.as_str();
        // Python attribute lookup on `self`/`cls` reads the instance and
        // its class chain, never the module's globals: a module function
        // is reached through `self.f` only when a field holds it, and
        // `settle_python_member_refs` has already rewritten those sites
        // to the call the field holds. What is left is no candidate.
        if lang == "python" && (rh == "self" || rh == "cls") && !candidates.is_empty() {
            let classes = file_classes.get_or_init(|| FileClasses::build(facts));
            candidates.retain(|(_, d)| {
                is_class_member(lang, d)
                    || d.variant == DefVariant::Property
                    || owner_from_qn(&d.qualified_name)
                        .map(class_simple_name)
                        .is_some_and(|o| classes.is_class(o))
            });
        }
        if (is_self || rh == "$this")
            && SELF_SCOPED_LANGS.contains(&lang)
            && !candidates.is_empty()
        {
            let classes = file_classes.get_or_init(|| FileClasses::build(facts));
            if let Some((caller_class, caller_qn)) =
                calling_class(facts, &nesting, classes, enclosing)
                && (CLASS_RECORD_LANGS.contains(&lang) || classes.has_bases(caller_class))
            {
                let in_scope = classes.seen_from(caller_class, caller_qn);
                let relation = |d: &DefRecord| -> ClassRelation {
                    if matches!(
                        d.variant,
                        DefVariant::Constructor | DefVariant::Destructor
                    ) || !(is_class_member(&facts.language, d))
                    {
                        return ClassRelation::InScope;
                    }
                    let Some(owner) = owner_from_qn(&d.qualified_name)
                        .map(class_simple_name)
                        .filter(|o| classes.is_class(o))
                    else {
                        return ClassRelation::InScope;
                    };
                    classes.relation(caller_class, &in_scope, owner)
                };
                let rels: Vec<ClassRelation> =
                    candidates.iter().map(|(_, d)| relation(d)).collect();
                // A base that is a value, not a class (a mixin's
                // `extends superClass` parameter, `extends M(B)` naming a
                // function): the chain is decided at run time, so no
                // member of the file is ruled out; each is a guess.
                let at =
                    enclosing.map_or(rref.site_byte, |i| facts.definitions[i].start_byte);
                let (local_spans, free_fns) = open_chain_names.get_or_init(|| {
                    let mut spans: std::collections::HashMap<&str, Vec<(u32, u32)>> =
                        std::collections::HashMap::new();
                    for l in &facts.locals {
                        spans
                            .entry(l.name.as_str())
                            .or_default()
                            .push((l.start_byte, l.end_byte));
                    }
                    let fns = facts
                        .definitions
                        .iter()
                        .filter(|d| d.variant == DefVariant::FreeFunction)
                        .map(|d| d.simple_name.as_str())
                        .collect();
                    (spans, fns)
                });
                // So is one a call computes (`class A(make_base())`).
                let open_chain = classes.with_ancestors(caller_class).iter().any(|b| {
                    classes.computed.contains(b.as_str())
                        || local_spans
                            .get(b.as_str())
                            .is_some_and(|v| v.iter().any(|&(s, e)| s <= at && at < e))
                        || (free_fns.contains(b.as_str()) && !classes.is_class(b))
                });
                if open_chain {
                    dispatch_guess = rels.iter().any(|r| *r != ClassRelation::InScope);
                } else if rels.contains(&ClassRelation::Unrelated) {
                    let mut i = 0;
                    candidates.retain(|_| {
                        i += 1;
                        rels[i - 1] != ClassRelation::Unrelated
                    });
                }
                if !open_chain {
                    dispatch_guess = !candidates.is_empty()
                        && rels.contains(&ClassRelation::Derived)
                        && !rels.contains(&ClassRelation::InScope);
                }
            }
        }

        // A bodiless interface/abstract member a plugin tagged `abstract`
        // is a declaration, not a body
        // the call runs: when a concrete same-file candidate survives the
        // narrowing above, the declaration is dropped. One-sided — a set
        // of declarations only stands. The calling definition itself is
        // no survivor: its self-edge is never drawn, so keeping only it
        // would leave the site with nothing.
        // A bare or `this`/`self` call to a member its own class declares
        // abstract is a call of that declaration, dispatched from there:
        // it is not a duck guess among same-named bodies elsewhere.
        // QL: the set mixes a signature's declaration and a body (see
        // below); bound whole at medium rather than refused or narrowed.
        let mut ql_signature_set = false;
        if candidates.len() > 1 {
            let is_decl = |d: &DefRecord| d.attributes.iter().any(|a| a == "abstract");
            let caller = enclosing.map(|i| i as u32);
            let own_owner = enclosing
                .and_then(|i| owner_from_qn(&facts.definitions[i].qualified_name));
            let self_call = matches!(
                rref.receiver_hint.as_str(),
                "" | "this" | "self" | "Self" | "$this"
            );
            let own_declaration = self_call
                && own_owner.is_some()
                && candidates.iter().any(|(_, d)| {
                    is_decl(d) && owner_from_qn(&d.qualified_name) == own_owner
                });
            // A survivor the call's argument count rules out is none.
            let fits_arity = |d: &DefRecord| {
                !(rref.arity.is_some()
                    && crate::type_hints::OVERLOAD_ARITY_LANGS
                        .contains(&facts.language.as_str())
                    && rref.arity.and_then(|n| {
                        crate::type_hints::accepts_arity(d.arity_signature(), n)
                    }) == Some(false))
            };
            // QL: a bodiless member is a signature's (`signature module
            // S { class Ap { int length(); } }`), and a body beside it is
            // one instantiation's (`module S2 implements S`). A receiver
            // typed by the signature or a module parameter calls whichever
            // instantiation is applied, so the body is not the callee: the
            // set stands, and binds as several candidates.
            let ql = facts.language == "ql";
            if !own_declaration
                && candidates
                    .iter()
                    .any(|(i, d)| !is_decl(d) && Some(*i) != caller && fits_arity(d))
                && candidates.iter().any(|(_, d)| is_decl(d))
            {
                if ql {
                    ql_signature_set = true;
                } else {
                    candidates.retain(|(_, d)| !is_decl(d));
                }
            }
        }
        if ql_signature_set
            && let Some(src_id) = src.or(module_src)
            && candidates.len() <= fanout_cap
        {
            for (cand_idx, _) in &candidates {
                let dst = def_ids[&(facts.file, *cand_idx)];
                if dst == src_id {
                    continue;
                }
                out.edges.push(CallEdge {
                    src: src_id,
                    dst,
                    site_line: rref.site_line,
                    site_byte: rref.site_byte,
                    confidence: Confidence::Medium,
                    via: Via::Direct,
                    resolver: resolver_id.clone(),
                    weight: 1,
                    uncertain: Some(Uncertainty::Candidates),
                    removed: false,
                });
            }
            continue;
        }
        // A bare or `this`/`self` call to methods of the calling class none
        // of which can take it by argument count, in a language whose
        // overload resolution reads the members a class inherits: the
        // callee is an inherited overload in another file, or something
        // the class does not declare (a top-level function, a member of a
        // scope function's receiver), never one of these. Left to
        // cross-file, which walks the class's bases. Not a constructor:
        // those are not inherited.
        if !candidates.is_empty()
            && inherits_overloads(&facts.language)
            && matches!(rref.receiver_hint.as_str(), "" | "this" | "self")
            && let Some(n) = rref.arity
            && let Some(own) = enclosing.and_then(|i| {
                crate::names::split_last_segment(&facts.definitions[i].qualified_name)
                    .map(|(o, _)| o)
            })
            && candidates.iter().all(|(_, d)| {
                (is_method_variant(d.variant)
                    || facts.language == "scala"
                        && d.variant == DefVariant::FreeFunction
                        && scala_classes
                            .get_or_init(|| {
                                facts
                                    .type_spans
                                    .iter()
                                    .map(|t| t.name.replace('.', "::"))
                                    .collect()
                            })
                            .contains(own))
                    && d.variant != DefVariant::Constructor
                    && crate::names::split_last_segment(&d.qualified_name)
                        .is_some_and(|(o, _)| o == own)
                    && crate::type_hints::rejects_arity(d.arity_signature(), n)
                    && !crate::type_hints::override_inherits_defaults(
                        &facts.language,
                        d.arity_signature(),
                    )
            })
        {
            candidates.clear();
        }
        // Inferred replacement calls require one local target. Cross-file
        // can still bind an imported declaration; an unbound name isn't a
        // new external or stdlib site.
        if macro_body && candidates.len() != 1 {
            continue;
        }
        // A C-family macro redefined in the file (`#undef PICK` then
        // `#define PICK() …` again): the invocation expands the
        // definition in effect at it, the last one written before it.
        // Only unconditional definitions: ones in preprocessor branches
        // are configuration alternatives, bound below.
        if candidates.len() > 1
            && cgg_core::same_family(&facts.language, "c")
            && rref.receiver_hint.is_empty()
            && candidates.iter().all(|(_, d)| {
                d.preproc_branches.is_empty() && d.attributes.iter().any(|a| a == "macro")
            })
            && let Some(pos) = candidates
                .iter()
                .enumerate()
                .filter(|(_, (_, d))| d.start_byte < rref.site_byte)
                .max_by_key(|(_, (_, d))| d.start_byte)
                .map(|(k, _)| k)
        {
            let keep = candidates[pos];
            candidates = vec![keep];
        }
        // A shell function redefined in the file: the one in force.
        if candidates.len() > 1 && matches!(facts.language.as_str(), "bash" | "cmake") {
            let live = crate::shell_defs::reached(
                &candidates,
                enclosing.map(|i| &facts.definitions[i]),
                Some(rref.site_byte),
            );
            candidates.retain(|(i, _)| live.contains(i));
        }
        if let Some(settled) = settled {
            candidates = settled;
            (shadowed_by_local, lexically_hidden) = (false, false);
            member_doubt = facts.ns_calls.get(&ri).is_some_and(|ns| ns.doubtful);
            dispatch_guess = false;
            methods_out_of_scope = 0;
        } else if !object_functions.is_empty()
            && candidates
                .iter()
                .any(|(_, d)| object_functions.contains(&d.start_byte))
        {
            // A function of an object literal found by name alone
            // (`js_objects`): the object is hidden here, or the key may
            // hold another by now.
            member_doubt = true;
        }
        if left_aside > 0 && candidates.is_empty() {
            again = Some((ri, rref, macro_body, true));
            continue;
        }
        match candidates.as_slice() {
            [] => {
                // Say which kind of "no candidate" this is. A bare call
                // whose only same-name definitions are methods is not a
                // name cgg has never seen — it is a name whose target is
                // somewhere else, and reporting it as though the name
                // does not exist is what P1-2 of the field report was
                // about.
                let reason = if shadowed_by_local {
                    UnresolvedReason::ShadowedByLocal
                } else if methods_out_of_scope > 0 {
                    UnresolvedReason::NotInScopeForBareCall {
                        methods: methods_out_of_scope,
                    }
                } else {
                    UnresolvedReason::NoCandidateInFile
                };
                out.unresolved.push(AuditUnresolvedCall::new(
                    src,
                    facts.file,
                    rref.site_line,
                    rref.site_byte,
                    rref.name.clone(),
                    rref.receiver_hint.clone(),
                    reason,
                ));
            }
            [(cand_idx, _)] => {
                let src_id = match src.or(module_src) {
                    Some(id) => id,
                    None if macro_body => continue,
                    None => {
                        // No enclosing callable and no module scope
                        // (a ref at module top level without
                        // `--module-scope-calls`) — the edge has no
                        // source; record it as unresolved with a
                        // specific reason so Task 6's resolver can
                        // pick it up.
                        let confidence = if rref.weak_receiver_type || lexically_hidden {
                            Confidence::Medium
                        } else {
                            Confidence::High
                        };
                        out.top_level.extend(top_level_binding(
                            ri,
                            rref,
                            vec![def_ids[&(facts.file, *cand_idx)]],
                            confidence,
                            true,
                        ));
                        out.unresolved.push(AuditUnresolvedCall::new(
                            None,
                            facts.file,
                            rref.site_line,
                            rref.site_byte,
                            rref.name.clone(),
                            rref.receiver_hint.clone(),
                            UnresolvedReason::NoEnclosingCallable,
                        ));
                        continue;
                    }
                };
                let dst_id = def_ids[&(facts.file, *cand_idx)];
                // One candidate is certain only through a receiver whose
                // type is known rather than guessed (`weak_receiver_type`,
                // as cross-file requires) and a name that is in scope —
                // not a derived class's member reached by dispatch.
                let confidence = if macro_body
                    || rref.weak_receiver_type
                    || lexically_hidden
                    || member_doubt
                    || dispatch_guess
                {
                    Confidence::Medium
                } else {
                    Confidence::High
                };
                out.edges.push(CallEdge {
                    src: src_id,
                    dst: dst_id,
                    site_line: rref.site_line,
                    site_byte: rref.site_byte,
                    confidence,
                    via: Via::Direct,
                    resolver: if macro_body {
                        ResolverId::new("c-macro-body")
                    } else {
                        resolver_id.clone()
                    },
                    weight: 1,
                    uncertain: if macro_body || rref.from_macro_arg && rref.value_ref {
                        Some(Uncertainty::Preprocessor)
                    } else if rref.weak_receiver_type
                        || dispatch_guess
                        // Which set a Nix value is.
                        || member_doubt && facts.language == "nix"
                    {
                        Some(Uncertainty::GuessedType)
                    } else if member_doubt
                        && matches!(facts.language.as_str(), "r" | "fortran")
                    {
                        Some(Uncertainty::Candidates)
                    } else if lexically_hidden || member_doubt {
                        Some(Uncertainty::OutOfScope)
                    } else {
                        None
                    },
                    removed: false,
                });
            }
            // What C++ lookup leaves is one scope's overloads too, one of
            // them defined outside its class under the longer name.
            // Every candidate carries one qualified name: an overload set
            // (`matrix4::element(int, int)` and its `const` twin, Java's
            // `add(int)` / `add(String)`). The callee is known; only the
            // overload is not, so the call binds to each at Medium rather
            // than being dropped as ambiguous. Bounded by the fan-out cap
            // like any other guess, so `--fanout-cap 0` still never guesses.
            [(_, first), rest @ ..]
                if (src.is_some() || module_src.is_some())
                    && (binds_same_name_set(&facts.language)
                        // The modules handed to one functor; the methods of
                        // one R generic.
                        // The entries of one Starlark table.
                        || matches!(
                            facts.language.as_str(),
                            "ocaml" | "r" | "starlark" | "fortran"
                        ) && facts.ns_calls.contains_key(&ri)
                        || clang_overloads(&facts.language, &candidates))
                    && (looked_up
                        // The types of one TypeScript union.
                        || (by_place || facts.language == "typescript")
                            && facts.ns_calls.contains_key(&ri)
                        || rest
                            .iter()
                            .all(|(_, d)| d.qualified_name == first.qualified_name)) =>
            {
                let (targets, mut confidence) = if is_clause_language(&facts.language) {
                    clause_targets(&candidates, rref.arity)
                } else {
                    // The argument count leaves one overload: the others
                    // provably cannot take the call, so the callee is
                    // known, not guessed.
                    // C has overloads only under Clang's attribute, and
                    // they are C++'s.
                    let language = match facts.language.as_str() {
                        "c" => "cpp",
                        l => l,
                    };
                    let targets =
                        overloads_for_arity(language, facts.file, &candidates, rref);
                    let confidence = if targets.len() == 1 && !member_doubt {
                        Confidence::High
                    } else {
                        Confidence::Medium
                    };
                    (targets, confidence)
                };
                // One certain callee is not a guess; the cap bounds guesses
                // among distinct targets, and in an overloading language
                // these are one method's overloads: only `--fanout-cap 0`
                // (never guess) refuses them. A clause language's set is
                // several arities — distinct functions — and stays capped.
                if confidence != Confidence::High
                    && targets.len() > fanout_cap
                    && (fanout_cap == 0
                        || is_clause_language(&facts.language)
                        || matches!(facts.language.as_str(), "ocaml" | "r" | "fortran")
                        // A Clang intrinsics header declares one name for
                        // dozens of vector types: a set that says nothing.
                        || facts.language == "c")
                {
                    out.unresolved.push(AuditUnresolvedCall::new(
                        src,
                        facts.file,
                        rref.site_line,
                        rref.site_byte,
                        rref.name.clone(),
                        rref.receiver_hint.clone(),
                        UnresolvedReason::FanoutCapExceeded {
                            candidates: targets.len() as u32,
                        },
                    ));
                    continue;
                }
                // The set is reached through a receiver whose type was
                // guessed: which overload is known, the method is not.
                let uncertain = if rref.from_macro_arg && rref.value_ref {
                    Some(Uncertainty::Preprocessor)
                } else if rref.weak_receiver_type {
                    confidence = Confidence::Medium;
                    Some(Uncertainty::GuessedType)
                } else if confidence == Confidence::High {
                    None
                } else if is_clause_language(&facts.language) || member_doubt {
                    // A clause language's set is several arities: distinct
                    // functions, not one function's overloads.
                    Some(Uncertainty::Candidates)
                } else {
                    Some(Uncertainty::Overloads)
                };
                let src_id = src.or(module_src).expect("guarded above");
                for cand_idx in targets {
                    out.edges.push(CallEdge {
                        src: src_id,
                        dst: def_ids[&(facts.file, cand_idx)],
                        site_line: rref.site_line,
                        site_byte: rref.site_byte,
                        confidence,
                        via: Via::Direct,
                        resolver: resolver_id.clone(),
                        weight: 1,
                        uncertain,
                        removed: false,
                    });
                }
            }
            // C-family preprocessor alternatives (WS36): one function
            // defined once per configuration (`#ifdef _WIN32 … #else …`),
            // each body in a different branch of one conditional chain.
            // Whichever is compiled is the callee, so the call binds every
            // alternative at `medium` (never `high`: which one is a matter
            // of configuration). A same-named body outside any conditional,
            // or two in one branch, is a real duplicate and stays
            // ambiguous. `--fanout-cap 0` never guesses. Rust: one block
            // declares a function name twice only under exclusive `#[cfg]`s.
            [(_, first), rest @ ..]
                if (src.is_some() || module_src.is_some())
                    && fanout_cap > 0
                    && rest
                        .iter()
                        .all(|(_, d)| d.qualified_name == first.qualified_name)
                    && (PREPROC_ALTERNATIVE_LANGS.contains(&facts.language.as_str())
                        && pairwise_preproc_exclusive(&candidates)
                        || facts.language == "rust"
                            && candidates.iter().all(|(_, d)| {
                                facts.local_functions.contains_key(&d.start_byte)
                            })) =>
            {
                let src_id = src.or(module_src).expect("guarded above");
                // A call inside one branch reaches only the alternative of
                // that configuration: an alternative in another branch of
                // a chain the caller sits in is never compiled with it.
                let caller = enclosing.map(|i| &facts.definitions[i]);
                let reachable: Vec<u32> = candidates
                    .iter()
                    .filter(|(_, d)| !caller.is_some_and(|c| c.preproc_exclusive(d)))
                    .map(|(i, _)| *i)
                    .collect();
                let targets: Vec<u32> = if reachable.is_empty() {
                    candidates.iter().map(|(i, _)| *i).collect()
                } else {
                    reachable
                };
                // Clojure's branches are platforms: the caller's own is the
                // one compiled with it.
                let certain = facts.language == "clojure"
                    && targets.len() == 1
                    && caller.is_some_and(|c| !c.preproc_branches.is_empty());
                for cand_idx in &targets {
                    out.edges.push(CallEdge {
                        src: src_id,
                        dst: def_ids[&(facts.file, *cand_idx)],
                        site_line: rref.site_line,
                        site_byte: rref.site_byte,
                        confidence: if certain {
                            Confidence::High
                        } else {
                            Confidence::Medium
                        },
                        via: Via::Direct,
                        resolver: resolver_id.clone(),
                        weight: 1,
                        uncertain: (!certain).then_some(Uncertainty::Preprocessor),
                        removed: false,
                    });
                }
            }
            // Bash, CMake: the arms of an `if` or `case` define one function
            // each its own way (`shell_defs`); any may be in force.
            // Clojure: the same under an `if`, or a later redefinition.
            _ if matches!(facts.language.as_str(), "bash" | "clojure" | "cmake")
                && candidates.len() <= fanout_cap
                && (src.is_some() || module_src.is_some()) =>
            {
                let src_id = src.or(module_src).expect("guarded above");
                for (cand_idx, _) in &candidates {
                    out.edges.push(CallEdge {
                        src: src_id,
                        dst: def_ids[&(facts.file, *cand_idx)],
                        site_line: rref.site_line,
                        site_byte: rref.site_byte,
                        confidence: Confidence::Medium,
                        via: Via::Direct,
                        resolver: resolver_id.clone(),
                        weight: 1,
                        uncertain: Some(Uncertainty::Candidates),
                        removed: false,
                    });
                }
            }
            _ => {
                // Several same-file candidates: the file's own
                // declarations answer the call, and no single one does.
                if src.is_none() && module_src.is_none() {
                    out.top_level.extend(top_level_binding(
                        ri,
                        rref,
                        candidates
                            .iter()
                            .map(|(i, _)| def_ids[&(facts.file, *i)])
                            .collect(),
                        Confidence::Medium,
                        false,
                    ));
                }
                let mut rec = AuditUnresolvedCall::new(
                    src,
                    facts.file,
                    rref.site_line,
                    rref.site_byte,
                    rref.name.clone(),
                    rref.receiver_hint.clone(),
                    UnresolvedReason::AmbiguousInFile,
                );
                rec.candidates.file_local = candidates.len() as u32;
                out.unresolved.push(rec);
            }
        }
    }

    // A closure minted as its own callable (`handler_at_<line>`) is still
    // written in, and handed off by, the function around it. Without this
    // edge an unclaimed one (no rule enters it) left its callees with no
    // caller at all: `bus.get('/y', () => helperC())` made `helperC`
    // dead, though written inline its call belonged to `setup`. A
    // reference, so the default graph is unchanged; a closure at top
    // level hangs off the module scope when the run has one, and is a
    // dead-code root otherwise.
    for (i, d) in facts.definitions.iter().enumerate() {
        if !d.is_minted_closure() {
            continue;
        }
        let src = match nesting.parent[i] {
            Some(p) => def_ids.get(&(facts.file, p as u32)).copied(),
            None => module_src,
        };
        let (Some(src), Some(&dst)) = (src, def_ids.get(&(facts.file, i as u32))) else {
            continue;
        };
        out.edges.push(CallEdge {
            src,
            dst,
            site_line: d.start_line,
            site_byte: d.start_byte,
            confidence: Confidence::High,
            via: Via::Reference,
            resolver: resolver_id.clone(),
            weight: 1,
            uncertain: None,
            removed: false,
        });
    }

    out
}

/// Whether `d` is visible at `site` as a Clojure `letfn` function sees
/// it (WS37): anything that is no `letfn` function is; a `letfn` function
/// only inside the form binding it — the innermost binding of its name in
/// the file's locals around the spec. A call of the name outside the form
/// never reaches it.
fn clojure_letfn_visible(facts: &FileFacts, d: &DefRecord, site: u32) -> bool {
    if facts.language != "clojure"
        || !d
            .attributes
            .iter()
            .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
    {
        return true;
    }
    // The form binding it: the innermost binding of its name around the
    // spec. A binding's scope can come in pieces (a syntax-quote's code is
    // outside a macro's locals), all sharing its declaration.
    let named = || {
        facts
            .locals
            .iter()
            .filter(|b| !b.param && b.name == d.simple_name)
    };
    let Some(decl) = named()
        .filter(|b| {
            b.decl_byte <= d.start_byte
                && b.start_byte <= d.start_byte
                && d.start_byte < b.end_byte
        })
        .map(|b| b.decl_byte)
        .max()
    else {
        return false;
    };
    named().any(|b| b.decl_byte == decl && b.start_byte <= site && site < b.end_byte)
}

/// Languages whose same-file same-named definitions may be preprocessor
/// alternatives (WS36). C++ is not listed: it binds a same-named set as
/// an overload set already ([`binds_same_name_set`]).
const PREPROC_ALTERNATIVE_LANGS: &[&str] = &["c", "objc", "clojure"];

/// Whether no two of `candidates` can be compiled together: each pair sits
/// in different branches of one preprocessor chain
/// ([`DefRecord::preproc_exclusive`]).
fn pairwise_preproc_exclusive(candidates: &[(u32, &DefRecord)]) -> bool {
    candidates.iter().enumerate().all(|(i, (_, a))| {
        candidates[i + 1..]
            .iter()
            .all(|(_, b)| a.preproc_exclusive(b))
    })
}

/// A qualified name that is a scope path ending in the definition's own
/// name (`ns::Type::f`, `f`), as opposed to one whose last segment is not
/// the name at all (`std::string to_string`, a return type swallowed into
/// the declarator).
fn is_scope_path_qn(d: &DefRecord) -> bool {
    let (qn, name) = (d.qualified_name.as_str(), d.simple_name.as_str());
    qn == name || qn.strip_suffix(name).is_some_and(|p| p.ends_with("::"))
}

/// For a qualified name built from a mis-split declarator — `scope::` +
/// `RetType name` — the scope the definition really sits in: the longest
/// prefix whose remainder (`RetType name`) is what the signature shows,
/// starting at a token boundary, right before `name(`.
/// `__libdispatch::__chunk_partitions __partition_chunks` with signature
/// `… __chunk_partitions __partition_chunks(…)` sits in `__libdispatch`;
/// `std::string to_string` with signature `… std::string to_string(…)`
/// sits in the global scope (`string to_string` follows `::` there, not a
/// token boundary). `None` when it cannot be read back.
fn misparsed_scope(d: &DefRecord) -> Option<&str> {
    let (qn, name) = (d.qualified_name.as_str(), d.simple_name.as_str());
    if !qn.ends_with(name) || is_scope_path_qn(d) {
        return None;
    }
    let collapse = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let sig = collapse(&d.signature_hint);
    let declarator_in_sig = |decl: &str| {
        let decl = collapse(decl);
        let needle = format!("{decl}(");
        decl.contains(' ')
            && sig.match_indices(&needle).any(|(at, _)| {
                sig[..at]
                    .chars()
                    .next_back()
                    .is_none_or(|c| c.is_whitespace())
            })
    };
    qn.match_indices("::")
        .map(|(i, _)| (&qn[..i], &qn[i + 2..]))
        .chain(std::iter::once(("", qn)))
        .find(|(_, decl)| declarator_in_sig(decl))
        .map(|(scope, _)| scope)
}

/// `a::(anonymous)::b` → `a::b`: an unnamed namespace's members are found
/// by qualified lookup through the enclosing one.
fn without_anonymous(qn: &str) -> String {
    qn.replace("(anonymous)::", "")
}

/// Whether the C++ receiver type can be the class `owner`. An owner written
/// with template arguments is one specialization, and takes only a receiver
/// written with the same: `formatter<View>{}.format()` in
/// `formatter<Uuid>::format` is not itself.
fn cpp_same_class(owner: &str, receiver: &str) -> bool {
    let args = |p: &str| match p.find('<') {
        Some(i) if p.ends_with('>') => p[i..].to_string(),
        _ => String::new(),
    };
    let own = args(owner);
    (own.is_empty() || own == args(receiver)) && same_type_prefix(owner, receiver)
}

/// Whether two owner prefixes name the same type: equal, or equal once
/// `(anonymous)` segments and a trailing type-argument list are dropped
/// and one is a path suffix of the other (`(anonymous)::Target` and
/// `Target`; `cm::PathResolver::(anonymous)::Impl` and
/// `cm::PathResolver::Impl<Policy>`). A Rust `<A as Trait<X>>` segment
/// keeps its arguments — they are what tells two impls apart.
fn same_type_prefix(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    if a.contains(" as ") || b.contains(" as ") {
        return false;
    }
    fn norm(p: &str) -> Vec<&str> {
        let mut segs: Vec<&str> = p
            .split("::")
            .flat_map(|s| s.split('.'))
            .filter(|s| *s != "(anonymous)")
            .collect();
        if let Some(last) = segs.last_mut()
            && !last.starts_with('<')
            && let Some(i) = last.find('<')
        {
            *last = &last[..i];
        }
        segs
    }
    let (a, b) = (norm(a), norm(b));
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    !short.is_empty() && long.ends_with(&short)
}

/// The index of the smallest definition whose byte range contains
/// `rref.site_byte`.
fn enclosing_def_index(
    defs: &[DefRecord],
    spans: &SpanIndex,
    rref: &RefRecord,
) -> Option<usize> {
    spans.enclosing(defs, rref.site_byte)
}

/// Languages where two same-file definitions sharing a qualified name are
/// one callee: overloads (Java, C++, C#, Kotlin, Scala, Swift, Groovy,
/// F#, Solidity, TypeScript overload signatures), multiple-dispatch
/// methods (Julia), or clauses (see [`is_clause_language`]). Everywhere
/// else a repeated name is a different function in another scope or a
/// redefinition — `lookahead1W` twice in one minified bundle, a Python
/// `def` in both arms of an `if` — and binding all of them would be a
/// guess dressed as a fact, so those stay `ambiguous-in-file`.
pub(crate) fn binds_same_name_set(language: &str) -> bool {
    is_clause_language(language)
        || matches!(
            language,
            "java"
                | "apex"
                | "cpp"
                | "csharp"
                | "kotlin"
                | "scala"
                | "swift"
                | "groovy"
                | "fsharp"
                | "solidity"
                | "typescript"
                | "julia"
                | "ql"
                | "haskell"
        )
}

/// Languages that define one function as several clauses, each extracted
/// as its own definition under one qualified name. Same-name candidates
/// there are not overloads to guess between: they are one function
/// or one per arity (Erlang/Elixir `f/1`
/// and `f/2`, which the call's argument count tells apart).
pub(crate) fn is_clause_language(language: &str) -> bool {
    matches!(language, "erlang" | "elixir")
}

/// Whether every candidate is a C function under Clang's
/// `__attribute__((overloadable))`.
fn clang_overloads(language: &str, candidates: &[(u32, &DefRecord)]) -> bool {
    language == "c"
        && candidates.iter().all(|(_, d)| {
            d.attributes
                .iter()
                .any(|a| a == cgg_core::stdlib::C_OVERLOADABLE)
        })
}

/// The clauses a call in a clause language binds to: the first clause of
/// each function it can reach. Erlang/Elixir candidates are narrowed to
/// the call's arity when both are known; if that leaves nothing, the
/// arities are unknowable here and every function stays. One function
/// left is a certain callee — `High`; several arities left is a guess.
/// The overloads of one name whose parameter list can take the call's
/// argument count, in an overloading language that records it; every
/// candidate when none (or no count) can say. See
/// [`crate::cross_file::narrow_by_arity`].
fn overloads_for_arity(
    language: &str,
    file: cgg_core::ids::FileId,
    candidates: &[(u32, &DefRecord)],
    rref: &RefRecord,
) -> Vec<u32> {
    let all: Vec<u32> = candidates.iter().map(|(i, _)| *i).collect();
    if !crate::type_hints::OVERLOAD_ARITY_LANGS.contains(&language) {
        return all;
    }
    let fits: Vec<(u32, &DefRecord)> = match rref.arity {
        Some(n) => candidates
            .iter()
            .copied()
            .filter(|(_, d)| {
                crate::type_hints::accepts_arity(d.arity_signature(), n) != Some(false)
            })
            .collect(),
        None => candidates.to_vec(),
    };
    let fits = if fits.is_empty() {
        candidates.to_vec()
    } else {
        fits
    };
    // Kotlin: by what the arguments are (`kotlin_types`).
    let fits = match &rref.kotlin {
        Some(k) if fits.iter().any(|(_, d)| k.may_call(file, d.start_byte)) => fits
            .into_iter()
            .filter(|(_, d)| k.may_call(file, d.start_byte))
            .collect(),
        _ => fits,
    };
    // Swift, Kotlin: then by the labels the call writes (WS28).
    let labeled: Vec<u32> = if crate::type_hints::LABEL_LANGS.contains(&language)
        && !rref.arg_labels.is_empty()
    {
        fits.iter()
            .filter(|(_, d)| {
                crate::type_hints::accepts_labels(
                    language,
                    &d.signature_hint,
                    &rref.arg_labels,
                ) != Some(false)
            })
            .map(|(i, _)| *i)
            .collect()
    } else {
        Vec::new()
    };
    if !labeled.is_empty() {
        labeled
    } else {
        fits.iter().map(|(i, _)| *i).collect()
    }
}

fn clause_targets(
    candidates: &[(u32, &DefRecord)],
    arity: Option<u32>,
) -> (Vec<u32>, Confidence) {
    let arity_of = |d: &DefRecord| -> Option<u32> {
        clause_arity(&d.signature_hint, &d.simple_name)
    };
    let mut pool: Vec<(u32, &DefRecord)> = candidates.to_vec();
    if let Some(a) = arity {
        let narrowed: Vec<(u32, &DefRecord)> = pool
            .iter()
            .copied()
            .filter(|(_, d)| arity_of(d) == Some(a))
            .collect();
        if !narrowed.is_empty() {
            pool = narrowed;
        } else {
            // Arity is part of an Erlang/Elixir function's identity: a
            // call no clause accepts (an Elixir default argument counted)
            // is none of these functions, so it binds nothing.
            pool.retain(|(_, d)| arity_admits(&d.signature_hint, &d.simple_name, a));
        }
    }
    // First clause (lowest byte) per arity; `None` arities group together.
    let mut firsts: Vec<(Option<u32>, u32, u32)> = Vec::new();
    for (idx, d) in &pool {
        let a = arity_of(d);
        match firsts.iter_mut().find(|(fa, _, _)| *fa == a) {
            Some(slot) if d.start_byte < slot.2 => {
                slot.1 = *idx;
                slot.2 = d.start_byte;
            }
            Some(_) => {}
            None => firsts.push((a, *idx, d.start_byte)),
        }
    }
    firsts.sort_by_key(|(_, _, b)| *b);
    let confidence = if firsts.len() == 1 {
        Confidence::High
    } else {
        Confidence::Medium
    };
    (firsts.into_iter().map(|(_, i, _)| i).collect(), confidence)
}

/// Cross-file Erlang/Elixir candidates (one module's callables under one
/// qualified name, possibly several files' worth): narrowed to the call's
/// arity when that leaves any, then the first clause of each function
/// (per file and arity) — the same reading [`clause_targets`] gives a
/// call inside the file.
pub(crate) fn first_clause_per_arity(
    graph: &cgg_core::graph::Graph,
    cids: &[cgg_core::ids::CallableId],
    arity: Option<u32>,
) -> Vec<cgg_core::ids::CallableId> {
    let arity_of = |c: &cgg_core::ids::CallableId| {
        graph
            .callables
            .get(c)
            .and_then(|n| clause_arity(&n.signature_hint, &n.simple_name))
    };
    let mut pool: Vec<cgg_core::ids::CallableId> = cids.to_vec();
    if let Some(a) = arity {
        let narrowed: Vec<_> = pool
            .iter()
            .copied()
            .filter(|c| arity_of(c) == Some(a))
            .collect();
        if !narrowed.is_empty() {
            pool = narrowed;
        } else {
            // No clause of this arity: none of these functions (see
            // `clause_targets`).
            pool.retain(|c| {
                graph
                    .callables
                    .get(c)
                    .is_some_and(|n| arity_admits(&n.signature_hint, &n.simple_name, a))
            });
        }
    }
    let mut firsts: Vec<(
        Option<cgg_core::ids::FileId>,
        Option<u32>,
        cgg_core::ids::CallableId,
        u32,
    )> = Vec::new();
    for c in pool {
        let Some(n) = graph.callables.get(&c) else {
            continue;
        };
        let key = (Some(n.file), arity_of(&c));
        match firsts.iter_mut().find(|(f, a, _, _)| (*f, *a) == key) {
            Some(slot) if n.start_byte < slot.3 => {
                slot.2 = c;
                slot.3 = n.start_byte;
            }
            Some(_) => {}
            None => firsts.push((key.0, key.1, c, n.start_byte)),
        }
    }
    firsts.into_iter().map(|(_, _, c, _)| c).collect()
}

/// Whether a call of `arity` arguments may be the clause `hint` declares:
/// its arity, or, for an Elixir head with default arguments
/// (`def f(a, b \\ 1)`), anything from the required count up. A hint
/// whose arity cannot be read admits any call.
pub(crate) fn arity_admits(hint: &str, name: &str, arity: u32) -> bool {
    let Some((total, defaults)) = clause_params(hint, name) else {
        return true;
    };
    arity <= total && arity + defaults >= total
}

/// The arity a clause's signature declares: `f(A, B) -> …` is 2, Elixir's
/// paren-less `def g, do: …` is 0. `None` when the hint does not show it.
pub(crate) fn clause_arity(hint: &str, name: &str) -> Option<u32> {
    clause_params(hint, name).map(|(total, _)| total)
}

/// A clause's parameter count and how many of them carry an Elixir
/// default (`b \\ 1`).
pub(crate) fn clause_params(hint: &str, name: &str) -> Option<(u32, u32)> {
    let ident = |c: char| c.is_alphanumeric() || c == '_' || c == '?' || c == '!';
    // The name as a whole word: `f` in `def f(a)` is not the `f` of `def`.
    let at = hint.match_indices(name).map(|(i, _)| i).find(|&i| {
        !hint[..i].chars().next_back().is_some_and(ident)
            && !hint[i + name.len()..]
                .chars()
                .next()
                .is_some_and(|c| ident(c) && c != '?' && c != '!')
    })? + name.len();
    let rest = &hint[at..];
    let Some(body) = rest.strip_prefix('(') else {
        return (!name.is_empty()).then_some((0, 0));
    };
    let (mut depth, mut commas, mut any) = (1u32, 0u32, false);
    let mut defaults = 0u32;
    let mut prev = ' ';
    // Inside a string (`"a, b"`, `'x,y'` atoms, `$,` characters) a comma
    // separates nothing.
    let mut quote: Option<char> = None;
    let mut chars = body.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            if c == '\\' {
                chars.next();
            } else if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                any = true;
            }
            '$' => {
                // An Erlang character literal (`$,`, `$)`, `$\"`).
                if chars.next() == Some('\\') {
                    chars.next();
                }
                any = true;
            }
            // A binary (`<<B:8, Rest/binary>>`) is one parameter.
            '<' if chars.peek() == Some(&'<') => {
                chars.next();
                depth += 1;
                any = true;
            }
            '>' if chars.peek() == Some(&'>') && depth > 1 => {
                chars.next();
                depth -= 1;
            }
            // An Elixir anonymous function default (`f \\\\ fn a, _ -> a
            // end`) is one parameter.
            c if c.is_alphabetic() && !ident(prev) => {
                let mut word = String::from(c);
                while let Some(&n) = chars.peek() {
                    if !ident(n) {
                        break;
                    }
                    word.push(n);
                    chars.next();
                }
                match word.as_str() {
                    // The atom `fn` of an Erlang head is an argument.
                    "fn" if !matches!(chars.peek(), Some(',' | ')' | ']' | '}')) => {
                        depth += 1
                    }
                    "end" if depth > 1 => depth -= 1,
                    _ => {}
                }
                any = true;
                prev = 'a';
                continue;
            }
            // `f([])` and `f({})` take one argument.
            '(' | '[' | '{' => {
                depth += 1;
                any = true;
            }
            ')' | ']' | '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((if any { commas + 1 } else { 0 }, defaults));
                }
            }
            ',' if depth == 1 => commas += 1,
            '\\' if depth == 1 && prev == '\\' => {
                defaults += 1;
                any = true;
                prev = ' ';
                continue;
            }
            c if !c.is_whitespace() => any = true,
            _ => {}
        }
        prev = c;
    }
    None
}

/// Kotlin, Dart, Swift: whether `d` is a function written outside every type
/// that extends none: a call with a receiver never means it. In a file with
/// syntax errors nothing is: it may be a method whose type was lost.
fn is_plain_top_level(facts: &FileFacts, d: &DefRecord) -> bool {
    if facts.parse_errors {
        return false;
    }
    let named_alone = |package: &str| {
        d.qualified_name
            .strip_prefix(package)
            .is_some_and(|q| q.trim_start_matches('.') == d.simple_name)
    };
    match facts.language.as_str() {
        "kotlin" => {
            d.variant != DefVariant::Constructor
                && named_alone(facts.packages.first().map_or("", String::as_str))
                && kotlin_extension_receiver(&d.signature_hint, &d.simple_name).is_none()
        }
        "dart" | "swift" => d.variant == DefVariant::FreeFunction && named_alone(""),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cgg_core::{DefRecord, DefVariant, FileFacts, RefRecord};
    use std::path::PathBuf;

    /// A binary, a string or a character literal holding a comma is one
    /// parameter.
    #[test]
    fn clause_params_reads_binaries_and_strings_as_one_parameter() {
        assert_eq!(
            clause_params("peek8(<<B:8,_/binary>>) ->", "peek8"),
            Some((1, 0))
        );
        assert_eq!(
            clause_params("f(<<1:1, _:7, R/binary>>, Z1, Z2) ->", "f"),
            Some((3, 0))
        );
        assert_eq!(clause_params("g(\"a,b\", $,, 'x,y') ->", "g"), Some((3, 0)));
        assert_eq!(clause_params("def h(a, b \\\\ 1)", "h"), Some((2, 1)));
        assert_eq!(clause_params("k(A) when A >> 1 > 0 ->", "k"), Some((1, 0)));
        assert_eq!(clause_params("m([])", "m"), Some((1, 0)));
        assert_eq!(clause_params("def m({}, []), do: 1", "m"), Some((2, 0)));
        assert_eq!(clause_params("m()", "m"), Some((0, 0)));
        assert_eq!(clause_params("s([$\\\", $' | T], fn)", "s"), Some((2, 0)));
        assert_eq!(
            clause_params("def t(f, s \\\\ nil, g \\\\ fn s, _ -> s end) do", "t"),
            Some((3, 2))
        );
    }

    fn mk_def(
        simple: &str,
        qn: &str,
        variant: DefVariant,
        byte_range: (u32, u32),
    ) -> DefRecord {
        DefRecord {
            simple_name: simple.into(),
            qualified_name: qn.into(),
            variant,
            start_line: 1,
            end_line: 1,
            start_byte: byte_range.0,
            end_byte: byte_range.1,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: Vec::new(),
            ..Default::default()
        }
    }

    fn mk_ref(name: &str, site_byte: u32) -> RefRecord {
        RefRecord {
            name: name.into(),
            receiver_hint: String::new(),
            site_line: 1,
            site_byte,
            ..Default::default()
        }
    }

    fn facts_with(defs: Vec<DefRecord>, refs: Vec<RefRecord>) -> FileFacts {
        facts_with_lang("rust", defs, refs)
    }

    fn facts_with_lang(
        lang: &str,
        defs: Vec<DefRecord>,
        refs: Vec<RefRecord>,
    ) -> FileFacts {
        FileFacts {
            file: FileId::new(0),
            path: PathBuf::from("t.rs"),
            language: lang.into(),
            definitions: defs,
            references: refs,
            imports: Vec::new(),
            local_types: Vec::new(),
            ..Default::default()
        }
    }

    fn mk_map(facts: &FileFacts) -> DefIdMap {
        let mut m: DefIdMap = facts
            .definitions
            .iter()
            .enumerate()
            .map(|(i, _)| ((facts.file, i as u32), CallableId::new(i as u32)))
            .collect();
        if facts.module_scope.is_some() {
            m.insert(
                (facts.file, cgg_core::MODULE_SCOPE_DEF_INDEX),
                CallableId::new(facts.definitions.len() as u32),
            );
        }
        m
    }

    fn local(name: &str, start: u32, end: u32) -> cgg_core::LocalBinding {
        cgg_core::LocalBinding {
            name: name.into(),
            start_byte: start,
            end_byte: end,
            decl_byte: start,
            param: false,
        }
    }

    fn param(name: &str, start: u32, end: u32) -> cgg_core::LocalBinding {
        cgg_core::LocalBinding {
            param: true,
            ..local(name, start, end)
        }
    }

    /// WS14: `function f(cb) { cb(); }` with a module-level `function
    /// cb` — the parameter is the callee, not the module's function. A
    /// function nested in the binding's own function (the value the
    /// binding may hold) still binds; a call outside the binding's scope
    /// is untouched.
    #[test]
    fn a_parameter_or_local_shadows_the_files_function() {
        let defs = vec![
            mk_def("f", "f", DefVariant::FreeFunction, (0, 100)),
            mk_def("cb", "cb", DefVariant::FreeFunction, (200, 300)),
            mk_def("g", "g", DefVariant::FreeFunction, (400, 500)),
            mk_def("cb", "g.cb", DefVariant::FreeFunction, (410, 420)),
        ];
        let refs = vec![mk_ref("cb", 50), mk_ref("cb", 450), mk_ref("cb", 250)];
        let mut facts = facts_with_lang("javascript", defs, refs);
        facts.locals = vec![param("cb", 0, 100), local("cb", 405, 500)];
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let dsts: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32()))
            .collect();
        // 50: shadowed by the parameter. 450: the nested `cb` the local
        // may hold. 250 (inside `cb` itself, out of every binding): the
        // module's.
        assert_eq!(dsts, vec![(450, 3), (250, 1)], "{dsts:?}");
        assert!(
            out.unresolved
                .iter()
                .any(|u| u.site_byte == 50
                    && u.reason == UnresolvedReason::ShadowedByLocal),
            "{:?}",
            out.unresolved
        );
    }

    /// WS14b: `let helper x = helper (x * 2)` without `rec` calls the
    /// earlier `helper`, never the binding it sits in.
    #[test]
    fn a_non_recursive_binding_is_not_its_own_callee() {
        let defs = vec![
            mk_def("helper", "helper", DefVariant::FreeFunction, (0, 20)),
            mk_def("helper", "helper", DefVariant::FreeFunction, (30, 60)),
        ];
        let mut call = mk_ref("helper", 45);
        call.not_def = Some(30);
        let facts = facts_with_lang("ocaml", defs.clone(), vec![call]);
        let out = link_file(&facts, &mk_map(&facts));
        let dsts: Vec<u32> = out.edges.iter().map(|e| e.dst.as_u32()).collect();
        assert_eq!(dsts, vec![0], "{dsts:?}");
        // Near miss: under `let rec` (no `not_def`) it is itself.
        let facts = facts_with_lang("ocaml", defs, vec![mk_ref("helper", 45)]);
        let out = link_file(&facts, &mk_map(&facts));
        let dsts: Vec<u32> = out.edges.iter().map(|e| e.dst.as_u32()).collect();
        assert_eq!(dsts, vec![1], "{dsts:?}");
    }

    /// WS14: a local bound by assignment may hold a closure another
    /// function of the file returns (`is_valid = factory(x)` then
    /// `is_valid(i)`): the nested definition stays its candidate; a
    /// module-level one of the same name is shadowed.
    #[test]
    fn a_local_may_hold_a_closure_a_factory_returns() {
        let defs = vec![
            mk_def("factory", "m.factory", DefVariant::FreeFunction, (0, 100)),
            mk_def(
                "is_valid",
                "m.factory.is_valid",
                DefVariant::FreeFunction,
                (10, 50),
            ),
            mk_def("run", "m.run", DefVariant::FreeFunction, (200, 300)),
        ];
        let binding = cgg_core::LocalBinding {
            name: "is_valid".into(),
            start_byte: 230,
            end_byte: 300,
            decl_byte: 210,
            param: false,
        };
        // `is_valid = factory(x)`: the initializer calls the factory.
        let mut facts = facts_with_lang(
            "python",
            defs.clone(),
            vec![mk_ref("factory", 220), mk_ref("is_valid", 250)],
        );
        facts.locals = vec![binding.clone()];
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let got: Vec<(u32, Confidence)> = out
            .edges
            .iter()
            .filter(|e| e.site_byte == 250)
            .map(|e| (e.dst.as_u32(), e.confidence))
            .collect();
        // Kept, but `is_valid` is not visible by name in `run`: a guess.
        assert_eq!(got, vec![(1, Confidence::Medium)], "{:?}", out);
        // WS33 near miss: `is_valid = other(x)` (or destructured props,
        // a capture) holds no closure of `factory`: the local shadows.
        let mut facts = facts_with_lang(
            "python",
            defs,
            vec![mk_ref("other", 220), mk_ref("is_valid", 250)],
        );
        facts.locals = vec![binding];
        let out = link_file(&facts, &mk_map(&facts));
        assert!(
            out.edges.iter().all(|e| e.site_byte != 250),
            "{:?}",
            out.edges
        );
        assert!(
            out.unresolved
                .iter()
                .any(|u| u.site_byte == 250
                    && u.reason == UnresolvedReason::ShadowedByLocal),
            "{:?}",
            out.unresolved
        );
    }

    /// WS19 gap 1: a receiver whose type propagation only guessed
    /// (`service = mk()` typed `Service` because the file declares one)
    /// binds its one same-file candidate at medium, never high — as
    /// cross-file already required. Near miss: the same receiver typed
    /// from a declaration stays high.
    #[test]
    fn a_guessed_receiver_type_never_binds_high_in_the_file() {
        for (weak, want) in [(true, Confidence::Medium), (false, Confidence::High)] {
            let defs = vec![
                mk_def("run", "Service.run", DefVariant::InherentMethod, (0, 20)),
                mk_def("main", "main", DefVariant::FreeFunction, (30, 80)),
            ];
            let mut call = mk_ref("run", 50);
            call.receiver_hint = "Service".into();
            call.dot_call = true;
            call.weak_receiver_type = weak;
            for lang in ["python", "java", "swift", "go", "rust"] {
                let facts = facts_with_lang(lang, defs.clone(), vec![call.clone()]);
                let out = link_file(&facts, &mk_map(&facts));
                assert_eq!(out.edges.len(), 1, "{lang}: {:?}", out);
                assert_eq!(out.edges[0].confidence, want, "{lang} weak={weak}");
            }
        }
    }

    /// WS19 gap 1, overload sets: an argument count that leaves one
    /// overload makes the overload certain, not the receiver's type.
    #[test]
    fn a_guessed_receiver_type_keeps_an_arity_narrowed_overload_medium() {
        for (weak, want) in [(true, Confidence::Medium), (false, Confidence::High)] {
            let mut one = mk_def("put", "Box.put", DefVariant::InherentMethod, (0, 20));
            one.signature_hint = "void put(int a)".into();
            let mut two = mk_def("put", "Box.put", DefVariant::InherentMethod, (20, 40));
            two.signature_hint = "void put(int a, int b)".into();
            let main = mk_def("main", "main", DefVariant::FreeFunction, (50, 90));
            let mut call = mk_ref("put", 60);
            call.receiver_hint = "Box".into();
            call.dot_call = true;
            call.arity = Some(1);
            call.weak_receiver_type = weak;
            let facts = facts_with_lang("java", vec![one, two, main], vec![call]);
            let out = link_file(&facts, &mk_map(&facts));
            let got: Vec<(u32, Confidence)> = out
                .edges
                .iter()
                .map(|e| (e.dst.as_u32(), e.confidence))
                .collect();
            assert_eq!(got, vec![(0, want)], "weak={weak}");
        }
    }

    /// WS19 gap 2: a lone function nested in another is visible by name
    /// only inside it. Called from elsewhere it is kept (a closure may
    /// escape) but at medium; called inside its parent it stays high.
    /// Every lexically scoped language.
    #[test]
    fn a_lone_nested_function_called_from_outside_its_parent_is_medium() {
        let langs = [
            "python",
            "javascript",
            "typescript",
            "lua",
            "ocaml",
            "fsharp",
            "scala",
            "kotlin",
            "swift",
            "rust",
            "dart",
            "haskell",
            "julia",
        ];
        for lang in langs {
            let defs = vec![
                mk_def("outer", "outer", DefVariant::FreeFunction, (0, 100)),
                mk_def("helper", "outer.helper", DefVariant::FreeFunction, (10, 40)),
                mk_def("other", "other", DefVariant::FreeFunction, (200, 300)),
            ];
            let refs = vec![mk_ref("helper", 60), mk_ref("helper", 250)];
            let mut facts = facts_with_lang(lang, defs, refs);
            // JS/TS narrow only where the file's scopes were read.
            facts.locals = vec![param("a", 0, 100)];
            let out = link_file(&facts, &mk_map(&facts));
            let got: Vec<(u32, u32, Confidence)> = out
                .edges
                .iter()
                .map(|e| (e.site_byte, e.dst.as_u32(), e.confidence))
                .collect();
            let mut want = vec![(60, 1, Confidence::High), (250, 1, Confidence::Medium)];
            // Haskell: not in scope there, so an import's or no function.
            if lang == "haskell" {
                want.pop();
            }
            assert_eq!(got, want, "{lang}");
        }
        // Near miss: a language whose functions do not nest lexically
        // keeps its reading.
        let defs = vec![
            mk_def("outer", "outer", DefVariant::FreeFunction, (0, 100)),
            mk_def("helper", "outer.helper", DefVariant::FreeFunction, (10, 40)),
            mk_def("other", "other", DefVariant::FreeFunction, (200, 300)),
        ];
        let facts = facts_with_lang("c", defs, vec![mk_ref("helper", 250)]);
        let out = link_file(&facts, &mk_map(&facts));
        assert_eq!(out.edges[0].confidence, Confidence::High);
    }

    /// WS19 gap 3: a lambda or closure parameter (`(go) => go()`,
    /// `lambda go: go()`, `|go| go()`, `fun go -> go ()`) is a parameter:
    /// a function nested in some other function is never what the caller
    /// passed. Its scope is the lambda, not a definition, which the old
    /// "scope equals the innermost definition" test missed. Near miss: a
    /// local bound by assignment may still hold that nested function.
    #[test]
    fn a_closure_parameter_shadows_nested_functions_elsewhere() {
        for lang in [
            "python",
            "javascript",
            "typescript",
            "lua",
            "ocaml",
            "scala",
            "kotlin",
            "swift",
            "rust",
            "dart",
        ] {
            let defs = vec![
                mk_def("outer", "outer", DefVariant::FreeFunction, (0, 100)),
                mk_def("go", "outer.go", DefVariant::FreeFunction, (10, 40)),
                mk_def("other", "other", DefVariant::FreeFunction, (200, 300)),
            ];
            // `f = (go) => go()` in `other`: the lambda spans 220..260.
            let mut facts = facts_with_lang(lang, defs.clone(), vec![mk_ref("go", 240)]);
            facts.locals = vec![param("go", 220, 260)];
            let out = link_file(&facts, &mk_map(&facts));
            assert!(out.edges.is_empty(), "{lang}: {:?}", out.edges);
            assert!(
                out.unresolved
                    .iter()
                    .any(|u| u.reason == UnresolvedReason::ShadowedByLocal),
                "{lang}: {:?}",
                out.unresolved
            );
            // Near miss: `go = outer()` then `go()` — a local whose
            // initializer calls the function `go` is nested in.
            let mut facts = facts_with_lang(
                lang,
                defs,
                vec![mk_ref("outer", 215), mk_ref("go", 240)],
            );
            facts.locals = vec![cgg_core::LocalBinding {
                decl_byte: 210,
                ..local("go", 220, 300)
            }];
            let out = link_file(&facts, &mk_map(&facts));
            let got: Vec<(u32, Confidence)> = out
                .edges
                .iter()
                .filter(|e| e.site_byte == 240)
                .map(|e| (e.dst.as_u32(), e.confidence))
                .collect();
            assert_eq!(got, vec![(1, Confidence::Medium)], "{lang}");
        }
    }

    /// WS27: two Go tests each declare `stubs := func…`; `stubs()` in the
    /// second, through its local, is that test's closure only. A call in a
    /// function declaring no such local is the package's `stubs`.
    #[test]
    fn go_named_closures_are_scoped_to_their_function() {
        let defs = vec![
            mk_def("t1", "p.t1", DefVariant::FreeFunction, (0, 100)),
            mk_def("stubs", "p.stubs", DefVariant::FreeFunction, (10, 30)),
            mk_def("t2", "p.t2", DefVariant::FreeFunction, (100, 200)),
            mk_def("stubs", "p.stubs", DefVariant::FreeFunction, (110, 130)),
            mk_def("stubs", "p.stubs", DefVariant::FreeFunction, (300, 320)),
            mk_def("t3", "p.t3", DefVariant::FreeFunction, (400, 500)),
        ];
        let mut facts =
            facts_with_lang("go", defs, vec![mk_ref("stubs", 150), mk_ref("stubs", 450)]);
        facts.locals = vec![local("stubs", 30, 100), local("stubs", 130, 200)];
        let out = link_file(&facts, &mk_map(&facts));
        let got: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32()))
            .collect();
        assert_eq!(got, vec![(150, 3), (450, 4)], "{:?}", out.unresolved);
    }

    /// WS27: a C function-like macro expands before any scope applies,
    /// so `pick(x)` beside a parameter `pick` is the macro; a function of
    /// that name is shadowed.
    #[test]
    fn a_c_macro_is_not_shadowed_by_a_local() {
        let mut defs = vec![
            mk_def("pick", "pick", DefVariant::FreeFunction, (0, 10)),
            mk_def("f", "f", DefVariant::FreeFunction, (20, 100)),
        ];
        defs[0].attributes = vec!["macro".into()];
        let mut facts = facts_with_lang("c", defs.clone(), vec![mk_ref("pick", 50)]);
        facts.locals = vec![param("pick", 20, 100)];
        let out = link_file(&facts, &mk_map(&facts));
        assert_eq!(out.edges.len(), 1, "{:?}", out.unresolved);
        // Near miss: the same name as a function is shadowed.
        defs[0].attributes.clear();
        let mut facts = facts_with_lang("c", defs, vec![mk_ref("pick", 50)]);
        facts.locals = vec![param("pick", 20, 100)];
        let out = link_file(&facts, &mk_map(&facts));
        assert!(out.edges.is_empty(), "{:?}", out.edges);
    }

    /// WS27: two `stubs := func…` in sibling closures of one Go test
    /// share the test as their enclosing definition; a call through the
    /// second local is the closure its own declaration defines.
    #[test]
    fn go_local_closure_is_the_one_its_declaration_defines() {
        let defs = vec![
            mk_def("t", "p.t", DefVariant::FreeFunction, (0, 200)),
            mk_def("stubs", "p.stubs", DefVariant::FreeFunction, (10, 30)),
            mk_def("stubs", "p.stubs", DefVariant::FreeFunction, (110, 130)),
        ];
        let mut facts = facts_with_lang("go", defs, vec![mk_ref("stubs", 150)]);
        let mut b = local("stubs", 130, 190);
        b.decl_byte = 110;
        facts.locals = vec![local("stubs", 30, 90), b];
        let out = link_file(&facts, &mk_map(&facts));
        let got: Vec<u32> = out.edges.iter().map(|e| e.dst.as_u32()).collect();
        assert_eq!(got, vec![2], "{:?}", out.unresolved);
    }

    /// WS14: lexical scope beyond Python. Three OCaml functions each
    /// define a local `go`; a call inside one is its own. Two `let`s of
    /// one name in one scope: the later one, if before the call, shadows.
    #[test]
    fn nested_functions_are_scoped_lexically_in_ml_style_languages() {
        let defs = vec![
            mk_def("concat", "concat", DefVariant::FreeFunction, (0, 100)),
            mk_def("go", "go", DefVariant::FreeFunction, (10, 90)),
            mk_def("connect", "connect", DefVariant::FreeFunction, (200, 300)),
            mk_def("go", "go", DefVariant::FreeFunction, (210, 280)),
            mk_def("t", "t", DefVariant::FreeFunction, (400, 600)),
            mk_def("pv", "pv", DefVariant::FreeFunction, (410, 420)),
            mk_def("pv", "pv", DefVariant::FreeFunction, (500, 510)),
        ];
        let refs = vec![mk_ref("go", 290), mk_ref("pv", 450), mk_ref("pv", 550)];
        let facts = facts_with_lang("ocaml", defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let dsts: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32()))
            .collect();
        assert_eq!(dsts, vec![(290, 3), (450, 5), (550, 6)], "{dsts:?}");
        // Near miss: a Kotlin member is not a local of its class's
        // constructor span — the class span does not make it "innermost".
        let defs = vec![
            mk_def("K", "K", DefVariant::Constructor, (0, 100)),
            mk_def("h", "K.h", DefVariant::InherentMethod, (10, 50)),
            mk_def("h", "h", DefVariant::FreeFunction, (200, 300)),
        ];
        let facts = facts_with_lang("kotlin", defs, vec![mk_ref("h", 20)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert!(out.edges.is_empty(), "{:?}", out.edges);
    }

    #[test]
    fn single_match_emits_edge() {
        // def foo at bytes 0..100, def bar at bytes 100..200
        // ref at byte 50 (inside foo) calls "bar"
        let defs = vec![
            mk_def("foo", "m::foo", DefVariant::FreeFunction, (0, 100)),
            mk_def("bar", "m::bar", DefVariant::FreeFunction, (100, 200)),
        ];
        let refs = vec![mk_ref("bar", 50)];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.unresolved.len(), 0);
        let e = &out.edges[0];
        assert_eq!(e.src, CallableId::new(0));
        assert_eq!(e.dst, CallableId::new(1));
        assert_eq!(e.confidence, Confidence::High);
        assert_eq!(e.resolver.as_str(), "intra-file");
    }

    // Two `PartialOrd` impls on one type: inside one of them,
    // `self.partial_cmp(..)` is that impl's own method.
    #[test]
    fn self_call_prefers_the_callers_own_impl_block() {
        let a = "m::<T as PartialOrd>";
        let b = "m::<T as PartialOrd<i32>>";
        let defs = vec![
            mk_def(
                "partial_cmp",
                &format!("{a}::partial_cmp"),
                DefVariant::TraitMethod,
                (0, 100),
            ),
            mk_def(
                "partial_cmp",
                &format!("{b}::partial_cmp"),
                DefVariant::TraitMethod,
                (100, 200),
            ),
            mk_def(
                "gt",
                &format!("{b}::gt"),
                DefVariant::TraitMethod,
                (200, 300),
            ),
        ];
        let mut r = mk_ref("partial_cmp", 250);
        r.receiver_hint = "self".into();
        let facts = facts_with(defs, vec![r]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1, "{:?}", out.edges);
        assert_eq!(out.edges[0].dst, map[&(facts.file, 1)]);
    }

    // C++: the in-class declaration is `(anonymous)::Target::f`, the
    // out-of-line definition `Target::f`. Same type — the own-block
    // tie-break must not drop the definition (cmake `DumpDebugger`).
    #[test]
    fn self_call_keeps_declaration_and_out_of_line_definition() {
        let defs = vec![
            mk_def(
                "f",
                "(anonymous)::Target::f",
                DefVariant::InherentMethod,
                (0, 10),
            ),
            mk_def(
                "dump",
                "(anonymous)::Target::dump",
                DefVariant::InherentMethod,
                (10, 100),
            ),
            mk_def("f", "Target::f", DefVariant::InherentMethod, (100, 200)),
        ];
        let mut r = mk_ref("f", 50);
        r.receiver_hint = "this".into();
        let facts = facts_with(defs, vec![r]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        // Not narrowed to the declaration alone: both survive (and with
        // two candidates the site is left to the cross-file pass).
        assert!(out.edges.is_empty(), "{:?}", out.edges);
        assert!(same_type_prefix(
            "cm::PathResolver::(anonymous)::Impl",
            "cm::PathResolver::Impl<Policy>"
        ));
        assert!(!same_type_prefix(
            "m::<T as PartialOrd>",
            "m::<T as PartialOrd<i32>>"
        ));
        assert!(!same_type_prefix("a.Outer.Builder", "a.Other.Builder"));
    }

    #[test]
    fn zero_candidates_unresolved_no_candidate() {
        let defs = vec![mk_def("foo", "m::foo", DefVariant::FreeFunction, (0, 100))];
        let refs = vec![mk_ref("baz", 50)];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 0);
        assert_eq!(out.unresolved.len(), 1);
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::NoCandidateInFile
        );
        assert_eq!(out.unresolved[0].name, "baz");
    }

    #[test]
    fn an_overload_set_binds_every_overload_at_medium() {
        // `matrix4::element(int, int)` and its `const` twin: one callee,
        // unknown overload. Dropping it as ambiguous lost every call.
        // The caller is a member of `matrix4`, where a bare name reaches
        // the class's members.
        let defs = vec![
            mk_def(
                "caller",
                "matrix4::caller",
                DefVariant::InherentMethod,
                (0, 50),
            ),
            mk_def(
                "element",
                "matrix4::element",
                DefVariant::InherentMethod,
                (50, 80),
            ),
            mk_def(
                "element",
                "matrix4::element",
                DefVariant::InherentMethod,
                (80, 110),
            ),
        ];
        let facts = facts_with_lang("cpp", defs, vec![mk_ref("element", 10)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert!(out.unresolved.is_empty(), "{:?}", out.unresolved);
        let dsts: Vec<_> = out.edges.iter().map(|e| e.dst).collect();
        assert_eq!(dsts, vec![CallableId::new(1), CallableId::new(2)]);
        assert!(out.edges.iter().all(|e| e.confidence == Confidence::Medium));
        // `--fanout-cap 0` means never guess, overloads included.
        let capped = link_file_with_cap(&facts, &map, 0);
        assert!(capped.edges.is_empty());
        assert_eq!(
            capped.unresolved[0].reason,
            UnresolvedReason::FanoutCapExceeded { candidates: 2 }
        );
    }

    #[test]
    fn erlang_clauses_bind_once_to_the_function_of_the_calls_arity() {
        // `f(0) -> …; f(N) -> …` is one function `f/1`; `f(A, B)` is a
        // different function `f/2`. `f(1)` reaches the first clause of
        // `f/1`, certainly, and nothing of `f/2`.
        let clause = |sig: &str, span: (u32, u32)| {
            let mut d = mk_def("f", "m:f", DefVariant::FreeFunction, span);
            d.signature_hint = sig.to_string();
            d
        };
        let defs = vec![
            mk_def("g", "m:g", DefVariant::FreeFunction, (0, 50)),
            clause("f(0) -> zero", (50, 70)),
            clause("f(N) -> N", (70, 90)),
            clause("f(A, B) -> A + B", (90, 110)),
        ];
        let mut r = mk_ref("f", 10);
        r.arity = Some(1);
        let facts = facts_with_lang("erlang", defs, vec![r]);
        let map = mk_map(&facts);
        let out = link_file_with_cap(&facts, &map, 0);
        assert!(out.unresolved.is_empty(), "{:?}", out.unresolved);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].dst, CallableId::new(1));
        assert_eq!(out.edges[0].confidence, Confidence::High);
    }

    /// FINDINGS R14: `m:f(…)` written in module `m` is the file's own `f`
    /// (self-recursion included); `other:f(…)` is never the file's `f`.
    #[test]
    fn erlang_remote_call_binds_in_file_only_for_its_own_module() {
        let mut f = mk_def("f", "m:f", DefVariant::FreeFunction, (0, 50));
        f.signature_hint = "f(N) -> m:f(N - 1)".into();
        let defs = vec![f];
        let mut own = mk_ref("m:f", 10);
        own.receiver_hint = "m".into();
        own.arity = Some(1);
        let mut other = mk_ref("other:f", 20);
        other.receiver_hint = "other".into();
        other.arity = Some(1);
        let facts = facts_with_lang("erlang", defs, vec![own, other]);
        let map = mk_map(&facts);
        let out = link_file_with_cap(&facts, &map, 0);
        let sites: Vec<u32> = out.edges.iter().map(|e| e.site_byte).collect();
        assert_eq!(sites, vec![10], "{:?}", out.edges);
        assert_eq!(out.edges[0].dst, CallableId::new(0));
    }

    #[test]
    fn clause_arity_reads_the_signature() {
        assert_eq!(clause_arity("f(A, {B, C}) -> x", "f"), Some(2));
        assert_eq!(clause_arity("g() -> f(1)", "g"), Some(0));
        assert_eq!(clause_arity("def g, do: f(1)", "g"), Some(0));
        assert_eq!(clause_arity("def f(a), do", "f"), Some(1));
    }

    #[test]
    fn a_repeated_name_in_a_language_without_overloading_stays_ambiguous() {
        // Two `lookahead1W` in one minified bundle are two scopes, not
        // an overload set.
        let defs = vec![
            mk_def("caller", "caller", DefVariant::FreeFunction, (0, 50)),
            mk_def(
                "lookahead1W",
                "lookahead1W",
                DefVariant::FreeFunction,
                (50, 80),
            ),
            mk_def(
                "lookahead1W",
                "lookahead1W",
                DefVariant::FreeFunction,
                (80, 110),
            ),
        ];
        let facts = facts_with_lang("javascript", defs, vec![mk_ref("lookahead1W", 10)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert!(out.edges.is_empty());
        assert_eq!(out.unresolved[0].reason, UnresolvedReason::AmbiguousInFile);
    }

    #[test]
    fn a_bodiless_declaration_yields_to_a_concrete_same_file_candidate() {
        // Swift: `protocol P { func request(for:) }` beside
        // `class D { func request(for:as:) }`; a bare `request(...)` in
        // `D` runs D's body, never the protocol requirement.
        let mut req = mk_def("request", "P.request", DefVariant::TraitMethod, (0, 20));
        req.attributes = vec!["abstract".into()];
        let defs = vec![
            req.clone(),
            mk_def("request", "D.request", DefVariant::InherentMethod, (20, 40)),
            mk_def("go", "D.go", DefVariant::InherentMethod, (40, 80)),
        ];
        let facts = facts_with_lang("swift", defs, vec![mk_ref("request", 50)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1, "{out:?}");
        assert_eq!(out.edges[0].dst, CallableId::new(1));
        // Near miss: two declarations only stay ambiguous.
        let mut req2 = mk_def("request", "Q.request", DefVariant::TraitMethod, (20, 40));
        req2.attributes = vec!["abstract".into()];
        let defs = vec![
            req,
            req2,
            mk_def("go", "D.go", DefVariant::InherentMethod, (40, 80)),
        ];
        let facts = facts_with_lang("swift", defs, vec![mk_ref("request", 50)]);
        let map = mk_map(&facts);
        assert!(link_file(&facts, &map).edges.is_empty());
    }

    #[test]
    fn ambiguous_name_flags_unresolved() {
        // Two defs named `m` — common in Rust where `impl A { fn m } impl B { fn m }`.
        // Ruby, where a bare name *is* an implicit-self method call, so
        // both candidates are genuinely in scope and the ambiguity is
        // real. In Rust the same source resolves to neither — see
        // `a_bare_call_does_not_reach_a_method`.
        // The caller's class includes both modules.
        let mut caller = mk_def(
            "caller",
            "m::C::caller",
            DefVariant::InherentMethod,
            (0, 50),
        );
        caller.base_types = vec!["A".into(), "B".into()];
        let defs = vec![
            caller,
            mk_def("m", "m::A::m", DefVariant::InherentMethod, (50, 80)),
            mk_def("m", "m::B::m", DefVariant::InherentMethod, (80, 110)),
        ];
        let facts = facts_with_lang("ruby", defs, vec![mk_ref("m", 10)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 0);
        assert_eq!(out.unresolved.len(), 1);
        assert_eq!(out.unresolved[0].reason, UnresolvedReason::AmbiguousInFile);
        // Evidence is recorded for the regression instrument (Issue 9).
        assert_eq!(out.unresolved[0].candidates.file_local, 2);
    }

    /// FINDINGS A6, Perl: a bare `zlist($d)` in `package main` is
    /// `main::zlist`, not the `Repo::zlist` declared above it in the
    /// same file; inside `package Repo` the same bare call is that sub.
    #[test]
    fn a_perl_bare_call_stays_in_its_package() {
        let defs = vec![
            mk_def("zlist", "Repo::zlist", DefVariant::FreeFunction, (0, 40)),
            mk_def(
                "use_own",
                "Repo::use_own",
                DefVariant::FreeFunction,
                (40, 80),
            ),
            mk_def(
                "zlist2",
                "main::zlist2",
                DefVariant::FreeFunction,
                (80, 100),
            ),
            mk_def("top", "main::top", DefVariant::FreeFunction, (100, 200)),
        ];
        let refs = vec![
            mk_ref("zlist", 50),
            mk_ref("zlist", 120),
            mk_ref("zlist2", 130),
        ];
        let facts = facts_with_lang("perl", defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let bound: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, (e.dst == map[&(FileId::new(0), 0)]) as u32))
            .collect();
        // `use_own` -> `Repo::zlist`; `top` -> `main::zlist2` only.
        assert_eq!(bound, vec![(50, 1), (130, 0)]);
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::NotInScopeForBareCall { methods: 1 }
        );
    }

    /// Lua: a bare `zlist()` reaches a function bound to a plain name,
    /// never one stored in a table field (`Repo:zlist`), which is only
    /// reached through the table.
    #[test]
    fn a_lua_bare_call_never_reaches_a_table_member() {
        let defs = vec![
            mk_def("zlist", "Repo:zlist", DefVariant::InherentMethod, (0, 40)),
            mk_def("top", "top", DefVariant::FreeFunction, (40, 100)),
            mk_def("helper", "helper", DefVariant::FreeFunction, (100, 120)),
        ];
        let mut through = mk_ref("zlist", 70);
        through.receiver_hint = "Repo".into();
        let refs = vec![mk_ref("zlist", 50), mk_ref("helper", 60), through];
        let facts = facts_with_lang("lua", defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let bound: Vec<u32> = out.edges.iter().map(|e| e.site_byte).collect();
        assert_eq!(bound, vec![60, 70]);
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::NotInScopeForBareCall { methods: 1 }
        );
    }

    /// A bare identifier does not reach a method, and says so.
    ///
    /// `helper(2)` inside a file that also defines `Holder.helper` was
    /// resolving to the method — at `high`, because same-file resolution
    /// outranks the cross-file import that is the real target. The
    /// reason it now records matters as much as the dropped edge:
    /// `no-candidate-in-file` reads as "this name does not exist", which
    /// is the opposite of the truth.
    #[test]
    fn a_bare_call_does_not_reach_a_method() {
        let defs = vec![
            mk_def("caller", "m::caller", DefVariant::FreeFunction, (0, 50)),
            mk_def(
                "helper",
                "m::Holder::helper",
                DefVariant::InherentMethod,
                (50, 80),
            ),
        ];
        let facts = facts_with(defs, vec![mk_ref("helper", 10)]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(
            out.edges.len(),
            0,
            "a method is not in scope for a bare call"
        );
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::NotInScopeForBareCall { methods: 1 }
        );
    }

    /// A bare call in a member reaches the members of its own type, the
    /// types enclosing it, its bases and imports — never those of an
    /// unrelated type of the same file, which bound `high` before 0.18.2.
    /// Groovy and Kotlin keep it in a closure (whose delegate may supply the
    /// receiver), and C++ (namespace functions recorded like members,
    /// argument-dependent lookup) anywhere, at medium.
    #[test]
    fn a_bare_call_reaches_only_members_in_scope() {
        for (lang, sep, want) in [
            ("java", ".", None),
            ("csharp", ".", None),
            ("swift", ".", None),
            ("dart", "::", None),
            ("cpp", "::", Some(Confidence::Medium)),
            ("ruby", "::", None),
            ("solidity", ".", None),
            ("ql", "::", None),
            ("fsharp", ".", None),
            ("powershell", ".", None),
            ("kotlin", ".", None),
            ("groovy", ".", None),
        ] {
            let q = |o: &str, n: &str| format!("{o}{sep}{n}");
            let defs = vec![
                mk_def(
                    "helper",
                    &q("Other", "helper"),
                    DefVariant::InherentMethod,
                    (0, 20),
                ),
                mk_def(
                    "run",
                    &q("Svc", "run"),
                    DefVariant::InherentMethod,
                    (30, 60),
                ),
            ];
            let facts = facts_with_lang(lang, defs, vec![mk_ref("helper", 40)]);
            let out = link_file(&facts, &mk_map(&facts));
            let got = out.edges.first().map(|e| e.confidence);
            assert_eq!(got, want, "{lang}: {:?}", out.edges);
            if want.is_none() {
                assert_eq!(
                    out.unresolved[0].reason,
                    UnresolvedReason::NotInScopeForBareCall { methods: 1 },
                    "{lang}"
                );
            }
            // Near miss: the caller's own type, an enclosing type and a
            // base stay `high` (F# and PowerShell need `this`/`$this`).
            if matches!(lang, "fsharp" | "powershell") {
                continue;
            }
            let mut run = mk_def(
                "run",
                &q("Svc", "run"),
                DefVariant::InherentMethod,
                (30, 60),
            );
            run.base_types = vec!["Base".into()];
            let inner = q(&q("Svc", "Inner"), "go");
            let defs = vec![
                mk_def("own", &q("Svc", "own"), DefVariant::InherentMethod, (0, 10)),
                mk_def(
                    "inh",
                    &q("Base", "inh"),
                    DefVariant::InherentMethod,
                    (10, 20),
                ),
                run,
                mk_def("go", &inner, DefVariant::InherentMethod, (70, 90)),
            ];
            let refs = vec![mk_ref("own", 40), mk_ref("inh", 45), mk_ref("own", 80)];
            let facts = facts_with_lang(lang, defs, refs);
            let out = link_file(&facts, &mk_map(&facts));
            let got: Vec<(u32, u32, Confidence)> = out
                .edges
                .iter()
                .map(|e| (e.site_byte, e.dst.as_u32(), e.confidence))
                .collect();
            // Ruby method lookup is not lexical: `Svc::Inner#go` does not
            // see `Svc#own`.
            let mut expect = vec![(40, 0, Confidence::High), (45, 1, Confidence::High)];
            if lang != "ruby" {
                expect.push((80, 0, Confidence::High));
            }
            assert_eq!(got, expect, "{lang}");
        }
    }

    /// A Kotlin extension's body sees its receiver's members; a name
    /// another type of the file declares as well is left to cross-file,
    /// which reads the receiver by its path.
    #[test]
    fn a_kotlin_extension_reaches_its_receiver_type() {
        assert_eq!(
            kotlin_extension_receiver(
                "operator fun <T> Preference<Set<T>>.plusAssign(item: T)",
                "plusAssign"
            ),
            Some("Preference")
        );
        assert_eq!(
            kotlin_extension_receiver("fun plain(x: Int)", "plain"),
            None
        );
        let mut ext = mk_def(
            "plusAssign",
            "p.plusAssign",
            DefVariant::InherentMethod,
            (100, 140),
        );
        ext.signature_hint =
            "operator fun <T> Preference<Set<T>>.plusAssign(item: T)".into();
        let defs = vec![
            mk_def(
                "set",
                "p.Preference.set",
                DefVariant::InherentMethod,
                (0, 10),
            ),
            mk_def(
                "get",
                "p.Preference.get",
                DefVariant::InherentMethod,
                (10, 20),
            ),
            mk_def("set", "p.Other.set", DefVariant::InherentMethod, (30, 40)),
            ext,
        ];
        let facts =
            facts_with_lang("kotlin", defs, vec![mk_ref("set", 110), mk_ref("get", 120)]);
        let out = link_file(&facts, &mk_map(&facts));
        let got: Vec<(u32, u32, Confidence)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32(), e.confidence))
            .collect();
        // `set` is `Other`'s too.
        assert_eq!(got, vec![(120, 1, Confidence::High)]);
    }

    /// C++: an anonymous namespace is transparent, and a body a macro
    /// defines (gtest `TEST_F`) is not judged.
    #[test]
    fn cpp_anonymous_namespaces_and_macro_bodies_stay_in_scope() {
        let defs = vec![
            mk_def(
                "helper",
                "g::(anonymous)::helper",
                DefVariant::InherentMethod,
                (0, 10),
            ),
            mk_def(
                "top",
                "(anonymous)::top",
                DefVariant::InherentMethod,
                (10, 20),
            ),
            mk_def(
                "setUp",
                "g::Fixture::setUp",
                DefVariant::InherentMethod,
                (20, 30),
            ),
            mk_def("run", "g::run", DefVariant::InherentMethod, (40, 60)),
            mk_def("TEST_F", "g::TEST_F", DefVariant::InherentMethod, (60, 80)),
        ];
        let refs = vec![mk_ref("helper", 45), mk_ref("top", 50), mk_ref("setUp", 70)];
        let facts = facts_with_lang("cpp", defs, refs);
        let out = link_file(&facts, &mk_map(&facts));
        let got: Vec<(u32, u32, Confidence)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32(), e.confidence))
            .collect();
        assert_eq!(
            got,
            vec![
                (45, 0, Confidence::High),
                (50, 1, Confidence::High),
                (70, 2, Confidence::High)
            ]
        );
    }

    /// Zig: a container's declaration is in scope by bare name only inside
    /// that container.
    #[test]
    fn a_zig_bare_call_stays_in_its_container() {
        let defs = vec![
            mk_def("helper", "helper", DefVariant::FreeFunction, (10, 20)),
            mk_def("run", "run", DefVariant::FreeFunction, (40, 60)),
            mk_def("own", "own", DefVariant::FreeFunction, (65, 70)),
        ];
        let mut facts =
            facts_with_lang("zig", defs, vec![mk_ref("helper", 50), mk_ref("own", 55)]);
        let span = |name: &str, start: u32, end: u32| cgg_core::TypeSpan {
            name: name.into(),
            start_byte: start,
            end_byte: end,
            kind: String::new(),
            bases: Vec::new(),
            ..Default::default()
        };
        facts.type_spans = vec![span("Other", 0, 30), span("Svc", 35, 80)];
        let out = link_file(&facts, &mk_map(&facts));
        let got: Vec<(u32, u32)> = out
            .edges
            .iter()
            .map(|e| (e.site_byte, e.dst.as_u32()))
            .collect();
        assert_eq!(got, vec![(55, 2)]);
    }

    #[test]
    fn a_cpp_receiver_type_is_a_class_by_its_path() {
        for (owner, receiver, same) in [
            ("detail::Vec", "lib::detail::Vec<int>", true),
            ("(anonymous)::Vec", "Vec", true),
            ("Sel::Null", "Sel", false),
            ("Moc::Job", "Pool::Job", false),
            ("fmt::formatter<Uuid>", "fmt::formatter<View>", false),
            ("fmt::formatter<Uuid>", "fmt::formatter", false),
            ("fmt::formatter<Uuid>", "fmt::formatter<Uuid>", true),
        ] {
            assert_eq!(cpp_same_class(owner, receiver), same, "{owner} {receiver}");
        }
    }

    #[test]
    fn owner_qualifier_disambiguates_same_name() {
        // Both `Parser::new` and `Cursor::new` exist; `Parser::new()`
        // names the owner, so exactly one candidate must win (Issue 1).
        let defs = vec![
            mk_def("build", "m::build", DefVariant::FreeFunction, (0, 50)),
            mk_def("new", "m::Parser::new", DefVariant::Constructor, (50, 80)),
            mk_def("new", "m::Cursor::new", DefVariant::Constructor, (80, 110)),
        ];
        let refs = vec![RefRecord {
            name: "new".into(),
            receiver_hint: "Parser".into(),
            site_line: 1,
            site_byte: 10,
            ..Default::default()
        }];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.unresolved.len(), 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].src, CallableId::new(0)); // m::build
        assert_eq!(out.edges[0].dst, CallableId::new(1)); // m::Parser::new
    }

    #[test]
    fn self_qualifier_resolves_to_enclosing_owner() {
        // Inside `Widget::build`, `Self::new()` must bind to
        // `Widget::new`, not the same-named `Gadget::new` (Issue 1).
        let defs = vec![
            mk_def(
                "build",
                "m::Widget::build",
                DefVariant::InherentMethod,
                (0, 50),
            ),
            mk_def("new", "m::Widget::new", DefVariant::Constructor, (50, 80)),
            mk_def("new", "m::Gadget::new", DefVariant::Constructor, (80, 110)),
        ];
        let refs = vec![RefRecord {
            name: "new".into(),
            receiver_hint: "Self".into(),
            site_line: 1,
            site_byte: 10,
            ..Default::default()
        }];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.unresolved.len(), 0);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].src, CallableId::new(0)); // Widget::build
        assert_eq!(out.edges[0].dst, CallableId::new(1)); // Widget::new
    }

    #[test]
    fn smallest_enclosing_wins() {
        // Outer fn at 0..200, inner named closure at 10..50, ref at byte 20.
        // The ref should be attributed to the inner closure (smallest
        // enclosing), not the outer function.
        let defs = vec![
            mk_def("outer", "m::outer", DefVariant::FreeFunction, (0, 200)),
            mk_def(
                "inner",
                "m::outer::inner",
                DefVariant::NamedClosure,
                (10, 50),
            ),
            mk_def("target", "m::target", DefVariant::FreeFunction, (200, 300)),
        ];
        let refs = vec![mk_ref("target", 20)];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1);
        // src must be the closure (id 1), not the outer function (id 0).
        assert_eq!(out.edges[0].src, CallableId::new(1));
        assert_eq!(out.edges[0].dst, CallableId::new(2));
    }

    #[test]
    fn self_call_is_preserved_as_edge() {
        // Recursion: `fn f() { f(); }`
        let defs = vec![mk_def("f", "m::f", DefVariant::FreeFunction, (0, 100))];
        let refs = vec![mk_ref("f", 20)];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].src, out.edges[0].dst);
    }

    #[test]
    fn ref_outside_any_def_is_unresolved() {
        // Top-level statement (not inside any callable).
        let defs = vec![mk_def(
            "foo",
            "m::foo",
            DefVariant::FreeFunction,
            (100, 200),
        )];
        let refs = vec![mk_ref("foo", 10)];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 0);
        assert_eq!(out.unresolved.len(), 1);
        assert_eq!(
            out.unresolved[0].reason,
            UnresolvedReason::NoEnclosingCallable
        );
    }

    #[test]
    fn module_scope_calls_bind_top_level_refs() {
        // `--module-scope-calls`: the injected module scope is the
        // caller of a top-level statement.
        let defs = vec![mk_def(
            "foo",
            "m::foo",
            DefVariant::FreeFunction,
            (100, 200),
        )];
        let refs = vec![mk_ref("foo", 10)];
        let mut facts = facts_with(defs, refs);
        facts.inject_module_scope_def();
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(
            out.edges[0].src,
            map[&(facts.file, cgg_core::MODULE_SCOPE_DEF_INDEX)]
        );
        assert_eq!(out.edges[0].dst, map[&(facts.file, 0)]);
        assert_eq!(out.unresolved.len(), 0);
    }

    #[test]
    fn module_scope_caller_takes_value_refs_too() {
        // `register(handler)` at module top level: the Via::Reference
        // edge gets the module scope as its source.
        let defs = vec![mk_def(
            "handler",
            "m::handler",
            DefVariant::FreeFunction,
            (100, 200),
        )];
        let mut r = mk_ref("handler", 10);
        r.receiver_hint = cgg_core::VALUE_REF_HINT.into();
        let mut facts = facts_with(defs, vec![r]);
        facts.inject_module_scope_def();
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(out.edges.len(), 1);
        assert_eq!(out.edges[0].via, Via::Reference);
        assert_eq!(
            out.edges[0].src,
            map[&(facts.file, cgg_core::MODULE_SCOPE_DEF_INDEX)]
        );
    }

    #[test]
    fn module_scope_injection_is_a_no_op_without_top_level_refs() {
        // Every reference sits inside a definition: no module scope is
        // minted, definition counts stay untouched.
        let defs = vec![mk_def("f", "m::f", DefVariant::FreeFunction, (0, 100))];
        let refs = vec![mk_ref("f", 20)];
        let mut facts = facts_with(defs, refs);
        facts.inject_module_scope_def();
        assert_eq!(facts.definitions.len(), 1);
        assert!(facts.module_scope.is_none());
    }

    #[test]
    fn module_scope_injection_is_idempotent() {
        let defs = vec![mk_def(
            "foo",
            "m::foo",
            DefVariant::FreeFunction,
            (100, 200),
        )];
        let refs = vec![mk_ref("foo", 10)];
        let mut facts = facts_with(defs, refs);
        facts.inject_module_scope_def();
        let first = facts.module_scope.clone();
        assert!(first.is_some());
        facts.inject_module_scope_def();
        assert_eq!(facts.module_scope, first);
        // Never one of the definitions.
        assert_eq!(facts.definitions.len(), 1);
    }

    #[test]
    fn nesting_ignores_the_module_scope() {
        // A top-level definition keeps parent None even with the module
        // scope injected: no parent through the synthetic record.
        let defs = vec![mk_def("f", "m::f", DefVariant::FreeFunction, (100, 200))];
        let refs = vec![mk_ref("g", 10)];
        let mut facts = facts_with(defs, refs);
        facts.inject_module_scope_def();
        let nesting = Nesting::build(&facts.definitions);
        assert_eq!(nesting.parent[0], None);
        // References inside `f` still resolve to `f`, not the module.
        facts.references[0].site_byte = 150;
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        // `g` names nothing in the file, but the ref sits inside `f`
        // now, so it files as an in-file unresolved with a caller —
        // never as NoEnclosingCallable.
        assert!(
            out.unresolved
                .iter()
                .all(|u| u.reason != UnresolvedReason::NoEnclosingCallable)
        );
    }

    /// A value ref (`VALUE_REF_HINT`) that uniquely names a same-file
    /// *closure* must not become a `Via::Reference` edge — only a free
    /// function or method is a real target. Mirrors
    /// `cross_file::tests::value_ref_to_a_closure_emits_no_edge`.
    #[test]
    fn value_ref_to_a_same_file_closure_emits_no_edge() {
        let defs = vec![
            mk_def("caller", "m::caller", DefVariant::FreeFunction, (0, 100)),
            mk_def(
                "on_click",
                "m::on_click",
                DefVariant::NamedClosure,
                (100, 200),
            ),
        ];
        let refs = vec![RefRecord {
            name: "on_click".into(),
            receiver_hint: cgg_core::VALUE_REF_HINT.into(),
            site_line: 1,
            site_byte: 50,
            ..Default::default()
        }];
        let facts = facts_with(defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        assert_eq!(
            out.edges.len(),
            0,
            "a value ref uniquely naming a closure must not become an edge"
        );
        assert_eq!(
            out.unresolved.len(),
            0,
            "value refs must never reach the unresolved bucket"
        );
    }

    /// `std::to_string(i)` must not bind to a declaration the grammar
    /// mis-split under a macro into the qualified name `std::string
    /// to_string`; a real `namespace std { void swap(..) }` still binds.
    #[test]
    fn cpp_scope_qualified_call_needs_a_scope_path_target() {
        let defs = vec![
            mk_def("caller", "caller", DefVariant::FreeFunction, (0, 100)),
            mk_def(
                "to_string",
                "std::string to_string",
                DefVariant::FreeFunction,
                (100, 200),
            ),
            mk_def("swap", "std::swap", DefVariant::FreeFunction, (200, 300)),
        ];
        let call = |name: &str| RefRecord {
            name: name.into(),
            receiver_hint: "std".into(),
            site_line: 1,
            site_byte: 50,
            path_receiver: true,
            ..Default::default()
        };
        let facts = facts_with_lang("cpp", defs, vec![call("to_string"), call("swap")]);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let dsts: Vec<_> = out.edges.iter().map(|e| e.dst).collect();
        assert_eq!(
            dsts,
            vec![map[&(FileId::new(0), 2)]],
            "only std::swap binds"
        );
    }

    /// The mis-split shape with the scope in front of the return type
    /// (`ns::RetType name`) still binds a call qualified by that scope; a
    /// member of a class inside the scope does not, a constructor does.
    #[test]
    fn cpp_scope_qualified_call_reads_the_real_scope() {
        let mut part = mk_def(
            "partition",
            "pd::chunks partition",
            DefVariant::FreeFunction,
            (100, 200),
        );
        part.signature_hint = "EXPORT chunks partition(long n)".into();
        let defs = vec![
            mk_def("caller", "caller", DefVariant::FreeFunction, (0, 100)),
            part,
            mk_def(
                "begin",
                "ranges::drop_view::begin",
                DefVariant::InherentMethod,
                (200, 300),
            ),
            mk_def(
                "Error",
                "dap::Error::Error",
                DefVariant::Constructor,
                (300, 400),
            ),
            mk_def(
                "table",
                "std::ctype<char>::table",
                DefVariant::StaticMethod,
                (400, 500),
            ),
        ];
        let call = |name: &str, recv: &str, byte: u32| RefRecord {
            name: name.into(),
            receiver_hint: recv.into(),
            site_line: 1,
            site_byte: byte,
            path_receiver: true,
            ..Default::default()
        };
        let refs = vec![
            call("partition", "pd", 10),
            call("begin", "ranges", 20),
            call("Error", "dap", 30),
            call("table", "ctype<char>", 40),
        ];
        let facts = facts_with_lang("cpp", defs, refs);
        let map = mk_map(&facts);
        let out = link_file(&facts, &map);
        let dsts: Vec<_> = out.edges.iter().map(|e| e.dst).collect();
        assert_eq!(
            dsts,
            vec![
                map[&(FileId::new(0), 1)],
                map[&(FileId::new(0), 3)],
                map[&(FileId::new(0), 4)]
            ],
            "pd::partition, the dap::Error constructor and ctype<char>::table \
             bind; ranges::begin does not"
        );
    }

    #[test]
    fn misparsed_scope_reads_the_scope_in_front_of_the_return_type() {
        let def = |qn: &str, name: &str, sig: &str| {
            let mut d = mk_def(name, qn, DefVariant::FreeFunction, (0, 1));
            d.signature_hint = sig.into();
            d
        };
        let cases = [
            (
                "std::string to_string",
                "to_string",
                "TPL std::string to_string(const J& j)",
                Some(""),
            ),
            (
                "__libdispatch::__chunk_partitions __partition_chunks",
                "__partition_chunks",
                "EXPORT __chunk_partitions __partition_chunks(long n) noexcept",
                Some("__libdispatch"),
            ),
            (
                "cpp::enable_if_t<is_big_int_v<T>, int>\ncountr_zero",
                "countr_zero",
                "LIBC_INLINE constexpr cpp::enable_if_t<is_big_int_v<T>, int> countr_zero(T v)",
                Some(""),
            ),
            (
                "__merge::merge_result<A,\n B> __merge_impl",
                "__merge_impl",
                "inline merge_result<A, B> __merge_impl(I f)",
                Some("__merge"),
            ),
            ("ns::f", "f", "void f()", None),
        ];
        for (qn, name, sig, want) in cases {
            assert_eq!(misparsed_scope(&def(qn, name, sig)), want, "{qn}");
        }
    }

    /// Micro-benchmark the per-reference enclosing-definition lookup:
    /// the linear scan the index replaced against the index itself, on
    /// a callback-dense synthetic file. Ignored by default; run with
    /// `cargo test -p cgg-resolve --release enclosing_lookup -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn enclosing_lookup_linear_vs_index_micro() {
        // 60 functions, each with 50 nested callback definitions, plus
        // references scattered through them and outside every one.
        let mut defs = Vec::new();
        let mut queries = Vec::new();
        let mut byte = 100u32;
        for o in 0..60u32 {
            let outer_start = byte;
            byte += 10;
            defs.push(mk_def(
                &format!("outer{o}"),
                &format!("outer{o}"),
                DefVariant::FreeFunction,
                (outer_start, outer_start + 4000),
            ));
            for c in 0..50u32 {
                let s = byte;
                byte += 8;
                defs.push(mk_def(
                    &format!("cb{o}_{c}"),
                    &format!("outer{o}::cb{o}_{c}"),
                    DefVariant::NamedClosure,
                    (s, s + 5),
                ));
                queries.push(s + 2);
                queries.push(s); // first byte
                queries.push(s + 4); // last byte
            }
            queries.push(outer_start);
            byte = outer_start + 4000;
        }
        queries.push(0); // before everything
        queries.push(byte + 1000); // after everything

        let linear = |b: u32| -> Option<usize> {
            let mut best: Option<(usize, u32)> = None;
            for (i, d) in defs.iter().enumerate() {
                if d.start_byte <= b && b < d.end_byte {
                    let span = d.end_byte - d.start_byte;
                    match best {
                        None => best = Some((i, span)),
                        Some((_, bspan)) if span < bspan => best = Some((i, span)),
                        _ => {}
                    }
                }
            }
            best.map(|(i, _)| i)
        };
        let index = SpanIndex::build(&defs);
        for &b in &queries {
            assert_eq!(linear(b), index.enclosing(&defs, b), "query {b}");
        }

        let reps = 20;
        let t = std::time::Instant::now();
        let mut hits = 0usize;
        for _ in 0..reps {
            for &b in &queries {
                hits += usize::from(index.enclosing(&defs, b).is_some());
            }
        }
        let idx_ns = t.elapsed().as_nanos() as f64 / (reps * queries.len()) as f64;
        let t = std::time::Instant::now();
        let mut lhits = 0usize;
        for _ in 0..reps {
            for &b in &queries {
                lhits += usize::from(linear(b).is_some());
            }
        }
        let lin_ns = t.elapsed().as_nanos() as f64 / (reps * queries.len()) as f64;
        assert_eq!(hits, lhits);
        println!(
            "defs={} queries={} linear={:.1}ns/query index={:.1}ns/query speedup={:.1}x",
            defs.len(),
            queries.len(),
            lin_ns,
            idx_ns,
            lin_ns / idx_ns
        );
    }

    /// The index reproduces the linear scan's smallest-span rule on
    /// partially overlapping spans too (a later start is not the
    /// innermost then), including the lower-index tie-break.
    #[test]
    fn span_index_matches_linear_on_overlapping_spans() {
        let defs = vec![
            mk_def("a", "a", DefVariant::FreeFunction, (10, 100)),
            mk_def("b", "b", DefVariant::FreeFunction, (20, 60)),
            mk_def("c", "c", DefVariant::FreeFunction, (30, 80)),
            mk_def("d", "d", DefVariant::FreeFunction, (40, 90)),
            mk_def("e", "e", DefVariant::FreeFunction, (41, 91)),
        ];
        let linear = |b: u32| -> Option<usize> {
            let mut best: Option<(usize, u32)> = None;
            for (i, d) in defs.iter().enumerate() {
                if d.start_byte <= b && b < d.end_byte {
                    let span = d.end_byte - d.start_byte;
                    match best {
                        None => best = Some((i, span)),
                        Some((_, bs)) if span < bs => best = Some((i, span)),
                        _ => {}
                    }
                }
            }
            best.map(|(i, _)| i)
        };
        let index = SpanIndex::build(&defs);
        assert!(index.overlapping);
        for b in 0..120u32 {
            assert_eq!(linear(b), index.enclosing(&defs, b), "query {b}");
        }
        assert_eq!(index.enclosing(&defs, 40), Some(1));
        assert_eq!(index.enclosing(&defs, 41), Some(1));
        // Equal spans at an equal start: the lower index wins.
        let twins = vec![
            mk_def("x0", "x0", DefVariant::FreeFunction, (10, 20)),
            mk_def("x1", "x1", DefVariant::FreeFunction, (10, 20)),
        ];
        let twins_index = SpanIndex::build(&twins);
        assert_eq!(twins_index.enclosing(&twins, 15), Some(0));
    }
}
