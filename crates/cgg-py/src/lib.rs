//! Python bindings for cgg.
//!
//! A translation layer and nothing more: [`analyze`] turns keyword
//! arguments into [`cgg::RunOptions`], calls [`cgg::analyze`], and wraps
//! the result. No analysis logic here, so the Python API cannot drift from
//! the CLI — `tests/` has a parity test that proves it.
//!
//! The GIL is released for the analysis; [`Graph`] materializes Python
//! objects lazily and the renderers build none. Both measured in
//! `crates/cgg-py/README.md`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyTuple;
use pyo3::{create_exception, wrap_pyfunction};

use cgg_core::graph::{
    CallEdge, CallableKind, CallableNode, Confidence, FileRecord, Via,
};
use cgg_format::{NodeIds, OutputFormat};

// No `#[global_allocator]` here, unlike the CLI. mimalloc takes the thread
// that loads this library for the process's main thread and frees that
// thread's heap when it exits. The system may give a later thread the same
// id, and mimalloc then allocates from the freed heap and crashes the host.
// Any host may load a library from a thread that ends.

create_exception!(
    _cgg,
    CggError,
    pyo3::exceptions::PyException,
    "Raised when a cgg analysis fails."
);

/// `anyhow::Error` -> `CggError`, keeping the whole context chain.
///
/// `{:#}`, not `{}`: the outermost message is usually the least
/// informative part ("running dead-code analysis" over the real cause).
fn to_py_err(e: anyhow::Error) -> PyErr {
    CggError::new_err(format!("{e:#}"))
}

// --- Leaf types --------------------------------------------------------

/// A callable — function, method, closure, or a synthesized entry/exit
/// node.
#[pyclass(frozen, module = "cgg", from_py_object)]
#[derive(Clone)]
pub struct Callable {
    /// Content-derived id, stable across runs; not a positional index.
    /// `Edge.src` and `Edge.dst` hold these.
    #[pyo3(get)]
    id: u64,
    /// Qualified name, owner and module path included, as `filter=` matches
    /// it. Not unique: overloads and copies of one file can share it.
    #[pyo3(get)]
    qualified_name: String,
    /// The bare name, without owner or module path.
    #[pyo3(get)]
    simple_name: String,
    /// `"function"`, `"method"`, `"constructor"`, `"destructor"`,
    /// `"closure"`, `"property"`, or `"group"` on a rolled-up graph.
    #[pyo3(get)]
    kind: &'static str,
    /// Language id of the callable's file, as `languages()` lists it.
    #[pyo3(get)]
    language: String,
    /// The owning file's id (match against `File.id`), not a path and not a
    /// positional index — ids are content hashes.
    #[pyo3(get)]
    file: u64,
    /// First line of the callable's span, 1-based and inclusive; see
    /// `decl_start_line` for where its decorators start.
    #[pyo3(get)]
    start_line: u32,
    /// Last line of the callable's span, 1-based and inclusive.
    #[pyo3(get)]
    end_line: u32,
    /// First line of the declaration counting leading decorators,
    /// attributes and annotations; `start_line` when there are none.
    #[pyo3(get)]
    decl_start_line: u32,
    /// A one-line preview of the signature; may be empty.
    #[pyo3(get)]
    signature_hint: String,
    /// The visibility the language wrote (`"pub"`, `"public"`,
    /// `"internal"`), or `""` for the language's default.
    #[pyo3(get)]
    visibility: String,
    /// Attributes, decorators and annotations on the callable, as written
    /// (`"#[get]"`, `"@app.route"`, `"@Override"`).
    #[pyo3(get)]
    attributes: Vec<String>,
    /// The entries of `attributes` that are the language's own markers
    /// (`@Override`, `@staticmethod`, `#[derive]`, `override`, …), never a
    /// framework's or a library's (`cgg_core::stdlib::is_language_marker`).
    #[pyo3(get)]
    language_markers: Vec<String>,
    /// True for nodes cgg minted rather than found in source: framework
    /// entries, external/stdlib exit nodes, derives, minted closures.
    #[pyo3(get)]
    synthetic: bool,
    /// What a synthetic node is, `None` otherwise. `"closure"`,
    /// `"generated"`, `"module"` and `"toplevel"` are code in the tree
    /// with a real file and span; `"entry"`, `"exit"` and `"rollup"`
    /// stand for something outside it and have span `0`.
    #[pyo3(get)]
    synthetic_kind: Option<&'static str>,
    /// Confidence band if cgg found no caller, else `None`.
    ///
    /// BEST EFFORT: a hypothesis, not a proof. It means cgg could not find
    /// a caller, which is not the same as there being none.
    #[pyo3(get)]
    unreferenced: Option<&'static str>,
    /// Set when this node is a rolled-up group rather than a callable: a
    /// `RollupInfo` with `level`, `members`, `files`, `languages`,
    /// `internal_calls` and `unreferenced_members`. `None` on an ordinary
    /// graph; it exists only when the graph was rolled up (`rollup=` or
    /// `rollup_by=`).
    #[pyo3(get)]
    rollup: Option<RollupInfo>,
    /// True for a callable the `since=` diff deleted: it is in the base
    /// revision, whose lines `start_line` and `end_line` are, and not in
    /// the analyzed tree. On a rolled-up graph, a group of such callables
    /// only.
    #[pyo3(get)]
    deleted: bool,
}

/// What a rolled-up group node stands for. See `Callable.rollup`.
#[pyclass(frozen, module = "cgg", skip_from_py_object)]
#[derive(Clone)]
pub struct RollupInfo {
    /// `"file"`, `"module"`, `"dir:2"`, ...
    #[pyo3(get)]
    level: String,
    /// Callables folded into this node.
    #[pyo3(get)]
    members: u32,
    /// Distinct source files they came from.
    #[pyo3(get)]
    files: u32,
    /// Language ids of the members.
    #[pyo3(get)]
    languages: Vec<String>,
    /// Calls between two members, dropped rather than drawn as a
    /// self-loop.
    #[pyo3(get)]
    internal_calls: u32,
    /// Members the dead-code pass found no caller for.
    #[pyo3(get)]
    unreferenced_members: u32,
    /// Members the `since=` diff deleted.
    #[pyo3(get)]
    deleted_members: u32,
}

#[pymethods]
impl RollupInfo {
    fn __repr__(&self) -> String {
        format!(
            "RollupInfo(level={:?}, members={}, files={})",
            self.level, self.members, self.files
        )
    }
}

impl Callable {
    fn from_node(n: &CallableNode) -> Self {
        // No `..` rest: a new field on `CallableNode` breaks this until
        // someone decides whether Python should see it. cgg-core changes far
        // more often than `Cli`, so this is where the guard earns its keep.
        let CallableNode {
            id,
            qualified_name,
            simple_name,
            kind,
            language,
            file,
            start_line,
            end_line,
            decl_start,
            signature_hint,
            visibility,
            attributes,
            synthetic,
            unreferenced,
            // Deliberately not exposed to Python.
            start_byte: _,
            end_byte: _,
            trait_impl_target: _,
            vis: _,
            test_role: _,
            framework_entry: _,
            rollup,
            synthetic_kind,
            deleted,
        } = n;
        Self {
            id: id.as_u64(),
            qualified_name: qualified_name.clone(),
            simple_name: simple_name.clone(),
            kind: kind_str(*kind),
            language: language.clone(),
            file: file.as_u64(),
            start_line: *start_line,
            end_line: *end_line,
            decl_start_line: decl_start.as_ref().map_or(*start_line, |d| d.line),
            signature_hint: signature_hint.clone(),
            visibility: visibility.clone(),
            attributes: attributes.clone(),
            language_markers: attributes
                .iter()
                .filter(|a| cgg_core::stdlib::is_language_marker(language, a))
                .cloned()
                .collect(),
            synthetic: *synthetic,
            synthetic_kind: synthetic_kind.map(|k| k.as_str()),
            unreferenced: unreferenced.map(confidence_str),
            rollup: rollup.as_ref().map(|r| RollupInfo {
                level: r.level.clone(),
                members: r.members,
                files: r.files,
                languages: r.languages.clone(),
                internal_calls: r.internal_calls,
                unreferenced_members: r.unreferenced_members,
                deleted_members: r.deleted_members,
            }),
            deleted: *deleted,
        }
    }
}

/// Lowercase name of a `CallableKind`, matching what `-t json` emits.
///
/// Exhaustive `&'static str` rather than `format!("{:?}").to_lowercase()`:
/// that allocated twice per callable, and a new variant would arrive in
/// Python as whatever `Debug` happened to print.
fn kind_str(k: CallableKind) -> &'static str {
    match k {
        CallableKind::Function => "function",
        CallableKind::Method => "method",
        CallableKind::Constructor => "constructor",
        CallableKind::Destructor => "destructor",
        CallableKind::Closure => "closure",
        CallableKind::Property => "property",
        // Only ever present on a graph the caller rolled up.
        CallableKind::Group => "group",
    }
}

/// Lowercase name of a `Confidence`. Same reasoning as [`kind_str`].
fn confidence_str(c: Confidence) -> &'static str {
    match c {
        Confidence::High => "high",
        Confidence::Medium => "medium",
        Confidence::Low => "low",
    }
}

#[pymethods]
impl Callable {
    fn __repr__(&self) -> String {
        format!(
            "Callable(id={}, qualified_name={:?}, language={:?}, lines={}-{})",
            self.id, self.qualified_name, self.language, self.start_line, self.end_line
        )
    }
}

/// A call edge between two callables.
#[pyclass(frozen, module = "cgg", skip_from_py_object)]
#[derive(Clone)]
pub struct Edge {
    /// Id of the calling `Callable`.
    #[pyo3(get)]
    src: u64,
    /// Id of the called `Callable`.
    #[pyo3(get)]
    dst: u64,
    /// 1-based line of the call site in the caller's file; `0` on a
    /// rolled-up edge, which has no single site.
    #[pyo3(get)]
    site_line: u32,
    /// Byte offset of the call site in the caller's file; `0` on a
    /// rolled-up edge.
    #[pyo3(get)]
    site_byte: u32,
    /// `"high"`, `"medium"` or `"low"`.
    #[pyo3(get)]
    confidence: &'static str,
    /// How the edge was established — `"direct"`, `"dynamic"`,
    /// `"reference"`, `"property"`, `"external"`, `"stdlib"`, `"ffi"`,
    /// `"descriptor"`, `"dispatch"`, `"framework_entry"`. Filter on this to
    /// keep only edges you trust.
    #[pyo3(get)]
    via: &'static str,
    /// How many call sites this edge stands for. Always `1` unless the
    /// graph was rolled up, where one group-to-group edge folds many.
    #[pyo3(get)]
    weight: u32,
    /// Why the edge is below `"high"`, when its resolver knows —
    /// `"guessed-type"`, `"candidates"`, `"overloads"`, `"preprocessor"`,
    /// `"name-only"`, `"shared-include"`, `"out-of-scope"` or
    /// `"unreachable"`, or `"unknown"` for a cause written by a
    /// newer cgg — else `None`.
    #[pyo3(get)]
    uncertain: Option<&'static str>,
    /// True for a call the `since=` diff removed: made in the base
    /// revision, by or to a `deleted` callable. Its site is the base
    /// revision's.
    #[pyo3(get)]
    removed: bool,
}

impl Edge {
    fn from_edge(e: &CallEdge) -> Self {
        // No `..` rest — see `Callable::from_node`.
        let CallEdge {
            src,
            dst,
            site_line,
            site_byte,
            confidence,
            via,
            // `resolver` is provenance for debugging a surprising edge; it
            // is in `to_json()` but costs an allocation per edge here.
            resolver: _,
            weight,
            uncertain,
            removed,
        } = e;
        Self {
            src: src.as_u64(),
            dst: dst.as_u64(),
            site_line: *site_line,
            site_byte: *site_byte,
            confidence: confidence_str(*confidence),
            via: via_kind(via),
            weight: *weight,
            uncertain: uncertain.map(cgg_core::graph::Uncertainty::as_str),
            removed: *removed,
        }
    }
}

/// The `kind` tag of a `Via`, matching what `-t json` emits.
///
/// Exhaustive rather than a `serde_json` round-trip: no allocation per
/// edge, and a new variant is a compile error here instead of arriving in
/// Python as `"unknown"`. `test_parity_with_cli` checks these against the
/// CLI's JSON, which is what keeps them in step with `Via`'s serde tags.
fn via_kind(via: &Via) -> &'static str {
    match via {
        Via::Direct => "direct",
        Via::Dynamic => "dynamic",
        Via::Reference => "reference",
        Via::Property => "property",
        Via::External => "external",
        Via::Stdlib => "stdlib",
        Via::Ffi(_) => "ffi",
        Via::Descriptor(_) => "descriptor",
        Via::Dispatch(_) => "dispatch",
        Via::FrameworkEntry(_) => "framework_entry",
    }
}

#[pymethods]
impl Edge {
    fn __repr__(&self) -> String {
        format!(
            "Edge(src={}, dst={}, via={:?}, confidence={:?}, line={})",
            self.src, self.dst, self.via, self.confidence, self.site_line
        )
    }
}

/// An analyzed source file.
#[pyclass(frozen, module = "cgg", skip_from_py_object)]
#[derive(Clone)]
pub struct File {
    /// Content-derived id; `Callable.file` holds it.
    #[pyo3(get)]
    id: u64,
    /// The path as walked, `/`-separated on every platform.
    #[pyo3(get)]
    path: PathBuf,
    /// The language id the file was analyzed as.
    #[pyo3(get)]
    language: String,
    /// How the language was decided, as `<method>:<detail>`: `extension:`,
    /// `shebang:`, `filename:`, `content:`, `header-content:` or
    /// `header-heuristic:` (`"extension:py"`, `"shebang:python3"`).
    #[pyo3(get)]
    detected_via: String,
    /// BLAKE3 hash of the file's bytes, in hex.
    #[pyo3(get)]
    blake3: String,
    /// File size in bytes.
    #[pyo3(get)]
    size_bytes: u64,
    /// Line count.
    #[pyo3(get)]
    lines: u32,
    /// `"ok"` or `"error"`. `"error"` means tree-sitter recovered from a
    /// syntax error; the file still contributes what could be parsed.
    #[pyo3(get)]
    parse_status: String,
}

impl File {
    fn from_record(f: &FileRecord) -> Self {
        // No `..` rest — see `Callable::from_node`.
        let FileRecord {
            id,
            path,
            language,
            detected_via,
            blake3,
            size_bytes,
            lines,
            parse_status,
            // Per-run timing, the test classification and the in-memory
            // tree and below-root paths are not exposed.
            parse_ms: _,
            test_role: _,
            tree_path: _,
            root_path: _,
        } = f;
        Self {
            id: id.as_u64(),
            path: path.clone(),
            language: language.clone(),
            detected_via: detected_via.clone(),
            blake3: blake3.clone(),
            size_bytes: *size_bytes,
            lines: *lines,
            parse_status: parse_status.clone(),
        }
    }
}

#[pymethods]
impl File {
    fn __repr__(&self) -> String {
        format!(
            "File(id={}, path={:?}, language={:?}, lines={})",
            self.id, self.path, self.language, self.lines
        )
    }
}

/// Run-level counters.
///
/// These describe the **whole analysis**, not the graph you got back, so
/// on a filtered run `callables` legitimately exceeds
/// `len(graph.callables)`.
#[pyclass(frozen, module = "cgg", skip_from_py_object)]
#[derive(Clone)]
pub struct Metrics {
    /// Files the walk found.
    #[pyo3(get)]
    files_discovered: u64,
    /// Files parsed and extracted.
    #[pyo3(get)]
    files_analyzed: u64,
    /// Files skipped for any reason but a parse failure (ignored, binary,
    /// minified, too deep, no language).
    #[pyo3(get)]
    files_skipped: u64,
    /// Files skipped because they could not be parsed.
    #[pyo3(get)]
    files_errored: u64,
    /// Callables in the whole analysis.
    #[pyo3(get)]
    callables: u64,
    /// Edges in the whole analysis.
    #[pyo3(get)]
    edges: u64,
    /// Edges whose caller and callee are in different files.
    #[pyo3(get)]
    cross_file_edges: u64,
    /// Call sites no resolver bound.
    #[pyo3(get)]
    unresolved_calls: u64,
    /// Calls written outside every callable that bound to one of the tree:
    /// no edge (`module_scope_calls` gives them one), and not unresolved.
    #[pyo3(get)]
    module_level_calls: u64,
    /// Call sites into the language's standard library.
    #[pyo3(get)]
    stdlib_calls: u64,
    /// Call sites into code outside the tree and outside the standard
    /// library.
    #[pyo3(get)]
    external_calls: u64,
    /// Source bytes read.
    #[pyo3(get)]
    bytes_processed: u64,
    /// Wall-clock time of the analysis, in milliseconds.
    #[pyo3(get)]
    wall_ms: f64,
}

#[pymethods]
impl Metrics {
    fn __repr__(&self) -> String {
        format!(
            "Metrics(files_analyzed={}, callables={}, edges={}, wall_ms={:.1})",
            self.files_analyzed, self.callables, self.edges, self.wall_ms
        )
    }
}

// --- Graph -------------------------------------------------------------

/// The result of an analysis.
///
/// Attribute access materializes Python objects on first use and caches
/// them; the renderers materialize nothing.
#[pyclass(module = "cgg")]
pub struct Graph {
    inner: Arc<cgg_core::graph::Graph>,
    metrics: Metrics,
    notices: Vec<String>,
    since_seeds: Option<usize>,
    jobs: usize,
    /// The `externals=` inventory, kept as the Rust value; converted on
    /// access.
    externals: Option<Arc<cgg_core::ExternalsReport>>,
    /// The `report_unreferenced=` findings, kept as the Rust value;
    /// rendered on access.
    unreferenced: Option<Arc<Vec<cgg::UnreferencedFinding>>>,

    callables_cache: OnceLock<Py<PyTuple>>,
    edges_cache: OnceLock<Py<PyTuple>>,
    files_cache: OnceLock<Py<PyTuple>>,

    /// Built on first traversal, never at construction — the renderers are
    /// the common case and pay nothing for these.
    ///
    /// Without them `callers_of`/`callees_of` are O(E) and `callable()` is
    /// O(N), so the obvious `for c in g.callables: g.callers_of(c)` is
    /// O(N*E): 8.6M edge visits on cgg's own graph, ~10^10 on a large one.
    by_name: OnceLock<HashMap<String, u64>>,
    adjacency: OnceLock<Adjacency>,
}

/// Inbound and outbound neighbours per callable id.
#[derive(Default)]
struct Adjacency {
    callers: HashMap<u64, Vec<u64>>,
    callees: HashMap<u64, Vec<u64>>,
}

impl Graph {
    fn from_outcome(o: cgg::RunOutcome) -> Self {
        let m = &o.metrics;
        let metrics = Metrics {
            files_discovered: m.files_discovered,
            files_analyzed: m.files_analyzed,
            files_skipped: m.files_skipped,
            files_errored: m.files_errored,
            callables: m.callables,
            edges: m.edges,
            cross_file_edges: o.cross_file_edges,
            unresolved_calls: m.unresolved_calls,
            module_level_calls: m.module_level_calls,
            stdlib_calls: m.stdlib_calls,
            external_calls: m.external_calls,
            bytes_processed: m.bytes_processed,
            wall_ms: m.wall_ms,
        };
        // `notices()` is the derived diagnostics-only view of the
        // transcript, already stripped of trailing newlines.
        let notices = o.notices().map(str::to_string).collect();
        let unreferenced = o.unreferenced().map(|f| Arc::new(f.to_vec()));
        Self {
            unreferenced,
            externals: o.externals.map(Arc::new),
            inner: Arc::new(o.graph),
            metrics,
            notices,
            since_seeds: o.since_seeds,
            jobs: o.jobs,
            callables_cache: OnceLock::new(),
            edges_cache: OnceLock::new(),
            files_cache: OnceLock::new(),
            by_name: OnceLock::new(),
            adjacency: OnceLock::new(),
        }
    }

    fn by_name(&self) -> &HashMap<String, u64> {
        self.by_name.get_or_init(|| {
            self.inner
                .callables
                .values()
                .map(|c| (c.qualified_name.clone(), c.id.as_u64()))
                .collect()
        })
    }

    fn adjacency(&self) -> &Adjacency {
        self.adjacency.get_or_init(|| {
            let mut a = Adjacency::default();
            for e in &self.inner.edges {
                a.callees
                    .entry(e.src.as_u64())
                    .or_default()
                    .push(e.dst.as_u64());
                a.callers
                    .entry(e.dst.as_u64())
                    .or_default()
                    .push(e.src.as_u64());
            }
            a
        })
    }

    /// Callables for a list of ids.
    ///
    /// Sorted by position in the graph and deduplicated. Ids are
    /// content-derived hashes now, not sequential indices, so sorting by
    /// *value* would no longer restore graph order — instead we sort by
    /// each id's position in `self.inner.callables` (an `IndexMap`, so
    /// that lookup is O(1) and the order it reports is insertion/analysis
    /// order). Dedup means two call sites from one caller yield one entry
    /// rather than two.
    fn nodes_for(&self, ids: Option<&Vec<u64>>) -> Vec<Callable> {
        let Some(ids) = ids else { return Vec::new() };
        let mut ids = ids.clone();
        ids.sort_unstable();
        ids.dedup();
        ids.sort_unstable_by_key(|id| {
            self.inner
                .callables
                .get_index_of(&cgg_core::ids::CallableId::new_u64(*id))
                .unwrap_or(usize::MAX)
        });
        ids.iter()
            .filter_map(|id| {
                self.inner
                    .callables
                    .get(&cgg_core::ids::CallableId::new_u64(*id))
            })
            .map(Callable::from_node)
            .collect()
    }

    /// Build-and-cache. A lost race builds twice and discards one copy,
    /// cheaper than holding a lock across allocation.
    fn cached<'py, T, I>(
        cache: &OnceLock<Py<PyTuple>>,
        py: Python<'py>,
        items: I,
    ) -> PyResult<Py<PyTuple>>
    where
        I: IntoIterator<Item = T>,
        I::IntoIter: ExactSizeIterator,
        T: IntoPyObject<'py>,
    {
        if let Some(t) = cache.get() {
            return Ok(t.clone_ref(py));
        }
        let tuple = PyTuple::new(py, items)?.unbind();
        let _ = cache.set(tuple.clone_ref(py));
        Ok(tuple)
    }
}

#[pymethods]
impl Graph {
    /// Every callable, in analysis order.
    #[getter]
    fn callables(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        Self::cached(
            &self.callables_cache,
            py,
            self.inner.callables.values().map(Callable::from_node),
        )
    }

    /// Every edge, in analysis order.
    #[getter]
    fn edges(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        Self::cached(
            &self.edges_cache,
            py,
            self.inner.edges.iter().map(Edge::from_edge),
        )
    }

    /// Every analyzed file.
    #[getter]
    fn files(&self, py: Python<'_>) -> PyResult<Py<PyTuple>> {
        Self::cached(
            &self.files_cache,
            py,
            self.inner.files.values().map(File::from_record),
        )
    }

    /// Run-level counters for the whole analysis (see `Metrics`).
    #[getter]
    fn metrics(&self) -> Metrics {
        self.metrics.clone()
    }

    /// The diagnostics the CLI would have written to stderr, in order,
    /// without their trailing newlines.
    #[getter]
    fn notices(&self) -> Vec<String> {
        self.notices.clone()
    }

    /// How many qualified names `since=` selected: the callables the diff
    /// changed, and those it deleted unless `no_deleted`. `None` without
    /// `since=`.
    #[getter]
    fn since_seeds(&self) -> Option<usize> {
        self.since_seeds
    }

    /// Worker threads the analysis actually ran on.
    #[getter]
    fn jobs(&self) -> usize {
        self.jobs
    }

    /// The `externals=` inventory as a dict (the `cgg.externals.v1`
    /// document), or `None` when the analysis did not ask for one.
    #[getter]
    fn externals<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(r) = &self.externals else {
            return Ok(None);
        };
        let s = serde_json::to_string(r.as_ref())
            .map_err(|e| PyValueError::new_err(e.to_string()))?;
        Ok(Some(py.import("json")?.call_method1("loads", (s,))?))
    }

    /// The `externals=` inventory as the ranked text report the CLI
    /// prints, or `None` when the analysis did not ask for one.
    fn externals_text(&self) -> Option<String> {
        let r = self.externals.as_ref()?;
        let mut buf = Vec::new();
        cgg::externals_report::render_text(r, &mut buf).ok()?;
        String::from_utf8(buf).ok()
    }

    /// The `report_unreferenced=` findings as a dict (the
    /// `cgg.unreferenced.v1` document: `unreferenced`, the callables
    /// nothing points at and no root rule explains, and `explained`, those
    /// a root rule does, each `{qualified_name, path, start_line}` plus
    /// `root` when explained), or `None` when the analysis did not ask
    /// for them.
    #[getter]
    fn unreferenced<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let Some(f) = &self.unreferenced else {
            return Ok(None);
        };
        let s = cgg::unreferenced_report::json(f);
        Ok(Some(py.import("json")?.call_method1("loads", (s,))?))
    }

    /// The `report_unreferenced=` findings as the text report the CLI
    /// writes in place of the graph, or `None` when the analysis did not
    /// ask for them.
    fn unreferenced_text(&self) -> Option<String> {
        self.unreferenced
            .as_ref()
            .map(|f| cgg::unreferenced_report::text(f))
    }

    /// Trace Python, JavaScript and TypeScript taint over this graph. The
    /// keywords are `cgg.taint_trace`'s, less `graph`, `graph_text` and
    /// `jobs`. The graph's paths are relative to `root`, by default the
    /// current directory, as they were for `analyze`. Returns
    /// `{"report": <cgg.taint.v1 dict>, "format": "in-memory",
    /// "notes": [...]}`.
    #[pyo3(signature = (
        *,
        root = None,
        sources = None,
        sinks = None,
        sanitizers = None,
        rules = None,
        rules_json = None,
        languages = None,
        include_minified = false,
        report_sanitized = false,
        no_name_fanout = false,
        skip_uncertain = None,
        certain_pass = false,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn taint_trace<'py>(
        &self,
        py: Python<'py>,
        root: Option<std::path::PathBuf>,
        sources: Option<Vec<String>>,
        sinks: Option<Vec<String>>,
        sanitizers: Option<Vec<String>>,
        rules: Option<std::path::PathBuf>,
        rules_json: Option<String>,
        languages: Option<Vec<String>>,
        include_minified: bool,
        report_sanitized: bool,
        no_name_fanout: bool,
        skip_uncertain: Option<Vec<String>>,
        certain_pass: bool,
    ) -> PyResult<Bound<'py, PyAny>> {
        let graph = cgg_taint_trace::GraphSource::Graph(Box::new((*self.inner).clone()));
        run_taint_trace(
            py,
            graph,
            root,
            sources,
            sinks,
            sanitizers,
            rules,
            rules_json,
            0,
            TaintScope {
                languages: languages.unwrap_or_default(),
                include_minified,
                report_sanitized,
                no_name_fanout,
                skip_uncertain: skip_uncertain.unwrap_or_default(),
                certain_pass,
            },
        )
    }

    /// Callable count. `len(graph)` is the same number.
    fn __len__(&self) -> usize {
        self.inner.callables.len()
    }

    fn __repr__(&self) -> String {
        format!(
            "<cgg.Graph {} callables, {} edges, {} files>",
            self.inner.callables.len(),
            self.inner.edges.len(),
            self.inner.files.len()
        )
    }

    /// Mermaid `flowchart`. The default, and what agents read.
    ///
    /// Nodes are numbered `N0`, `N1`, … — the same default the CLI
    /// applies, because a mermaid id repeats on every edge that touches
    /// its node and this output is usually paying for context-window
    /// tokens. Pass `node_ids="hash"` for the content-derived base36 ids
    /// that `to_json()` carries, which is what you want if you are
    /// correlating the two or diffing diagrams across revisions.
    ///
    /// `locations=True` labels each arrow with the caller's file and
    /// every call's line (`src/lib.rs:42,88`). Off by default, so the
    /// string matches `cgg -t mermaid` with no extra flag. A rolled-up
    /// arrow keeps its `Nx` count: it has no single site.
    #[pyo3(signature = (node_ids = None, locations = false))]
    fn to_mermaid(
        &self,
        py: Python<'_>,
        node_ids: Option<&str>,
        locations: bool,
    ) -> PyResult<String> {
        let ids = parse_node_ids(node_ids, OutputFormat::Mermaid)?;
        Ok(py.detach(|| {
            cgg::emit::graph_to_string_with(
                &self.inner,
                OutputFormat::Mermaid,
                ids,
                locations,
            )
        }))
    }

    /// The full graph as JSON — what `cgg -t json` writes, except the
    /// per-run timings (`parse_ms`, `wall_ms`), which differ between any
    /// two runs.
    fn to_json(&self, py: Python<'_>) -> String {
        py.detach(|| cgg::emit::graph_to_string(&self.inner, OutputFormat::Json))
    }

    /// Graphviz DOT.
    ///
    /// `locations=True` labels each edge with the caller's file and the
    /// line of every call, the same text `--locations` puts on `-t dot`.
    #[pyo3(signature = (locations = false))]
    fn to_dot(&self, py: Python<'_>, locations: bool) -> String {
        py.detach(|| {
            cgg::emit::graph_to_string_with(
                &self.inner,
                OutputFormat::Dot,
                OutputFormat::Dot.default_node_ids(),
                locations,
            )
        })
    }

    /// GraphML, for Gephi / yEd / networkx.
    ///
    /// `locations=True` adds `site_file` and `site_line` on each edge
    /// that is one call in a real source file.
    #[pyo3(signature = (locations = false))]
    fn to_graphml(&self, py: Python<'_>, locations: bool) -> String {
        py.detach(|| {
            cgg::emit::graph_to_string_with(
                &self.inner,
                OutputFormat::Graphml,
                OutputFormat::Graphml.default_node_ids(),
                locations,
            )
        })
    }

    /// The graph as a plain `dict` — the escape hatch for anything the
    /// typed attributes omit. Goes through JSON rather than a hand-written
    /// converter so it cannot disagree with `to_json()`.
    fn to_dict(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        let json = self.to_json(py);
        let loads = py.import("json")?.getattr("loads")?;
        Ok(loads.call1((json,))?.unbind())
    }

    /// The callable with this exact qualified name, or `None`.
    fn callable(&self, qualified_name: &str) -> Option<Callable> {
        let id = *self.by_name().get(qualified_name)?;
        self.inner
            .callables
            .get(&cgg_core::ids::CallableId::new_u64(id))
            .map(Callable::from_node)
    }

    /// Callables that call `target`, a qualified name or a `Callable`.
    ///
    /// `[]` for an unknown name — which is also what a real callable with
    /// no callers gives, so use `callable()` to tell them apart.
    fn callers_of(&self, target: &Bound<'_, PyAny>) -> PyResult<Vec<Callable>> {
        let id = self.resolve_id(target)?;
        Ok(self.nodes_for(self.adjacency().callers.get(&id)))
    }

    /// Callables that `target` calls. Same conventions as `callers_of`.
    fn callees_of(&self, target: &Bound<'_, PyAny>) -> PyResult<Vec<Callable>> {
        let id = self.resolve_id(target)?;
        Ok(self.nodes_for(self.adjacency().callees.get(&id)))
    }
}

impl Graph {
    /// Accept a `Callable` or a qualified name.
    fn resolve_id(&self, target: &Bound<'_, PyAny>) -> PyResult<u64> {
        // `cast` + `get`, not `extract`: the class is `frozen`, so this
        // reads the id straight out of the cell instead of cloning five
        // `String`s and a `Vec` to throw them away.
        if let Ok(c) = target.cast::<Callable>() {
            return Ok(c.get().id);
        }
        if let Ok(name) = target.extract::<String>() {
            // An unmatched name yields an unmatched id, so the caller gets
            // `[]` rather than an exception. Ids are content hashes now
            // rather than a sequential counter starting at 0, but they
            // are drawn from at most 64 bits, so u64::MAX is
            // vanishingly unlikely ever to be minted for a real node.
            return Ok(self.by_name().get(&name).copied().unwrap_or(u64::MAX));
        }
        Err(PyValueError::new_err(
            "expected a Callable or a qualified name",
        ))
    }
}

// --- analyze -----------------------------------------------------------

/// `paths` may be one path or an iterable of them. `PathBuf` first: it
/// covers `str` and `os.PathLike`, and a `str` would otherwise iterate as
/// one-character paths.
fn extract_paths(paths: &Bound<'_, PyAny>) -> PyResult<Vec<PathBuf>> {
    if let Ok(p) = paths.extract::<PathBuf>() {
        return Ok(vec![p]);
    }
    if let Ok(v) = paths.extract::<Vec<PathBuf>>() {
        return Ok(v);
    }
    Err(PyValueError::new_err(
        "paths must be a str, an os.PathLike, or an iterable of them",
    ))
}

/// A `--rollup` budget, from either an int-like string or a suffixed one.
///
/// A `str` rather than an `int` keyword so `rollup="100k"` works — the
/// same spelling as the CLI, which is what someone porting a command line
/// into a script will reach for first.
fn rollup_budget_from_str(s: &str) -> PyResult<u64> {
    cgg::rollup::parse_budget(s).map_err(PyValueError::new_err)
}

fn rollup_level_from_str(s: &str) -> PyResult<cgg::rollup::RollupLevel> {
    s.parse().map_err(PyValueError::new_err)
}

fn format_from_str(s: &str) -> PyResult<OutputFormat> {
    match s {
        "mermaid" => Ok(OutputFormat::Mermaid),
        "json" => Ok(OutputFormat::Json),
        "dot" => Ok(OutputFormat::Dot),
        "graphml" => Ok(OutputFormat::Graphml),
        other => Err(PyValueError::new_err(format!(
            "rollup_format must be 'mermaid', 'json', 'dot' or 'graphml', got {other:?}"
        ))),
    }
}

/// `node_ids=` on a renderer: `None` means the format's own default, so
/// a caller that passes nothing gets exactly what the CLI emits.
fn parse_node_ids(s: Option<&str>, format: OutputFormat) -> PyResult<NodeIds> {
    match s {
        None => Ok(format.default_node_ids()),
        Some(v) => v.parse().map_err(PyValueError::new_err),
    }
}

fn confidence_from_str(s: &str) -> PyResult<cgg_core::graph::Confidence> {
    match s {
        "high" => Ok(cgg_core::graph::Confidence::High),
        "medium" => Ok(cgg_core::graph::Confidence::Medium),
        "low" => Ok(cgg_core::graph::Confidence::Low),
        other => Err(PyValueError::new_err(format!(
            "dead_code_confidence must be 'high', 'medium' or 'low', got {other:?}"
        ))),
    }
}

/// Analyze one or more source trees and return the call graph.
///
/// Mirrors the CLI's analysis flags, with two renames: `entry_nodes=True`
/// rather than `--no-entry-nodes` and `test_entries=True` rather than
/// `--no-test-entries`. Same defaults, no double negatives. Not exposed:
/// `--write-roots`, `--why-live`, `--framework-coverage` and `--profile`.
///
/// `rollup` and `rollup_by` take the same strings the CLI does
/// (`rollup="100k"`, `rollup_by="file"`), and `rollup_format` names the
/// renderer the budget is measured against — a graph is far larger as
/// JSON than as mermaid, so a budget without a format is meaningless.
///
/// `from_graph` replays a document written by an earlier `-t json` run
/// instead of analyzing source. It takes no paths, so pass an empty list:
/// `analyze([], from_graph="graph.json", rollup_by="module")`.
///
/// Keywords, each the CLI flag of the same name (defaults in brackets):
///
/// - `filter` (`--filter`, none): regexes, or `glob:` patterns, naming
///   the callables to keep; `hops` sets how far around them.
/// - `path_from`, `path_to` (none): one shortest call path between two
///   callables, its own query; refused alongside `filter`, `since`,
///   `hops`, `max_paths` or `report_unreferenced`.
/// - `hops` (`-n`, `-1`): neighbourhood depth around each match; `-1`
///   keeps the whole graph, `0` enumerates full call paths. Entry and
///   exit nodes near a match are shown but not walked through.
/// - `max_paths` (`1000`): path cap per match when `hops=0`.
/// - `fanout_cap` (`5`): most same-named candidates a duck-typed call may
///   fan out to before it is dropped; `0` never guesses.
/// - `report_unreferenced` (`False`): list the callables nothing points
///   at (one edge deep, no cascade); read the list with
///   `Graph.unreferenced` or `Graph.unreferenced_text()`. The graph is
///   unchanged.
/// - `exclude_partial`, `exclude_glob`, `exclude_regex` (none): drop
///   callables whose qualified name matches.
/// - `lang` (all): language ids to analyze.
/// - `jobs` (`0`): worker threads; `0` is half the physical cores.
/// - `timeout` (none; no CLI flag): seconds after which the run stops,
///   frees its threads and raises `CggError`. Checked between files and
///   steps, so it can overshoot by the one it is in.
/// - `ignore_file` (none): an extra gitignore-syntax file.
/// - `skip_minified` (`False`): skip minified JS/CSS.
/// - `allow_dirs` (none): names to take off the built-in deny list
///   (`vendor`, `build`, …; `--allow-dir`).
/// - `include_external`, `include_stdlib` (`False`): add leaf nodes for
///   calls into third-party code and the standard library.
/// - `dynamic_dispatch`, `reference_edges`, `guess_unique_names`,
///   `module_scope_calls`, `property_edges`, `shared_state_edges`
///   (`False`): the opt-in edge kinds.
/// - `entry_nodes`, `test_entries` (`True`): mint `<framework-entry>` and
///   test-harness nodes.
/// - `dead_code` (`False`): mark callables with no caller
///   (`Callable.unreferenced`); `dead_code_confidence` (`"high"`) is the
///   lowest band marked, and `include_tests`, `ignore_names`,
///   `ignore_attributes` and `roots` shape the findings.
/// - `since` (none): a git revspec whose changed callables join `filter`.
///   The graph is empty when it changed none and `filter` is not given;
///   `Graph.since_seeds` counts them.
///   Those the diff deleted are in the graph too, `Callable.deleted`, with
///   the calls to and from them `Edge.removed`.
/// - `no_deleted` (`False`): leave out what the `since` diff deleted.
/// - `rollup` (none), `rollup_by` (none), `rollup_format` (`"mermaid"`),
///   `node_ids` (none), `locations` (`False`): see above; `node_ids` and
///   `locations` matter here only for the rollup budget, and the renderers
///   take them again.
/// - `from_graph` (none): see above.
/// - `externals` (none): `True`, `"all"`, `"process,native"` or a list of
///   kinds; read the inventory with `Graph.externals`. It covers the
///   whole tree whatever `filter` or `since` keep, and names each
///   library's callers by callable id, written `"C"` and the id in base 36.
#[pyfunction]
#[pyo3(signature = (
    paths,
    *,
    filter = None,
    path_from = None,
    path_to = None,
    hops = -1,
    max_paths = 1000,
    fanout_cap = cgg::cross_file_default_fanout_cap(),
    report_unreferenced = false,
    exclude_partial = None,
    exclude_glob = None,
    exclude_regex = None,
    lang = None,
    jobs = 0,
    ignore_file = None,
    skip_minified = false,
    allow_dirs = None,
    include_external = false,
    include_stdlib = false,
    dynamic_dispatch = false,
    reference_edges = false,
    guess_unique_names = false,
    module_scope_calls = false,
    property_edges = false,
    shared_state_edges = false,
    entry_nodes = true,
    test_entries = true,
    include_tests = false,
    dead_code = false,
    dead_code_confidence = "high",
    ignore_names = None,
    ignore_attributes = None,
    roots = None,
    since = None,
    no_deleted = false,
    rollup = None,
    rollup_by = None,
    rollup_format = "mermaid",
    node_ids = None,
    locations = false,
    from_graph = None,
    externals = None,
    timeout = None,
))]
#[allow(clippy::too_many_arguments)]
fn analyze(
    py: Python<'_>,
    paths: &Bound<'_, PyAny>,
    filter: Option<Vec<String>>,
    path_from: Option<String>,
    path_to: Option<String>,
    hops: i32,
    max_paths: u32,
    fanout_cap: u32,
    report_unreferenced: bool,
    exclude_partial: Option<Vec<String>>,
    exclude_glob: Option<Vec<String>>,
    exclude_regex: Option<Vec<String>>,
    lang: Option<Vec<String>>,
    jobs: usize,
    ignore_file: Option<PathBuf>,
    skip_minified: bool,
    allow_dirs: Option<Vec<String>>,
    include_external: bool,
    include_stdlib: bool,
    dynamic_dispatch: bool,
    reference_edges: bool,
    guess_unique_names: bool,
    module_scope_calls: bool,
    property_edges: bool,
    shared_state_edges: bool,
    entry_nodes: bool,
    test_entries: bool,
    include_tests: bool,
    dead_code: bool,
    dead_code_confidence: &str,
    ignore_names: Option<Vec<String>>,
    ignore_attributes: Option<Vec<String>>,
    roots: Option<PathBuf>,
    since: Option<String>,
    no_deleted: bool,
    rollup: Option<&str>,
    rollup_by: Option<&str>,
    rollup_format: &str,
    node_ids: Option<&str>,
    locations: bool,
    from_graph: Option<PathBuf>,
    externals: Option<&Bound<'_, PyAny>>,
    timeout: Option<f64>,
) -> PyResult<Graph> {
    let timeout_ms = match timeout {
        None => None,
        // Rounded up, so a tiny limit is not 0; `as` caps a huge one.
        Some(s) if s > 0.0 => Some((s * 1000.0).ceil() as u64),
        Some(s) => {
            return Err(PyValueError::new_err(format!(
                "timeout must be a number of seconds above 0, got {s}"
            )));
        }
    };
    // `True`, `"all"`, `"process,native"` or `["process", "native"]`;
    // `None`/`False` leaves the feature off.
    let externals = match externals {
        None => None,
        Some(v) if v.is_none() => None,
        Some(v) => {
            if let Ok(b) = v.extract::<bool>() {
                b.then(cgg_core::ExternalsSpec::default)
            } else if let Ok(s) = v.extract::<String>() {
                Some(cgg_core::ExternalsSpec::parse(&s).map_err(PyValueError::new_err)?)
            } else {
                let kinds: Vec<String> = v.extract()?;
                Some(
                    cgg_core::ExternalsSpec::parse(&kinds.join(","))
                        .map_err(PyValueError::new_err)?,
                )
            }
        }
    };
    let opts = cgg::RunOptions {
        paths: extract_paths(paths)?,
        filter: filter.unwrap_or_default(),
        path_from,
        path_to,
        since,
        no_deleted,
        exclude_partial: exclude_partial.unwrap_or_default(),
        exclude_glob: exclude_glob.unwrap_or_default(),
        exclude_regex: exclude_regex.unwrap_or_default(),
        hops,
        max_paths,
        fanout_cap,
        report_unreferenced,
        ignore_file,
        skip_minified,
        allow_dirs: allow_dirs.unwrap_or_default(),
        lang: lang.unwrap_or_default(),
        jobs,
        timeout_ms,
        include_external,
        include_stdlib,
        dynamic_dispatch,
        reference_edges,
        guess_unique_names,
        module_scope_calls,
        property_edges,
        shared_state_edges,
        // The one inversion, done here so it is done exactly once.
        no_entry_nodes: !entry_nodes,
        no_test_entries: !test_entries,
        // The detail flag only widens a notice the CLI prints; the data
        // itself is on the outcome regardless.
        framework_coverage: false,
        dead_code,
        dead_code_confidence: confidence_from_str(dead_code_confidence)?,
        ignore_names: ignore_names.unwrap_or_default(),
        ignore_attributes: ignore_attributes.unwrap_or_default(),
        roots,
        // Neither belongs in a library call: one produces a config file
        // instead of a graph, the other answers a different question.
        write_roots: false,
        why_live: Vec::new(),
        include_tests,
        // Process-global registry: in a long-lived interpreter it would
        // report the sum of every analysis so far.
        profile: false,
        // A budget is a claim about rendered bytes, so it needs to know
        // which renderer. Defaults to mermaid, matching the CLI.
        rollup: rollup.map(rollup_budget_from_str).transpose()?,
        rollup_by: rollup_by.map(rollup_level_from_str).transpose()?,
        rollup_format: format_from_str(rollup_format)?,
        // Presentation everywhere except here: `rollup` measures its
        // budget against the rendered document, and numbered ids make
        // that document about a third smaller. `None` resolves to
        // `rollup_format`'s own default, so a caller who never mentions
        // it gets the same folding the CLI would do.
        node_ids: node_ids
            .map(str::parse)
            .transpose()
            .map_err(PyValueError::new_err)?,
        // Same reason as `node_ids`: `--rollup` measures rendered bytes,
        // and a location label is larger than a bare arrow. The render
        // methods take it again; this only sizes the budget.
        locations,
        from_graph,
        externals,
    };

    // Pure Rust, touching no Python object: without releasing the GIL a
    // multi-second parse would freeze every other thread.
    let outcome = py.detach(|| cgg::analyze(&opts)).map_err(to_py_err)?;

    Ok(Graph::from_outcome(outcome))
}

/// Shared by [`taint_trace`] and [`Graph::taint_trace`]: run
/// `cgg_taint_trace::trace` without the GIL and hand back the outcome as a
/// dict `{"report": <cgg.taint.v1>, "format": str, "notes": [str]}`.
/// Which of the graph's files a trace reads (`languages=`,
/// `include_minified=`), and whether it also reports sanitized flows
/// (`report_sanitized=`).
struct TaintScope {
    languages: Vec<String>,
    include_minified: bool,
    report_sanitized: bool,
    /// Bind no Python method call by name alone (`no_name_fanout=`).
    no_name_fanout: bool,
    /// Follow no graph edge cgg marks with these uncertainty causes
    /// (`skip_uncertain=`).
    skip_uncertain: Vec<String>,
    /// Opt in to the certain-edges pass (`certain_pass=`).
    certain_pass: bool,
}

#[allow(clippy::too_many_arguments)]
fn run_taint_trace<'py>(
    py: Python<'py>,
    graph: cgg_taint_trace::GraphSource,
    root: Option<std::path::PathBuf>,
    sources: Option<Vec<String>>,
    sinks: Option<Vec<String>>,
    sanitizers: Option<Vec<String>>,
    rules: Option<std::path::PathBuf>,
    rules_json: Option<String>,
    jobs: usize,
    scope: TaintScope,
) -> PyResult<Bound<'py, PyAny>> {
    let rules = match (rules, rules_json) {
        (Some(_), Some(_)) => {
            return Err(PyValueError::new_err("pass rules or rules_json, not both"));
        }
        (Some(p), None) => Some(cgg_taint_trace::RulesSource::Path(p)),
        (None, Some(j)) => Some(cgg_taint_trace::RulesSource::Json(j)),
        (None, None) => None,
    };
    let opts = cgg_taint_trace::TraceOptions {
        root: root.unwrap_or_else(|| ".".into()),
        sources: sources.unwrap_or_default(),
        sinks: sinks.unwrap_or_default(),
        sanitizers: sanitizers.unwrap_or_default(),
        rules,
        jobs,
        languages: scope.languages,
        include_minified: scope.include_minified,
        report_sanitized: scope.report_sanitized,
        no_name_fanout: scope.no_name_fanout,
        skip_uncertain: scope.skip_uncertain,
        certain_pass: scope.certain_pass,
        ..cgg_taint_trace::TraceOptions::new(graph)
    };
    let outcome = py
        .detach(|| cgg_taint_trace::trace(&opts))
        .map_err(to_py_err)?;
    let doc = serde_json::json!({
        "report": outcome.report,
        "format": outcome.format.as_str(),
        "notes": outcome.notes,
    });
    let s =
        serde_json::to_string(&doc).map_err(|e| PyValueError::new_err(e.to_string()))?;
    py.import("json")?.call_method1("loads", (s,))
}

/// Trace Python, JavaScript and TypeScript taint over a graph cgg saved
/// (`-t json` or mermaid). `languages` keeps only the languages named
/// (`taint_trace_languages()` lists them); minified JavaScript is skipped
/// unless `include_minified`. `report_sanitized` adds the flows a
/// sanitizer stopped as `report["sanitized"]`. `no_name_fanout` binds no
/// Python method call by name alone; `skip_uncertain` follows no graph edge
/// cgg marks with one of the uncertainty causes named (`"name-only"`,
/// `"candidates"`, … or `"all"`). A `graph` step carries the edge's
/// `confidence` and, below `high`, `uncertain`; each finding's
/// `certain_path` says whether its flow used only certain edges.
/// `certain_pass` opts in to a second pass over certain edges only, run
/// when the first hits a lossy cap or does not converge, adding the flows
/// the caps cost (`report["stats"]["certain_pass"]`).
///
/// `graph` is the file's path; pass `graph_text` instead for its text.
/// `root` is the directory the graph's paths are relative to (the
/// directory cgg ran in), or for mermaid the tree to reanalyze. Returns
/// `{"report": <cgg.taint.v1 dict>, "format": "json"|"mermaid",
/// "notes": [...]}`. The same engine as the `cgg-taint-trace` binary.
///
/// A sink `"sql"` (or `"sql:write,schema"`, a statement-group list) is the
/// SQL text argument of every call cgg labels as sending SQL; such a
/// finding carries `"sql"` (`library`, `callee`, `groups`,
/// `groups_inferred`).
#[pyfunction]
#[pyo3(signature = (
    graph = None,
    *,
    graph_text = None,
    root = None,
    sources = None,
    sinks = None,
    sanitizers = None,
    rules = None,
    rules_json = None,
    jobs = 0,
    languages = None,
    include_minified = false,
    report_sanitized = false,
    no_name_fanout = false,
    skip_uncertain = None,
    certain_pass = false,
))]
#[allow(clippy::too_many_arguments)]
fn taint_trace<'py>(
    py: Python<'py>,
    graph: Option<std::path::PathBuf>,
    graph_text: Option<String>,
    root: Option<std::path::PathBuf>,
    sources: Option<Vec<String>>,
    sinks: Option<Vec<String>>,
    sanitizers: Option<Vec<String>>,
    rules: Option<std::path::PathBuf>,
    rules_json: Option<String>,
    jobs: usize,
    languages: Option<Vec<String>>,
    include_minified: bool,
    report_sanitized: bool,
    no_name_fanout: bool,
    skip_uncertain: Option<Vec<String>>,
    certain_pass: bool,
) -> PyResult<Bound<'py, PyAny>> {
    let source = match (graph, graph_text) {
        (Some(p), None) => cgg_taint_trace::GraphSource::Path(p),
        (None, Some(t)) => cgg_taint_trace::GraphSource::Text(t),
        _ => {
            return Err(PyValueError::new_err(
                "pass exactly one of graph (a path) or graph_text",
            ));
        }
    };
    run_taint_trace(
        py,
        source,
        root,
        sources,
        sinks,
        sanitizers,
        rules,
        rules_json,
        jobs,
        TaintScope {
            languages: languages.unwrap_or_default(),
            include_minified,
            report_sanitized,
            no_name_fanout,
            skip_uncertain: skip_uncertain.unwrap_or_default(),
            certain_pass,
        },
    )
}

/// The language ids cgg can analyze, sorted. Read off the registry.
#[pyfunction]
fn languages() -> Vec<&'static str> {
    let mut ids = cgg::plugin_ids();
    ids.sort_unstable();
    ids
}

/// The language ids `taint_trace` traces (`cgg_taint_trace::SUPPORTED_LANGUAGES`).
#[pyfunction]
fn taint_trace_languages() -> Vec<&'static str> {
    cgg_taint_trace::SUPPORTED_LANGUAGES.to_vec()
}

#[pymodule]
fn _cgg(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", cgg_core::CGG_VERSION)?;
    m.add("CggError", m.py().get_type::<CggError>())?;
    m.add_class::<Graph>()?;
    m.add_class::<Callable>()?;
    m.add_class::<Edge>()?;
    m.add_class::<RollupInfo>()?;
    m.add_class::<File>()?;
    m.add_class::<Metrics>()?;
    m.add_function(wrap_pyfunction!(analyze, m)?)?;
    m.add_function(wrap_pyfunction!(languages, m)?)?;
    m.add_function(wrap_pyfunction!(taint_trace, m)?)?;
    m.add_function(wrap_pyfunction!(taint_trace_languages, m)?)?;
    Ok(())
}
