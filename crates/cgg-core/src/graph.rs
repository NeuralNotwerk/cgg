//! Internal graph representation.
//!
//! The `Graph` is the single source of truth for every formatter and
//! every query operation. All entities are owned; all edges are
//! augmented with a `confidence`, a `via` classification, and the
//! `resolver` that produced them.

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

use crate::audit::{AuditFileRecord, AuditUnresolvedCall, RunMetrics};
use crate::ids::{CallableId, FileId, ResolverId};

/// Kind of a callable node. Matches the "purely callables" scope from
/// the plan: anything you'd put executable code inside.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallableKind {
    /// A free function (`fn foo()`, `def foo():`, `function foo()`).
    #[default]
    Function,
    /// A method bound to a type (`impl T { fn m() }`, `class C { m() {} }`).
    Method,
    /// A constructor (`class C { constructor(...) {} }`, C# `.ctor`).
    Constructor,
    /// A destructor / finalizer (`~C()`, C# `~Foo()`).
    Destructor,
    /// A named closure / lambda bound to an identifier.
    Closure,
    /// A callable property (e.g. JavaScript getter/setter, Python
    /// `@property` with a callable value, Go interface method defaults).
    Property,
    /// Not a callable at all: a node minted by the rollup pass standing
    /// for a whole group of them. Carries a [`RollupMeta`].
    ///
    /// A variant rather than borrowing `Function`, because a consumer
    /// filtering `kind == "method"` must not be handed a directory. It
    /// can only appear in a graph the caller explicitly asked to roll
    /// up, so it cannot surprise anyone who did not opt in.
    Group,
}

/// Confidence that an edge is real.
///
/// * `High` — scope-resolved by a real resolver.
/// * `Medium` — name matches exactly one in-scope candidate, but scope
///   rules didn't fully disambiguate (e.g. macros-in-path, unresolved
///   import).
/// * `Low` — multiple candidates, or dynamic dispatch to a virtual
///   family.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

/// Why an edge below `high` is not certain, when the resolver that made
/// it knows (CodeQL's JavaScript call graph grades its targets the same
/// way). `None` on a `high` edge, on a hand-off whose [`Via`] already
/// says how it was inferred (dispatch, framework entry, reference,
/// descriptor, interface fan-out), and from the resolvers that record no
/// cause.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Uncertainty {
    /// The receiver's type was inferred rather than declared (a factory's
    /// return, a field written once, a C++ receiver as written).
    GuessedType,
    /// One of several callables the call could reach by its name.
    Candidates,
    /// One of an overload set the call's argument count does not narrow.
    Overloads,
    /// One of a function's `#if` alternatives; which one is compiled is a
    /// matter of configuration.
    Preprocessor,
    /// Bound by its name alone: no import, include or receiver ties the
    /// call to the callable's file.
    NameOnly,
    /// Through an include several files could satisfy (a path suffix they
    /// share, or include roots equally near).
    SharedInclude,
    /// A function nested in another, or a C++ class member, called from
    /// outside it.
    OutOfScope,
    /// The call site is in code that never runs (after a `return`, a
    /// `raise` or a `panic!` in the same block).
    Unreachable,
    /// A cause this build does not know: written by a newer cgg. Kept so
    /// an older reader (`--from-graph`, `cgg::Graph`, `cgg-taint-trace`)
    /// still loads the document instead of refusing it. Never produced
    /// by the resolvers.
    #[serde(other)]
    Unknown,
}

impl Uncertainty {
    /// The name the JSON document and the Python and Node modules use.
    pub fn as_str(self) -> &'static str {
        match self {
            Uncertainty::GuessedType => "guessed-type",
            Uncertainty::Candidates => "candidates",
            Uncertainty::Overloads => "overloads",
            Uncertainty::Preprocessor => "preprocessor",
            Uncertainty::NameOnly => "name-only",
            Uncertainty::SharedInclude => "shared-include",
            Uncertainty::OutOfScope => "out-of-scope",
            Uncertainty::Unreachable => "unreachable",
            Uncertainty::Unknown => "unknown",
        }
    }
}

/// Classification of how a call got into the graph.
#[derive(Clone, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "family")]
pub enum Via {
    /// An ordinary, resolved call within one language.
    Direct,
    /// An ambiguous dispatch collapsed to a family (dynamic dispatch,
    /// virtual call, duck typing). Issue 3's interface/trait-dispatch
    /// fan-out edges (declaration → each implementation) use this and
    /// are gated behind `--dynamic-dispatch`.
    Dynamic,
    /// A function referenced as a value (passed by name to a registrar /
    /// callback slot) rather than called (Issue 4). Gated behind
    /// `--reference-edges`.
    Reference,
    /// An attribute *read* that runs code: `x.shape` on a receiver whose
    /// declared type (or a base of it) carries a matching `@property`
    /// getter. Reading a property executes the getter's body, so the
    /// edge is as real as a call's — Python just spells it without
    /// parentheses. Gated behind `--property-edges`; a read that
    /// resolves to no unique property is dropped, not guessed.
    Property,
    /// An edge to a synthesized leaf "exit node" standing in for a call
    /// into third-party code, surfaced by `--include-external`.
    External,
    /// An edge to a synthesized leaf "exit node" standing in for a call
    /// into the language standard library, surfaced by `--include-stdlib`.
    Stdlib,
    /// A cross-language edge produced by the FFI linker. The payload
    /// names the family (`"c-abi"`, `"pyo3"`, `"jni"`, `"napi"`,
    /// `"wasm-bindgen"`, `"cbindgen"`, `"uniffi"`).
    Ffi(String),
    /// An edge from an interface *descriptor* to the code implementing
    /// it: a `.proto` rpc to the Go/Java method that serves it, a
    /// GraphQL field to its resolver. The payload names the family
    /// (`"grpc"`, `"graphql"`).
    ///
    /// The mirror of [`Via::Ffi`] one level up: FFI links two
    /// implementations across a language boundary, this links a
    /// *declaration* to an implementation across one. Both describe a
    /// call that is real and that no single language's parser can see.
    Descriptor(String),
    /// A hand-off a framework makes with no call expression in the
    /// source, read from configuration and conventions: a Spring
    /// controller's returned view name to the JSP it renders, a `throw`
    /// to the `@ExceptionHandler` or error page that receives it. The
    /// payload names it (`"spring-view"`, `"spring-error"`). Always `low`.
    Dispatch(String),
    /// An edge from a synthesized `<framework-entry>` node into the
    /// handler a framework invokes. The payload names the framework
    /// (`"flask"`, `"spring"`, `"gin"`).
    ///
    /// The mirror image of `External`/`Stdlib`: those are sinks for a
    /// call cgg *saw* and could not resolve, this is a source for a
    /// caller that appears nowhere in the source at all. It is therefore
    /// an inference rather than an observation — see
    /// [`crate::frameworks::FRAMEWORK_ENTRY_DISCLAIMER`].
    FrameworkEntry(String),
}

/// What a rolled-up group node stands for.
///
/// Present only on nodes minted by the `--rollup` / `--rollup-by` pass,
/// which replaces a set of callables with one node per group. A typed
/// field rather than a naming convention the formatters sniff for: the
/// qualified name of a group is its group key, which is also a perfectly
/// ordinary module path, so nothing about the string distinguishes it.
///
/// Every count here describes the members that were *folded in*, not the
/// graph the group node lives in — `members` is how many callables
/// collapsed, and `internal_calls` is how many edges between them were
/// dropped because they became self-loops.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct RollupMeta {
    /// The level this group was cut at (`"file"`, `"module"`, `"dir:2"`).
    pub level: String,
    /// Callables folded into this node. Always >= 1.
    pub members: u32,
    /// Distinct source files those members came from.
    pub files: u32,
    /// Languages present among the members, sorted and deduplicated.
    /// One entry is the common case; more means the group spans a
    /// language boundary.
    pub languages: Vec<String>,
    /// Edges between two members of this same group, dropped rather than
    /// drawn as a self-loop. Kept as a count because "this module calls
    /// itself 300 times" is real information that an arrow pointing at
    /// its own box does not convey.
    pub internal_calls: u32,
    /// Members carrying an `unreferenced` finding. The group is marked
    /// `unreferenced` only when this equals `members` — see the note on
    /// [`CallableNode::unreferenced`].
    pub unreferenced_members: u32,
    /// Members the diff deleted ([`CallableNode::deleted`]). The group is
    /// `deleted` only when this equals `members`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub deleted_members: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// The first line and byte of a declaration's leading decorators,
/// attributes or annotations. See [`CallableNode::decl_start`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclStart {
    pub line: u32,
    pub byte: u32,
}

/// A callable node in the graph.
///
/// `Default` is derived so construction sites can use
/// `..Default::default()` and stay source-compatible as optional
/// fields are added. The derived `id`/`file` are placeholder zeros —
/// every real construction site sets them explicitly.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CallableNode {
    pub id: CallableId,
    pub qualified_name: String,
    pub simple_name: String,
    pub kind: CallableKind,
    pub language: String,
    pub file: FileId,

    /// Inclusive, 1-based line numbers for human display.
    pub start_line: u32,
    pub end_line: u32,

    /// Byte range in the source file (half-open, `[start, end)`).
    pub start_byte: u32,
    pub end_byte: u32,

    /// Where the declaration starts, when decorators, attributes or
    /// annotations written before it sit outside `start_*` (Python and
    /// TS/JS decorators, Rust outer attributes, C++ member macros such as
    /// `UFUNCTION()`). `None` when there are none or the span already
    /// holds them (Java, C#, Kotlin, PHP, Apex): the declaration starts at
    /// `start_*`, which [`Self::decl_start_line`] / [`Self::decl_start_byte`]
    /// then return. Boxed, and absent from `-t json` when `None`, so an
    /// undecorated callable costs one pointer and no output. `start_*`
    /// never moves: `--since`, stable ids and the graph invariants read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_start: Option<Box<DeclStart>>,

    /// Optional single-line signature preview (may be empty).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature_hint: String,

    /// Language-native visibility string (`"pub"`, `"public"`,
    /// `"internal"`, `""` for default).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub visibility: String,

    /// Attributes / decorators attached to the callable
    /// (`"#[get]"`, `"@app.route"`, `"@Override"`). Case-preserving.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attributes: Vec<String>,

    /// True for nodes not written literally in source: synthesized
    /// exit nodes for external/stdlib calls (`--include-external` /
    /// `--include-stdlib`) and derive/codegen-surfaced methods (Issue 8).
    /// Lets consumers filter the over-approximated surface.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub synthetic: bool,

    /// For a concrete trait/interface implementation method, the trait it
    /// implements (Issue 3). `Some("Storage")` for
    /// `<DiskStorage as Storage>::put`. Drives the dispatch fan-out index.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trait_impl_target: Option<String>,

    /// Normalized visibility, mirrored from `DefRecord::vis`.
    #[serde(default, skip_serializing_if = "crate::facts::Vis::is_unknown")]
    pub vis: crate::facts::Vis,

    /// Test role, mirrored from `DefRecord::test_role`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_role: Option<crate::facts::TestRole>,

    /// Set by `--dead-code` when nothing in the analyzed source appears
    /// to reference this callable; the value is the confidence of that
    /// finding.
    ///
    /// Lives on the node so that every formatter can render it without
    /// a second output path — "unreferenced" is a property of a node in
    /// the graph, not a separate document. `None` when the analysis did
    /// not run, so the default graph is byte-identical.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreferenced: Option<Confidence>,

    /// Set on a node minted by the rollup pass, describing the group it
    /// stands for. `None` — and therefore absent from JSON — on every
    /// node of an ordinary run, so the default graph is byte-identical.
    ///
    /// **Boxed on purpose.** [`RollupMeta`] is 64 bytes, and inline it
    /// grew `CallableNode` from 208 to 272 — a 31% widening of the
    /// hottest struct in the pipeline, paid by every callable of every
    /// run to carry a field that is `None` in almost all of them. A
    /// paired A/B over the benchmark corpus put the cost at about +2.9%
    /// wall clock. The box is 8 bytes, and the allocation it adds is
    /// paid only by group nodes, which are by construction few.
    /// `Box<T>` is serde-transparent, so the wire format is unchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rollup: Option<Box<RollupMeta>>,

    /// Set on a synthesized `<framework-entry>` node, naming the trust
    /// boundary control crosses there.
    ///
    /// A field rather than a name prefix the formatters sniff for: the
    /// qualified name carries the kind too, but a formatter deciding how
    /// to label a node should be reading a typed value, not parsing a
    /// string it also emits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framework_entry: Option<crate::frameworks::TrustKind>,

    /// What a `synthetic` node is, set by [`Graph::settle_synthetic_kinds`]
    /// once the graph is built. `synthetic` alone says only "cgg minted
    /// this node"; this says whether the node is code in the tree
    /// ([`SyntheticKind::is_source`]: a closure, a generated member, a
    /// module or top-level scope, with a real file and span) or stands for
    /// something outside it (an entry, an exit leaf or a rollup group,
    /// whose span is `0`). `None` on every node that is not synthetic.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub synthetic_kind: Option<SyntheticKind>,

    /// The callable exists in the base revision of `--since` and no longer
    /// in the analyzed tree. Its span is the base revision's, and `file` is
    /// the record of the path it stood in there. Only a `--since` run adds
    /// such nodes (`--no-deleted` leaves them out); on a rolled-up graph,
    /// a group whose every member is deleted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub deleted: bool,
}

/// The two sorts of node `synthetic` marks, told apart
/// ([`CallableNode::synthetic_kind`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyntheticKind {
    /// A closure handed to a registrar or test block, minted with a
    /// position name (`handler_at_<line>`). Real code, real span.
    Closure,
    /// A member a compiler or code generator writes (`derive:` tags:
    /// Lombok, records, data classes). Stands at its declaring source;
    /// its span may be empty.
    Generated,
    /// The per-file `<module>` caller of `--module-scope-calls`.
    Module,
    /// The per-file `<toplevel>::<path>` caller of the externals graph.
    Toplevel,
    /// A `<framework-entry>` node: the outside world calling in.
    Entry,
    /// An exit leaf: an external, stdlib, system or native callee
    /// (`--include-external`, `--include-stdlib`, `--externals`).
    Exit,
    /// A group of nodes folded by `--rollup`.
    Rollup,
}

impl SyntheticKind {
    /// The name the JSON document and the Python and Node modules use.
    pub fn as_str(self) -> &'static str {
        match self {
            SyntheticKind::Closure => "closure",
            SyntheticKind::Generated => "generated",
            SyntheticKind::Module => "module",
            SyntheticKind::Toplevel => "toplevel",
            SyntheticKind::Entry => "entry",
            SyntheticKind::Exit => "exit",
            SyntheticKind::Rollup => "rollup",
        }
    }

    /// Whether a node of this kind is code in the analysed tree, with a
    /// real file, rather than a stand-in for something outside it. Only a
    /// closure's span is its own: a generated member's may be empty, and
    /// the module and top-level scopes' are empty by design.
    pub fn is_source(self) -> bool {
        matches!(
            self,
            SyntheticKind::Closure
                | SyntheticKind::Generated
                | SyntheticKind::Module
                | SyntheticKind::Toplevel
        )
    }
}

/// `parse_status` of the stand-in file record that sentinel nodes
/// (`<external>`, `<stdlib>`, `<framework-entry>` …) belong to.
pub const SENTINEL_PARSE_STATUS: &str = "synthetic";

/// `parse_status` of the record of a file that stood in the base revision
/// of `--since` and is gone from the analyzed tree; [`CallableNode::deleted`]
/// callables belong to it.
pub const DELETED_PARSE_STATUS: &str = "deleted";

/// Attribute on the externals graph's per-file `<toplevel>::<path>` caller.
pub const TOPLEVEL_ATTR: &str = "toplevel";

/// A directed call edge.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CallEdge {
    pub src: CallableId,
    pub dst: CallableId,
    /// 1-based line of the call site inside `src`. `0` on an aggregate
    /// edge, which has no single call site — see [`CallEdge::weight`].
    pub site_line: u32,
    /// Byte offset of the call site inside the source of `src`'s file.
    /// `0` on an aggregate edge.
    pub site_byte: u32,
    pub confidence: Confidence,
    pub via: Via,
    pub resolver: ResolverId,

    /// How many underlying call sites this one edge stands for.
    ///
    /// Always `1` in an ordinary graph — the documented contract is one
    /// edge per call site, which is what makes JSON and GraphML faithful
    /// to call frequency while mermaid and dot collapse and label the
    /// multiplicity. The rollup pass is the only thing that raises it:
    /// folding N callables into one group node turns many call sites
    /// into one group-to-group edge, and the count is the part of the
    /// original graph that would otherwise be lost.
    ///
    /// Skipped in JSON when it is `1`, so an ordinary graph serialises
    /// byte-for-byte as it did before this field existed.
    #[serde(default = "unit_weight", skip_serializing_if = "is_unit_weight")]
    pub weight: u32,

    /// Why the edge is below `high`, when its resolver knows. Absent from
    /// JSON when `None`, so a graph with none serializes as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertain: Option<Uncertainty>,

    /// The call was made in the base revision of `--since`, by or to a
    /// callable that is gone from the analyzed tree
    /// ([`CallableNode::deleted`]). The site is the base revision's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub removed: bool,
}

/// The weight of an edge that stands for exactly one call site.
fn unit_weight() -> u32 {
    1
}

fn is_unit_weight(w: &u32) -> bool {
    *w == 1
}

impl Default for CallEdge {
    /// `weight` defaults to `1`, not to `u32::default()`.
    ///
    /// Every other field is a placeholder that real construction sites
    /// overwrite; this one is a meaningful default, and zero would mean
    /// "an edge standing for no calls at all".
    fn default() -> Self {
        Self {
            src: CallableId::default(),
            dst: CallableId::default(),
            site_line: 0,
            site_byte: 0,
            confidence: Confidence::Low,
            via: Via::Direct,
            resolver: ResolverId::new(""),
            weight: 1,
            uncertain: None,
            removed: false,
        }
    }
}

/// Provenance record for a file that entered the analysis.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct FileRecord {
    pub id: FileId,
    pub path: PathBuf,
    pub language: String,
    pub detected_via: String,
    pub blake3: String,
    pub size_bytes: u64,
    pub lines: u32,
    pub parse_ms: f64,
    pub parse_status: String,
    /// Set when the file is test code, with the rule that decided it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_role: Option<crate::testfile::TestFileReason>,
    /// [`crate::facts::FileFacts::tree_path`]: in memory only, for the
    /// resolvers that match path text; never serialized.
    #[serde(skip)]
    pub tree_path: String,
    /// [`crate::facts::FileFacts::root_path`]: in memory only, for the
    /// resolvers that read a file's role off its directories.
    #[serde(skip)]
    pub root_path: String,
}

impl FileRecord {
    /// [`Self::tree_path`], or the path as walked where none was set.
    pub fn path_in_tree(&self) -> std::borrow::Cow<'_, str> {
        if self.tree_path.is_empty() {
            self.path.to_string_lossy()
        } else {
            std::borrow::Cow::Borrowed(&self.tree_path)
        }
    }

    /// [`Self::root_path`], or the path as walked where none was set.
    pub fn path_below_root(&self) -> std::borrow::Cow<'_, str> {
        if self.root_path.is_empty() {
            self.path.to_string_lossy()
        } else {
            std::borrow::Cow::Borrowed(&self.root_path)
        }
    }
}

/// The complete in-memory representation.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Graph {
    pub callables: IndexMap<CallableId, CallableNode>,
    pub files: IndexMap<FileId, FileRecord>,
    pub edges: Vec<CallEdge>,
    pub unresolved: Vec<AuditUnresolvedCall>,
    /// Deprecated: always empty, kept so documents and readers that name
    /// the field still parse. The analysis pipeline never fills it.
    ///
    /// The per-file records (callables, unresolved, stdlib and external
    /// call sites, FFI hits) are the audit log's `file_analyzed` events
    /// ([`crate::audit::AuditEvent::FileAnalyzed`]): the sidecar a run
    /// writes beside `-o` (or to `--metrics FILE`), and
    /// `RunOutcome::events` for a library caller. They are not copied
    /// here because that would duplicate them into every `-t json`
    /// document. Per-file test roles are on [`Self::files`].
    pub file_audits: Vec<AuditFileRecord>,
    pub metrics: RunMetrics,
}

impl CallableNode {
    /// First line of the declaration, counting leading decorators,
    /// attributes and annotations: `start_line` when there are none.
    pub fn decl_start_line(&self) -> u32 {
        self.decl_start.as_ref().map_or(self.start_line, |d| d.line)
    }

    /// First byte of the declaration, as [`Self::decl_start_line`].
    pub fn decl_start_byte(&self) -> u32 {
        self.decl_start.as_ref().map_or(self.start_byte, |d| d.byte)
    }
}

impl Graph {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a callable, returning its id. Panics if the node's `id`
    /// collides with an existing entry.
    pub fn add_callable(&mut self, node: CallableNode) -> CallableId {
        let id = node.id;
        let prev = self.callables.insert(id, node);
        assert!(prev.is_none(), "duplicate callable id {id}");
        id
    }

    /// Set [`CallableNode::synthetic_kind`] on every synthetic node that
    /// has none yet, read from what minted it. Idempotent; run once the
    /// graph's nodes are all in place.
    pub fn settle_synthetic_kinds(&mut self) {
        let sentinel_files: std::collections::HashSet<FileId> = self
            .files
            .values()
            .filter(|f| f.parse_status == SENTINEL_PARSE_STATUS)
            .map(|f| f.id)
            .collect();
        for c in self.callables.values_mut() {
            if !c.synthetic || c.synthetic_kind.is_some() {
                continue;
            }
            let has = |a: &str| c.attributes.iter().any(|x| x == a);
            c.synthetic_kind = Some(if c.rollup.is_some() {
                SyntheticKind::Rollup
            } else if c.framework_entry.is_some() {
                SyntheticKind::Entry
            } else if has(crate::facts::MODULE_SCOPE_ATTR) {
                SyntheticKind::Module
            } else if has(TOPLEVEL_ATTR) {
                SyntheticKind::Toplevel
            } else if c.attributes.iter().any(|a| a.starts_with("derive:")) {
                SyntheticKind::Generated
            } else if c.kind == CallableKind::Closure && has("synthetic") {
                SyntheticKind::Closure
            } else if sentinel_files.contains(&c.file)
                || c.qualified_name.starts_with('<')
            {
                SyntheticKind::Exit
            } else {
                SyntheticKind::Generated
            });
        }
    }

    /// Insert a file record, returning its id. Panics on duplicate id.
    pub fn add_file(&mut self, rec: FileRecord) -> FileId {
        let id = rec.id;
        let prev = self.files.insert(id, rec);
        assert!(prev.is_none(), "duplicate file id {id}");
        id
    }

    /// Drop what only the base revision of `--since` held: deleted
    /// callables, removed calls, and the records of deleted files. What is
    /// left is a graph of the analyzed tree alone.
    pub fn drop_deleted(&mut self) {
        self.edges.retain(|e| !e.removed);
        self.callables.retain(|_, c| !c.deleted);
        self.files
            .retain(|_, f| f.parse_status != DELETED_PARSE_STATUS);
    }

    /// Append an edge. No dedup — the caller is responsible for
    /// ensuring they are not emitting the same edge twice.
    pub fn add_edge(&mut self, edge: CallEdge) {
        self.edges.push(edge);
    }

    /// Count of nodes and edges for quick metrics.
    pub fn size(&self) -> (usize, usize) {
        (self.callables.len(), self.edges.len())
    }

    /// Every structural invariant this graph breaks, one message each;
    /// empty for a well-formed graph.
    ///
    /// The pipeline checks these on every graph it builds in a debug
    /// build, which is what makes every test fixture a consistency test
    /// (after CodeQL's `DataFlowImplConsistency`). The checks hold for any
    /// graph cgg emits, filtered or rolled up:
    ///
    /// - map keys equal the ids they index, and every callable's file is
    ///   a file record;
    /// - spans are ordered (`start <= end`, lines and bytes);
    /// - both ends of every edge are callables;
    /// - an edge with a call site lies inside its caller, when the caller
    ///   has a span of its own: a definition or a minted closure. The
    ///   callers of last resort (`<module>`, `<toplevel>`) contain no
    ///   sites by design, and entry, exit, rollup and generated nodes
    ///   have no span to hold one;
    /// - a `FrameworkEntry` edge starts at an entry node, and an
    ///   `External` / `Stdlib` edge ends at a synthetic node;
    /// - a `high` edge records no cause of uncertainty.
    pub fn invariant_violations(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (key, f) in &self.files {
            if *key != f.id {
                out.push(format!("file {} is keyed as {key}", f.id));
            }
        }
        for (key, c) in &self.callables {
            let name = &c.qualified_name;
            if *key != c.id {
                out.push(format!("callable {name} ({}) is keyed as {key}", c.id));
            }
            if !self.files.contains_key(&c.file) {
                out.push(format!("callable {name}: file {} has no record", c.file));
            }
            if c.start_line > c.end_line || c.start_byte > c.end_byte {
                out.push(format!(
                    "callable {name}: span is reversed (lines {}-{}, bytes {}-{})",
                    c.start_line, c.end_line, c.start_byte, c.end_byte
                ));
            }
            // The declaration's leading decorators come before its span.
            if let Some(d) = &c.decl_start
                && (d.line > c.start_line || d.byte >= c.start_byte)
            {
                out.push(format!(
                    "callable {name}: declaration start (line {}, byte {}) is \
                     not before its span start (line {}, byte {})",
                    d.line, d.byte, c.start_line, c.start_byte
                ));
            }
        }
        for (i, e) in self.edges.iter().enumerate() {
            let (Some(src), Some(dst)) =
                (self.callables.get(&e.src), self.callables.get(&e.dst))
            else {
                out.push(format!(
                    "edge {i} ({} -> {}): an end is not a callable",
                    e.src, e.dst
                ));
                continue;
            };
            let arrow =
                || format!("edge {} -> {}", src.qualified_name, dst.qualified_name);
            let caller_has_span = src.rollup.is_none()
                && match src.synthetic_kind {
                    None => !src.synthetic,
                    Some(kind) => kind == SyntheticKind::Closure,
                };
            // A removed call's site is the base revision's, which a caller
            // that still exists has since moved from.
            if caller_has_span && !e.removed && e.site_byte > 0 {
                if e.site_byte < src.start_byte || e.site_byte >= src.end_byte {
                    out.push(format!(
                        "{}: site byte {} is outside the caller's bytes {}-{}",
                        arrow(),
                        e.site_byte,
                        src.start_byte,
                        src.end_byte
                    ));
                }
                if e.site_line > 0
                    && (e.site_line < src.start_line || e.site_line > src.end_line)
                {
                    out.push(format!(
                        "{}: site line {} is outside the caller's lines {}-{}",
                        arrow(),
                        e.site_line,
                        src.start_line,
                        src.end_line
                    ));
                }
            }
            match &e.via {
                Via::FrameworkEntry(_) if src.framework_entry.is_none() => {
                    out.push(format!(
                        "{}: entry edge from a node that is no entry",
                        arrow()
                    ));
                }
                Via::External | Via::Stdlib if !dst.synthetic => {
                    out.push(format!(
                        "{}: exit edge into a node that is no exit",
                        arrow()
                    ));
                }
                _ => {}
            }
            if e.confidence == Confidence::High
                && let Some(cause) = e.uncertain
            {
                out.push(format!(
                    "{}: high, yet uncertain ({})",
                    arrow(),
                    cause.as_str()
                ));
            }
        }
        out
    }
}

// Test fixtures spell every field, so the spread is redundant here —
// but it keeps them identical in shape to the production construction
// sites, which is what makes a new field a one-line change.
#[allow(clippy::needless_update)]
#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn mk_callable(id: u32, name: &str, file: FileId) -> CallableNode {
        CallableNode {
            id: CallableId::new(id),
            qualified_name: name.into(),
            simple_name: name.rsplit("::").next().unwrap_or(name).into(),
            kind: CallableKind::Function,
            language: "rust".into(),
            file,
            start_line: 1,
            end_line: 3,
            start_byte: 0,
            end_byte: 32,
            signature_hint: String::new(),
            visibility: String::new(),
            attributes: vec![],
            synthetic: false,
            trait_impl_target: None,
            ..Default::default()
        }
    }

    fn mk_file(id: u32, path: &str) -> FileRecord {
        FileRecord {
            id: FileId::new(id),
            path: PathBuf::from(path),
            language: "rust".into(),
            detected_via: "extension:.rs".into(),
            blake3: "0".repeat(64),
            size_bytes: 10,
            lines: 3,
            parse_ms: 0.1,
            parse_status: "ok".into(),
            test_role: None,
            ..Default::default()
        }
    }

    #[test]
    fn insert_and_count() {
        let mut g = Graph::new();
        let fid = g.add_file(mk_file(0, "a.rs"));
        let a = g.add_callable(mk_callable(0, "crate::a", fid));
        let b = g.add_callable(mk_callable(1, "crate::b", fid));
        g.add_edge(CallEdge {
            src: a,
            dst: b,
            site_line: 2,
            site_byte: 16,
            confidence: Confidence::High,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: None,
            removed: false,
        });
        assert_eq!(g.size(), (2, 1));
        assert_eq!(g.files.len(), 1);
    }

    #[test]
    fn invariant_violations_names_each_break_and_passes_a_clean_graph() {
        let mut g = Graph::new();
        let fid = g.add_file(mk_file(0, "a.rs"));
        let a = g.add_callable(mk_callable(0, "crate::a", fid));
        let b = g.add_callable(mk_callable(1, "crate::b", fid));
        let edge = |src: CallableId, dst: CallableId, via: Via| CallEdge {
            src,
            dst,
            site_line: 2,
            site_byte: 16,
            confidence: Confidence::High,
            via,
            resolver: ResolverId::new("t"),
            weight: 1,
            uncertain: None,
            removed: false,
        };
        g.add_edge(edge(a, b, Via::Direct));
        assert!(g.invariant_violations().is_empty());
        // A high edge carrying a cause is itself a violation.
        g.edges[0].uncertain = Some(Uncertainty::Candidates);
        assert!(g.invariant_violations()[0].contains("high, yet uncertain"));
        g.edges[0].uncertain = None;

        // A callable keyed under an id that is not its own.
        g.files.insert(FileId::new(9), mk_file(0, "a.rs"));
        assert!(g.invariant_violations()[0].contains("is keyed as F9"));
        g.files.shift_remove(&FileId::new(9));

        // A callable whose file has no record.
        let orphan = g.callables.get_mut(&a).unwrap();
        orphan.file = FileId::new(7);
        assert!(g.invariant_violations()[0].contains("file F7 has no record"));
        g.callables.get_mut(&a).unwrap().file = fid;

        // A reversed line span and a reversed byte span.
        let n = g.callables.get_mut(&b).unwrap();
        n.start_line = 5;
        n.end_line = 4;
        assert!(g.invariant_violations()[0].contains("span is reversed"));
        let n = g.callables.get_mut(&b).unwrap();
        n.start_line = 1;
        n.end_line = 3;
        n.start_byte = 32;
        n.end_byte = 9;
        assert!(g.invariant_violations()[0].contains("span is reversed"));
        let n = g.callables.get_mut(&b).unwrap();
        n.start_byte = 0;
        n.end_byte = 32;

        // A declaration start after the span start.
        let n = g.callables.get_mut(&b).unwrap();
        n.decl_start = Some(Box::new(DeclStart { line: 2, byte: 0 }));
        assert!(g.invariant_violations()[0].contains("declaration start"));
        let n = g.callables.get_mut(&b).unwrap();
        n.decl_start = None;

        // An edge with an absent end.
        g.edges.push(edge(a, CallableId::new(99), Via::Direct));
        assert!(g.invariant_violations()[0].contains("an end is not a callable"));
        g.edges.pop();

        // A site byte at or past the caller's end, and a site line
        // outside it.
        g.edges[0].site_byte = 32;
        assert!(g.invariant_violations()[0].contains("site byte 32 is outside"));
        g.edges[0].site_byte = 16;
        g.edges[0].site_line = 4;
        assert!(g.invariant_violations()[0].contains("site line 4 is outside"));
        g.edges[0].site_line = 2;

        // An entry edge from a node that is no entry, and an exit edge
        // into a node that is no exit.
        g.edges[0].via = Via::FrameworkEntry("flask".into());
        assert!(g.invariant_violations()[0].contains("no entry"));
        g.edges[0].via = Via::External;
        assert!(g.invariant_violations()[0].contains("no exit"));
        g.edges[0].via = Via::Direct;

        // A module node's empty byte span sits past every site; a
        // generated node's span may be empty; a rollup group's is 0-0.
        // None of those is a containment failure.
        let mut module = mk_callable(2, "crate::<module>", fid);
        module.synthetic = true;
        module.synthetic_kind = Some(SyntheticKind::Module);
        module.start_byte = 100;
        module.end_byte = 100;
        module.start_line = 1;
        module.end_line = 9;
        let m = g.add_callable(module);
        g.add_edge(edge(m, b, Via::Direct));
        let mut generated = mk_callable(3, "crate::gen", fid);
        generated.synthetic = true;
        generated.synthetic_kind = Some(SyntheticKind::Generated);
        generated.start_byte = 10;
        generated.end_byte = 10;
        let generated_id = g.add_callable(generated);
        g.add_edge(edge(generated_id, b, Via::Direct));
        let mut rolled = mk_callable(4, "crate::group", fid);
        rolled.synthetic = true;
        rolled.synthetic_kind = Some(SyntheticKind::Rollup);
        rolled.start_byte = 0;
        rolled.end_byte = 0;
        rolled.rollup = Some(Box::new(RollupMeta {
            level: "module".into(),
            members: 2,
            files: 1,
            languages: vec!["rust".into()],
            internal_calls: 0,
            unreferenced_members: 0,
            deleted_members: 0,
        }));
        let r = g.add_callable(rolled);
        g.add_edge(edge(r, b, Via::Direct));
        assert_eq!(g.invariant_violations(), Vec::<String>::new());
    }

    #[test]
    fn every_variant_serialises_as_its_as_str_name() {
        for v in [
            Uncertainty::GuessedType,
            Uncertainty::Candidates,
            Uncertainty::Overloads,
            Uncertainty::Preprocessor,
            Uncertainty::NameOnly,
            Uncertainty::SharedInclude,
            Uncertainty::OutOfScope,
            Uncertainty::Unreachable,
            Uncertainty::Unknown,
        ] {
            assert_eq!(
                serde_json::to_value(v).unwrap(),
                serde_json::Value::String(v.as_str().into())
            );
        }
    }

    #[test]
    fn a_cause_from_a_newer_cgg_reads_as_unknown() {
        // A future cause must not make an older reader refuse the graph.
        let v: Uncertainty = serde_json::from_str("\"some-future-cause\"").unwrap();
        assert_eq!(v, Uncertainty::Unknown);
        let written = serde_json::to_string(&CallEdge {
            confidence: Confidence::Medium,
            uncertain: Some(Uncertainty::Candidates),
            ..Default::default()
        })
        .unwrap()
        .replace("\"candidates\"", "\"later\"");
        let e: CallEdge = serde_json::from_str(&written).unwrap();
        assert_eq!(e.uncertain, Some(Uncertainty::Unknown));
    }

    #[test]
    fn uncertain_round_trips_and_is_absent_on_a_high_edge() {
        let mut g = Graph::new();
        let fid = g.add_file(mk_file(0, "a.rs"));
        let a = g.add_callable(mk_callable(0, "crate::a", fid));
        let b = g.add_callable(mk_callable(1, "crate::b", fid));
        g.add_edge(CallEdge {
            src: a,
            dst: b,
            site_line: 2,
            site_byte: 16,
            confidence: Confidence::Medium,
            via: Via::Direct,
            resolver: ResolverId::new("intra-file"),
            weight: 1,
            uncertain: Some(Uncertainty::GuessedType),
            removed: false,
        });
        let s = serde_json::to_string(&g).unwrap();
        assert!(s.contains("\"uncertain\":\"guessed-type\""), "{s}");
        let g2: Graph = serde_json::from_str(&s).unwrap();
        assert_eq!(g2.edges[0].uncertain, Some(Uncertainty::GuessedType));

        g.edges[0].confidence = Confidence::High;
        g.edges[0].uncertain = None;
        let s = serde_json::to_string(&g).unwrap();
        assert!(!s.contains("uncertain"), "{s}");
        let g2: Graph = serde_json::from_str(&s).unwrap();
        assert_eq!(g2.edges[0].uncertain, None);
    }

    #[test]
    fn round_trip_json() {
        let mut g = Graph::new();
        let fid = g.add_file(mk_file(0, "a.rs"));
        g.add_callable(mk_callable(0, "crate::foo", fid));
        let s = serde_json::to_string(&g).unwrap();
        let g2: Graph = serde_json::from_str(&s).unwrap();
        assert_eq!(g.size(), g2.size());
    }
}
