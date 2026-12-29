//! Node.js bindings for cgg, over N-API.
//!
//! A translation layer over [`cgg::analyze`] with no analysis logic — the
//! same contract `crates/cgg-py` and `crates/cgg-ffi` hold. There is one
//! pipeline and one resolver ordering; this crate only moves values across
//! the boundary.
//!
//! A native module rather than a wrapper over the C ABI: npm needs a
//! per-platform artifact either way, so the C ABI would buy nothing here
//! while costing an FFI dependency and a slower boundary.
//!
//! The analysis releases the JS thread — `analyze` hands the pipeline to
//! `spawn_blocking`, so a server calling it does not stall its event loop
//! for the ~130 ms a real tree takes.

use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi_derive::napi;

use cgg_format::{NodeIds, OutputFormat};

// No `#[global_allocator]` here, unlike the CLI. mimalloc takes the thread
// that loads this library for the process's main thread and frees that
// thread's heap when it exits. The system may give a later thread the same
// id, and mimalloc then allocates from the freed heap and crashes the host.
// Any host may load a library from a thread that ends.

/// Options that change the graph.
///
/// Every field is optional and defaults to [`cgg::RunOptions`]'s default,
/// so `analyze(path)` is the whole API for the common case. Named as
/// JavaScript would name them; `napi` maps camelCase to these.
///
/// Two renames from the CLI, matching the Python module: `entryNodes: true`
/// rather than `--no-entry-nodes`, `testEntries: true` rather than
/// `--no-test-entries`. Same defaults; a keyword has no reason to be a
/// double negative.
#[napi(object)]
#[derive(Default)]
pub struct AnalyzeOptions {
    /// Regexes, or `glob:` patterns, naming the callables to keep (`--filter`);
    /// `hops` sets how far around them. Default none: the whole graph.
    pub filter: Option<Vec<String>>,
    /// Start of a single shortest call path; requires `pathTo`.
    pub path_from: Option<String>,
    /// End of a single shortest call path; requires `pathFrom`.
    pub path_to: Option<String>,
    /// Neighbourhood depth around each `filter` match (`-n`). Default `-1`,
    /// no query; `0` enumerates full call paths. Entry and exit nodes near a
    /// match are shown but not walked through.
    pub hops: Option<f64>,
    /// Path cap per match when `hops` is `0` (`--max-paths`). Default `1000`.
    pub max_paths: Option<f64>,
    /// Most same-named candidates a duck-typed call may fan out to before
    /// it is dropped (`--fanout-cap`). Default `5`; `0` never guesses by
    /// name.
    pub fanout_cap: Option<f64>,
    /// List the callables nothing points at, one edge deep with no
    /// cascade (`--report-unreferenced`). Off by default. The graph is
    /// unchanged; read the list with `unreferencedText()` /
    /// `unreferencedJson()`. Refused alongside `pathFrom`/`pathTo`.
    pub report_unreferenced: Option<bool>,
    /// Drop callables whose qualified name contains one of these substrings
    /// (`--exclude-partial`). Default none.
    pub exclude_partial: Option<Vec<String>>,
    /// Drop callables whose qualified name matches one of these globs
    /// (`--exclude-glob`). Default none.
    pub exclude_glob: Option<Vec<String>>,
    /// Drop callables whose qualified name matches one of these regexes
    /// (`--exclude-regex`). Default none.
    pub exclude_regex: Option<Vec<String>>,
    /// Language ids to analyze (`--lang`; `languages()` lists them).
    /// Default every language.
    pub lang: Option<Vec<String>>,
    /// Worker threads (`--jobs`). Default `0`: half the physical cores.
    pub jobs: Option<f64>,
    /// Milliseconds after which the run stops, frees its threads and fails.
    /// No CLI flag. Checked between files and steps, so it can overshoot by
    /// the one it is in. Default none.
    pub timeout_ms: Option<f64>,
    /// An extra gitignore-syntax ignore file (`--ignore-file`). Default none.
    pub ignore_file: Option<String>,
    /// Skip minified JS/CSS at walk time. `false` (the default)
    /// analyzes bundles like any other source.
    pub skip_minified: Option<bool>,
    /// Add leaf nodes for calls into third-party code (`--include-external`).
    /// Off by default.
    pub include_external: Option<bool>,
    /// Add leaf nodes for calls into the standard library
    /// (`--include-stdlib`). Off by default.
    pub include_stdlib: Option<bool>,
    /// Add interface → implementation fan-out edges (`--dynamic-dispatch`).
    /// Off by default.
    pub dynamic_dispatch: Option<bool>,
    /// Add edges for functions passed by name as values
    /// (`--reference-edges`). Off by default.
    pub reference_edges: Option<bool>,
    /// Bind an unplaced Rust call whose name is unique in the tree, at
    /// `low` confidence. Off by default.
    pub guess_unique_names: Option<bool>,
    /// `true` (the default) mints `<framework-entry>` nodes.
    pub entry_nodes: Option<bool>,
    /// `true` (the default) mints one `<framework-entry>::test::<harness>`
    /// node per test, benchmark or fuzz harness.
    pub test_entries: Option<bool>,
    /// Report dead-code findings in test code too (`--include-tests`). Off
    /// by default.
    pub include_tests: Option<bool>,
    /// Mark callables nothing appears to call (`Callable.unreferenced`;
    /// `--dead-code`). Off by default.
    pub dead_code: Option<bool>,
    /// `"high"` (default), `"medium"` or `"low"`.
    pub dead_code_confidence: Option<String>,
    /// Suppress dead-code findings whose qualified name matches one of these
    /// patterns (`--ignore-names`). Default none.
    pub ignore_names: Option<Vec<String>>,
    /// Suppress dead-code findings on callables carrying an attribute
    /// matching one of these patterns (`--ignore-attributes`): one pattern
    /// as a string, or several as an array of strings. Default none.
    pub ignore_attributes: Option<Either<String, Vec<String>>>,
    /// Declared-roots config for the dead-code pass (`--roots`). Default:
    /// the nearest `cgg-deadcode.toml` above the analyzed paths.
    pub roots: Option<String>,
    /// A git revspec; the callables it changed join `filter` (`--since`).
    /// Those the diff deleted are in the graph too (`Callable.deleted`),
    /// with the calls to and from them (`Edge.removed`). The graph is empty
    /// when it changed none and `filter` is not given; `Graph.sinceSeeds`
    /// counts them.
    /// Default none.
    pub since: Option<String>,
    /// Leave out what the `since` diff deleted (`--no-deleted`). Off by
    /// default.
    pub no_deleted: Option<bool>,
    /// Token budget for the rendered graph — `"100k"`, `"120000"`,
    /// `"1.5m"`. The graph is folded to a coarser granularity only if
    /// rendering it would exceed this; a graph that fits is untouched.
    pub rollup: Option<String>,
    /// Granularity to fold to: `"callable"`, `"type"`, `"module"`,
    /// `"file"`, `"package"`, `"dir:N"`, `"language"`. With `rollup` it
    /// is a floor the budget may coarsen past.
    pub rollup_by: Option<String>,
    /// Which renderer `rollup`'s budget is measured against:
    /// `"mermaid"` (default), `"json"`, `"dot"`, `"graphml"`.
    pub rollup_format: Option<String>,
    /// How nodes are named when the graph is rendered: `"short"` numbers
    /// them `N0`, `N1`, …; `"hash"` uses the content-derived base36 id.
    /// Defaults to `rollupFormat`'s own default — `short` for mermaid.
    ///
    /// Only `rollup` reads this during analysis, and it must: the budget
    /// is measured against the rendered document, and numbered ids make
    /// that document about a third smaller. Pick the rendering here too
    /// (`toMermaid("hash")`) or the budget describes a document you never
    /// asked for.
    pub node_ids: Option<String>,
    /// Annotate mermaid, DOT and GraphML with each call's file and line.
    ///
    /// Only `rollup` reads this during analysis: the budget is measured
    /// against the rendered document, and a location label is larger than
    /// a bare arrow. Pass the same value to `toMermaid` / `toDot` /
    /// `toGraphml`, or the budget describes a document you never asked for.
    /// JSON already carries the call site and ignores it.
    pub locations: Option<bool>,
    /// Replay a graph written by an earlier `toJson()` / `-t json` run
    /// instead of analyzing source. Pass `[]` for the paths.
    pub from_graph: Option<String>,
    /// Inventory the libraries the tree reaches outside itself and add
    /// one leaf per library symbol to the full graph: `true` (third-party,
    /// system, native, process, sql), `"all"`, `"process,native"` or
    /// `["process", "native"]`. Read the inventory with `externalsJson()`
    /// / `externalsText()`.
    pub externals: Option<Either3<bool, String, Vec<String>>>,
    /// Remove names from the walker's built-in deny list (`vendor`,
    /// `build`, …) for this run; `.git` stays denied.
    pub allow_dirs: Option<Vec<String>>,
    /// Bind calls written at module/file scope to a synthetic per-file
    /// caller. Off by default.
    pub module_scope_calls: Option<bool>,
    /// Emit edges for attribute reads that run a property getter. Off by
    /// default.
    pub property_edges: Option<bool>,
    /// Link store writers to readers of the same key (react-query keys,
    /// Redux action types). Off by default.
    pub shared_state_edges: Option<bool>,
}

/// One callable in the graph.
#[napi(object)]
pub struct Callable {
    /// Content-derived id — stable across runs, not a positional index.
    pub id: i64,
    /// Qualified name, owner and module path included, as `filter` matches
    /// it. Not unique: overloads and copies of one file can share it.
    pub qualified_name: String,
    /// The bare name, without owner or module path.
    pub simple_name: String,
    /// `"function"`, `"method"`, `"constructor"`, `"destructor"`,
    /// `"closure"`, `"property"`, or `"group"` on a rolled-up graph.
    pub kind: String,
    /// Language id of the callable's file, as `languages()` lists it.
    pub language: String,
    /// The owning file's id, not a path. Look it up in `Graph.files`.
    pub file: i64,
    /// First line of the callable's span, 1-based and inclusive; see
    /// `declStartLine` for where its decorators start.
    pub start_line: u32,
    /// Last line of the callable's span, 1-based and inclusive.
    pub end_line: u32,
    /// First line of the declaration counting leading decorators,
    /// attributes and annotations; `startLine` when there are none.
    pub decl_start_line: u32,
    /// A one-line preview of the signature; may be empty.
    pub signature_hint: String,
    /// The visibility the language wrote (`"pub"`, `"public"`,
    /// `"internal"`), or `""` for the language's default.
    pub visibility: String,
    /// True for nodes cgg minted rather than found in source: framework
    /// entries, external/stdlib exit nodes, derives, minted closures.
    pub synthetic: bool,
    /// What a synthetic node is, `undefined` otherwise. `"closure"`,
    /// `"generated"`, `"module"` and `"toplevel"` are code in the tree
    /// with a real file and span; `"entry"`, `"exit"` and `"rollup"`
    /// stand for something outside it and have span `0`.
    pub synthetic_kind: Option<String>,
    /// Set when cgg found no caller. **Best effort** — a hypothesis, not
    /// a proof.
    pub unreferenced: Option<String>,
    /// Set when this node is a rolled-up group rather than a callable.
    /// `undefined` on an ordinary graph.
    pub rollup: Option<RollupInfo>,
    /// True for a callable the `since` diff deleted: it is in the base
    /// revision, whose lines `startLine` and `endLine` are, and not in the
    /// analyzed tree. On a rolled-up graph, a group of such callables only.
    pub deleted: bool,
}

/// What a rolled-up group node stands for. See `Callable.rollup`.
#[napi(object)]
pub struct RollupInfo {
    /// `"file"`, `"module"`, `"dir:2"`, ...
    pub level: String,
    /// Callables folded into this node.
    pub members: u32,
    /// Distinct source files they came from.
    pub files: u32,
    /// Language ids of the members.
    pub languages: Vec<String>,
    /// Calls between two members, counted rather than drawn as a
    /// self-loop.
    pub internal_calls: u32,
    /// Members the dead-code pass found no caller for.
    pub unreferenced_members: u32,
    /// Members the `since` diff deleted.
    pub deleted_members: u32,
}

/// One analyzed source file.
#[napi(object)]
pub struct File {
    /// Content-derived id — matches `Callable.file`, not a positional
    /// index (ids are content hashes now, not array offsets).
    pub id: i64,
    /// The path as walked, `/`-separated on every platform.
    pub path: String,
}

/// One resolved call edge.
///
/// Field-for-field the same as the Python module's `Edge`, deliberately:
/// two bindings over one pipeline should not describe the same graph with
/// different words.
#[napi(object)]
pub struct Edge {
    /// Id of the calling `Callable`.
    pub src: i64,
    /// Id of the called `Callable`.
    pub dst: i64,
    /// 1-based line of the call site in the caller's file; `0` on a
    /// rolled-up edge, which has no single site.
    pub site_line: u32,
    /// Byte offset of the call site in the caller's file; `0` on a
    /// rolled-up edge.
    pub site_byte: u32,
    /// `"high"`, `"medium"` or `"low"`.
    pub confidence: String,
    /// How the edge was established — `"direct"`, `"dynamic"`,
    /// `"reference"`, `"property"`, `"external"`, `"stdlib"`, `"ffi"`,
    /// `"descriptor"`, `"dispatch"` or `"framework_entry"`. Filter on this to
    /// keep only edges you trust.
    pub via: String,
    /// How many call sites this edge stands for. Always `1` unless the
    /// graph was rolled up, where one group-to-group edge folds many.
    pub weight: u32,
    /// Why the edge is below `"high"`, when its resolver knows —
    /// `"guessed-type"`, `"candidates"`, `"overloads"`, `"preprocessor"`,
    /// `"name-only"`, `"shared-include"`, `"out-of-scope"` or
    /// `"unreachable"`, or `"unknown"` for a cause written by a newer cgg.
    pub uncertain: Option<String>,
    /// True for a call the `since` diff removed: made in the base revision,
    /// by or to a `deleted` callable. Its site is the base revision's.
    pub removed: bool,
}

/// Whole-run counters. Not the post-query subgraph, so these can exceed
/// `callables.length` on a filtered run.
#[napi(object)]
pub struct Metrics {
    /// Files the walk found.
    pub files_discovered: u32,
    /// Files parsed and extracted.
    pub files_analyzed: u32,
    /// Files skipped for any reason but a parse failure (ignored, binary,
    /// minified, too deep, no language).
    pub files_skipped: u32,
    /// Callables in the whole analysis.
    pub callables: u32,
    /// Edges in the whole analysis.
    pub edges: u32,
    /// Call sites no resolver bound.
    pub unresolved_calls: u32,
    /// Calls written outside every callable that bound to one of the tree:
    /// no edge (`moduleScopeCalls` gives them one), and not unresolved.
    pub module_level_calls: u32,
    /// Call sites into the language's standard library.
    pub stdlib_calls: u32,
    /// Call sites into code outside the tree and outside the standard
    /// library.
    pub external_calls: u32,
    /// Wall-clock time of the analysis, in milliseconds.
    pub wall_ms: f64,
}

fn confidence_str(c: cgg::Confidence) -> &'static str {
    // An exhaustive match, not `format!("{:?}")`: a new variant becomes a
    // compile error here instead of an unexpected string reaching JS.
    match c {
        cgg::Confidence::High => "high",
        cgg::Confidence::Medium => "medium",
        cgg::Confidence::Low => "low",
    }
}

fn via_str(v: &cgg::Via) -> &'static str {
    match v {
        cgg::Via::Direct => "direct",
        cgg::Via::Dynamic => "dynamic",
        cgg::Via::Reference => "reference",
        cgg::Via::Property => "property",
        cgg::Via::External => "external",
        cgg::Via::Stdlib => "stdlib",
        // Tuple variants: the payload is the FFI kind / descriptor / entry
        // name, which the graph carries but the JS view does not need.
        cgg::Via::Ffi(_) => "ffi",
        cgg::Via::Descriptor(_) => "descriptor",
        cgg::Via::Dispatch(_) => "dispatch",
        cgg::Via::FrameworkEntry(_) => "framework_entry",
    }
}

fn kind_str(k: cgg::CallableKind) -> &'static str {
    match k {
        cgg::CallableKind::Function => "function",
        cgg::CallableKind::Method => "method",
        cgg::CallableKind::Constructor => "constructor",
        cgg::CallableKind::Destructor => "destructor",
        cgg::CallableKind::Closure => "closure",
        cgg::CallableKind::Property => "property",
        // Only ever present on a graph the caller rolled up.
        cgg::CallableKind::Group => "group",
    }
}

/// JavaScript's `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: i64 = (1 << 53) - 1;

/// A JavaScript number given for an integer option: `None` when absent,
/// else the integer, refused with `InvalidArg` when it is fractional or
/// outside `min..=max`. napi's own `u32`/`i32` conversion wraps or
/// truncates instead (`-1` became `4294967295`, `1.5` became `1`), which
/// turned a caller's mistake into a silently different analysis.
fn int_opt(name: &str, v: Option<f64>, min: i64, max: i64) -> Result<Option<i64>> {
    match v {
        None => Ok(None),
        Some(x) if x.fract() == 0.0 && x >= min as f64 && x <= max as f64 => {
            Ok(Some(x as i64))
        }
        Some(x) => Err(Error::new(
            Status::InvalidArg,
            format!("`{name}` must be an integer from {min} to {max}, got {x}"),
        )),
    }
}

fn build_options(
    paths: Vec<String>,
    o: Option<AnalyzeOptions>,
) -> Result<cgg::RunOptions> {
    let o = o.unwrap_or_default();
    // Hoisted out of the literal: `node_ids` resolves against it, so the
    // rendering the budget is measured with and the format it is
    // measured for cannot disagree.
    let rollup_format = match o.rollup_format.as_deref() {
        Some("mermaid") | None => cgg::OutputFormat::Mermaid,
        Some("json") => cgg::OutputFormat::Json,
        Some("dot") => cgg::OutputFormat::Dot,
        Some("graphml") => cgg::OutputFormat::Graphml,
        Some(other) => {
            return Err(Error::new(
                Status::InvalidArg,
                format!(
                    "rollupFormat must be \"mermaid\", \"json\", \"dot\" or \"graphml\", got {other:?}"
                ),
            ));
        }
    };

    let confidence = match o.dead_code_confidence.as_deref() {
        None | Some("high") => cgg::Confidence::High,
        Some("medium") => cgg::Confidence::Medium,
        Some("low") => cgg::Confidence::Low,
        Some(other) => {
            return Err(Error::new(
                Status::InvalidArg,
                format!(
                    "deadCodeConfidence must be \"high\", \"medium\" or \"low\", got {other:?}"
                ),
            ));
        }
    };
    let d = cgg::RunOptions::default();
    Ok(cgg::RunOptions {
        paths: paths.into_iter().map(Into::into).collect(),
        filter: o.filter.unwrap_or_default(),
        path_from: o.path_from,
        path_to: o.path_to,
        hops: int_opt("hops", o.hops, -1, i32::MAX as i64)?.map_or(d.hops, |v| v as i32),
        max_paths: int_opt("maxPaths", o.max_paths, 0, u32::MAX as i64)?
            .map_or(d.max_paths, |v| v as u32),
        fanout_cap: int_opt("fanoutCap", o.fanout_cap, 0, u32::MAX as i64)?
            .map_or(d.fanout_cap, |v| v as u32),
        report_unreferenced: o.report_unreferenced.unwrap_or(false),
        exclude_partial: o.exclude_partial.unwrap_or_default(),
        exclude_glob: o.exclude_glob.unwrap_or_default(),
        exclude_regex: o.exclude_regex.unwrap_or_default(),
        lang: o.lang.unwrap_or_default(),
        jobs: int_opt("jobs", o.jobs, 0, u32::MAX as i64)?.unwrap_or(0) as usize,
        ignore_file: o.ignore_file.map(Into::into),
        skip_minified: o.skip_minified.unwrap_or(false),
        include_external: o.include_external.unwrap_or(false),
        include_stdlib: o.include_stdlib.unwrap_or(false),
        dynamic_dispatch: o.dynamic_dispatch.unwrap_or(false),
        reference_edges: o.reference_edges.unwrap_or(false),
        guess_unique_names: o.guess_unique_names.unwrap_or(false),
        // Inverted on purpose; see `AnalyzeOptions::entry_nodes`.
        no_entry_nodes: !o.entry_nodes.unwrap_or(true),
        no_test_entries: !o.test_entries.unwrap_or(true),
        include_tests: o.include_tests.unwrap_or(false),
        dead_code: o.dead_code.unwrap_or(false),
        dead_code_confidence: confidence,
        ignore_names: o.ignore_names.unwrap_or_default(),
        ignore_attributes: match o.ignore_attributes {
            None => Vec::new(),
            Some(Either::A(one)) => vec![one],
            Some(Either::B(many)) => many,
        },
        roots: o.roots.map(Into::into),
        timeout_ms: int_opt("timeoutMs", o.timeout_ms, 1, MAX_SAFE_INTEGER)?
            .map(|v| v as u64),
        since: o.since,
        no_deleted: o.no_deleted.unwrap_or(false),
        rollup: match o.rollup.as_deref() {
            Some(b) => Some(
                cgg::rollup::parse_budget(b)
                    .map_err(|e| Error::new(Status::InvalidArg, e))?,
            ),
            None => None,
        },
        rollup_by: match o.rollup_by.as_deref() {
            Some(l) => Some(
                l.parse()
                    .map_err(|e: String| Error::new(Status::InvalidArg, e))?,
            ),
            None => None,
        },
        rollup_format,
        node_ids: match o.node_ids.as_deref() {
            None => None,
            Some(v) => Some(
                v.parse()
                    .map_err(|e: String| Error::new(Status::InvalidArg, e))?,
            ),
        },
        locations: o.locations.unwrap_or(false),
        from_graph: o.from_graph.map(Into::into),
        allow_dirs: o.allow_dirs.unwrap_or_default(),
        module_scope_calls: o.module_scope_calls.unwrap_or(false),
        property_edges: o.property_edges.unwrap_or(false),
        shared_state_edges: o.shared_state_edges.unwrap_or(false),
        externals: match o.externals {
            None | Some(Either3::A(false)) => None,
            Some(Either3::A(true)) => Some(cgg_core::ExternalsSpec::default()),
            Some(Either3::B(s)) => Some(
                cgg_core::ExternalsSpec::parse(&s)
                    .map_err(|e| Error::new(Status::InvalidArg, e))?,
            ),
            Some(Either3::C(v)) => Some(
                cgg_core::ExternalsSpec::parse(&v.join(","))
                    .map_err(|e| Error::new(Status::InvalidArg, e))?,
            ),
        },
        ..d
    })
}

fn cgg_core_json(r: &cgg_core::ExternalsReport) -> Result<String> {
    let mut buf = Vec::new();
    cgg::externals_report::render_json(r, &mut buf)
        .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))?;
    String::from_utf8(buf).map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
}

/// An analyzed call graph.
///
/// Holds the whole outcome behind an `Arc` and materializes JavaScript
/// values only when asked. The renderers materialize none, so
/// `toMermaid()` on a large graph does not pay to build one JS object per
/// callable first.
#[napi]
pub struct Graph {
    outcome: Arc<cgg::RunOutcome>,
}

/// `nodeIds` on a renderer: `undefined` means the format's own default,
/// so a caller that passes nothing gets exactly what the CLI emits.
fn parse_node_ids(s: Option<&str>, format: OutputFormat) -> Result<NodeIds> {
    match s {
        None => Ok(format.default_node_ids()),
        Some(v) => v
            .parse()
            .map_err(|e: String| Error::new(Status::InvalidArg, e)),
    }
}

#[napi]
impl Graph {
    /// Callables in the graph.
    #[napi(getter)]
    pub fn callables(&self) -> Vec<Callable> {
        self.outcome
            .graph
            .callables
            .values()
            .map(|c| {
                // No `..` rest — the same guard `cgg-py` uses. A new field
                // on `CallableNode` breaks this until someone decides
                // whether JavaScript should see it. `rollup` reached
                // Python and not here precisely because this was a
                // field-by-field read that compiled happily without it.
                let cgg::CallableNode {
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
                    synthetic,
                    unreferenced,
                    rollup,
                    // Deliberately not exposed to JavaScript.
                    start_byte: _,
                    end_byte: _,
                    attributes: _,
                    trait_impl_target: _,
                    vis: _,
                    test_role: _,
                    framework_entry: _,
                    synthetic_kind,
                    deleted,
                } = c;
                Callable {
                    id: id.as_u64() as i64,
                    qualified_name: qualified_name.clone(),
                    simple_name: simple_name.clone(),
                    kind: kind_str(*kind).to_string(),
                    language: language.clone(),
                    file: file.as_u64() as i64,
                    start_line: *start_line,
                    end_line: *end_line,
                    decl_start_line: decl_start.as_ref().map_or(*start_line, |d| d.line),
                    signature_hint: signature_hint.clone(),
                    // Already a String; `format!("{:?}")` would quote it.
                    visibility: visibility.clone(),
                    synthetic: *synthetic,
                    synthetic_kind: synthetic_kind.map(|k| k.as_str().to_string()),
                    unreferenced: unreferenced.map(|u| confidence_str(u).to_string()),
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
            })
            .collect()
    }

    /// Resolved call edges.
    #[napi(getter)]
    pub fn edges(&self) -> Vec<Edge> {
        self.outcome
            .graph
            .edges
            .iter()
            .map(|e| {
                // No `..` rest — see `callables` above.
                let cgg::CallEdge {
                    src,
                    dst,
                    site_line,
                    site_byte,
                    confidence,
                    via,
                    weight,
                    uncertain,
                    removed,
                    // Provenance for debugging a surprising edge; it is in
                    // `toJson()` but costs an allocation per edge here.
                    resolver: _,
                } = e;
                Edge {
                    src: src.as_u64() as i64,
                    dst: dst.as_u64() as i64,
                    site_line: *site_line,
                    site_byte: *site_byte,
                    confidence: confidence_str(*confidence).to_string(),
                    via: via_str(via).to_string(),
                    weight: *weight,
                    uncertain: uncertain.map(|u| u.as_str().to_string()),
                    removed: *removed,
                }
            })
            .collect()
    }

    /// Analyzed files. Match a callable to its file via `Callable.file ==
    /// File.id` — ids are content hashes, not positional indices, so
    /// this is a lookup by id rather than an array offset.
    #[napi(getter)]
    pub fn files(&self) -> Vec<File> {
        self.outcome
            .graph
            .files
            .values()
            .map(|f| File {
                id: f.id.as_u64() as i64,
                path: f.path.display().to_string(),
            })
            .collect()
    }

    /// Whole-run counters.
    #[napi(getter)]
    pub fn metrics(&self) -> Metrics {
        let m = &self.outcome.metrics;
        Metrics {
            files_discovered: m.files_discovered as u32,
            files_analyzed: m.files_analyzed as u32,
            files_skipped: m.files_skipped as u32,
            callables: m.callables as u32,
            edges: m.edges as u32,
            unresolved_calls: m.unresolved_calls as u32,
            module_level_calls: m.module_level_calls as u32,
            stdlib_calls: m.stdlib_calls as u32,
            external_calls: m.external_calls as u32,
            wall_ms: m.wall_ms,
        }
    }

    /// The diagnostics the CLI would print to stderr, in order.
    #[napi(getter)]
    pub fn notices(&self) -> Vec<String> {
        self.outcome.notices().map(str::to_string).collect()
    }

    /// How many qualified names `since` selected: the callables the diff
    /// changed, and those it deleted unless `noDeleted`. `null` without
    /// `since`.
    #[napi(getter)]
    pub fn since_seeds(&self) -> Option<u32> {
        self.outcome.since_seeds.map(|n| n as u32)
    }

    /// Worker threads the run actually used.
    #[napi(getter)]
    pub fn jobs(&self) -> u32 {
        self.outcome.jobs as u32
    }

    /// The `externals` inventory as a `cgg.externals.v1` JSON string
    /// (`JSON.parse` it), or `null` when the run did not ask for one.
    #[napi]
    pub fn externals_json(&self) -> Result<Option<String>> {
        match &self.outcome.externals {
            None => Ok(None),
            Some(r) => cgg_core_json(r).map(Some),
        }
    }

    /// Trace Python, JavaScript and TypeScript taint over this graph; see
    /// `taintTraceJson`. Returns
    /// the same JSON string, with `format` `"in-memory"`.
    #[napi]
    pub fn taint_trace_json(&self, options: Option<TaintTraceOptions>) -> Result<String> {
        let graph =
            cgg_taint_trace::GraphSource::Graph(Box::new(self.outcome.graph.clone()));
        run_taint_trace(graph, options.unwrap_or_default())
    }

    /// The `externals` inventory as the ranked text report the CLI
    /// prints, or `null` when the run did not ask for one.
    #[napi]
    pub fn externals_text(&self) -> Option<String> {
        let r = self.outcome.externals.as_ref()?;
        let mut buf = Vec::new();
        cgg::externals_report::render_text(r, &mut buf).ok()?;
        String::from_utf8(buf).ok()
    }

    /// The `reportUnreferenced` findings as a `cgg.unreferenced.v1` JSON
    /// string (`JSON.parse` it), or `null` when the run did not ask for
    /// them. `unreferenced` lists the callables nothing points at and no
    /// root rule explains, `explained` those a root rule does; each entry
    /// is `{qualified_name, path, start_line}`, plus `root` when explained.
    #[napi]
    pub fn unreferenced_json(&self) -> Option<String> {
        self.outcome
            .unreferenced()
            .map(cgg::unreferenced_report::json)
    }

    /// The `reportUnreferenced` findings as the text report the CLI
    /// writes in place of the graph, or `null` when the run did not ask
    /// for them.
    #[napi]
    pub fn unreferenced_text(&self) -> Option<String> {
        self.outcome
            .unreferenced()
            .map(cgg::unreferenced_report::text)
    }

    /// Number of callables, without materializing them.
    #[napi(getter)]
    pub fn callable_count(&self) -> u32 {
        self.outcome.graph.callables.len() as u32
    }

    /// Render as a mermaid flowchart — what the CLI emits by default.
    ///
    /// Nodes are numbered `N0`, `N1`, … for the same reason the CLI
    /// numbers them: a mermaid id repeats on every edge that touches its
    /// node, and this output is usually being paid for in context-window
    /// tokens. Pass `"hash"` for the content-derived base36 ids that
    /// `toJson()` carries, if you are correlating the two or diffing
    /// diagrams across revisions.
    ///
    /// Pass `locations: true` to label each arrow with the caller's file
    /// and every call's line. Off by default. A rolled-up arrow keeps
    /// its count: it has no single site.
    #[napi]
    pub fn to_mermaid(
        &self,
        node_ids: Option<String>,
        locations: Option<bool>,
    ) -> Result<String> {
        let ids = parse_node_ids(node_ids.as_deref(), OutputFormat::Mermaid)?;
        Ok(cgg::emit::graph_to_string_with(
            &self.outcome.graph,
            OutputFormat::Mermaid,
            ids,
            locations.unwrap_or(false),
        ))
    }

    /// Render as `cgg.graph.v2` JSON.
    ///
    /// Matches `cgg -t json` except for the per-run parse timings it
    /// embeds (`parse_ms`, `wall_ms`), which differ between any two runs
    /// of any build. `toMermaid`, `toDot` and `toGraphml` carry no
    /// timings and ARE byte-identical.
    #[napi]
    pub fn to_json(&self) -> String {
        cgg::emit::graph_to_string(&self.outcome.graph, OutputFormat::Json)
    }

    /// Render as Graphviz DOT.
    ///
    /// `locations` labels each edge with the caller's file and every
    /// call's line. Off by default.
    #[napi]
    pub fn to_dot(&self, locations: Option<bool>) -> String {
        cgg::emit::graph_to_string_with(
            &self.outcome.graph,
            OutputFormat::Dot,
            OutputFormat::Dot.default_node_ids(),
            locations.unwrap_or(false),
        )
    }

    /// Render as GraphML.
    ///
    /// `locations` adds `site_file` and `site_line` on each edge that is
    /// one call in a real source file. Off by default.
    #[napi]
    pub fn to_graphml(&self, locations: Option<bool>) -> String {
        cgg::emit::graph_to_string_with(
            &self.outcome.graph,
            OutputFormat::Graphml,
            OutputFormat::Graphml.default_node_ids(),
            locations.unwrap_or(false),
        )
    }
}

/// An argument of an async function, converted, or why it could not be.
///
/// napi converts the arguments before it makes the promise, so a failed
/// conversion throws at the call, where a caller awaiting a promise does
/// not look. This conversion never fails; the function returns the error,
/// which rejects the promise.
pub struct Converted<T>(Result<T>);

impl<T: FromNapiValue> FromNapiValue for Converted<T> {
    unsafe fn from_napi_value(
        env: napi::sys::napi_env,
        value: napi::sys::napi_value,
    ) -> Result<Self> {
        // SAFETY: the caller's contract, passed on unchanged.
        let converted = unsafe { T::from_napi_value(env, value) };
        // An option read through a getter that threw leaves its exception
        // pending, which would be thrown at the call: take it, and reject
        // with it.
        let mut pending = false;
        let mut thrown = std::ptr::null_mut();
        // SAFETY: `env` is valid, and both out-pointers outlive the calls.
        let taken = converted.is_err()
            && unsafe {
                napi::sys::napi_is_exception_pending(env, &mut pending)
                    == napi::sys::Status::napi_ok
                    && pending
                    && napi::sys::napi_get_and_clear_last_exception(env, &mut thrown)
                        == napi::sys::Status::napi_ok
            };
        if taken {
            // SAFETY: `thrown` is the live value just taken from `env`.
            let thrown = unsafe { Unknown::from_napi_value(env, thrown)? };
            return Ok(Converted(Err(Error::from(thrown))));
        }
        Ok(Converted(converted))
    }
}

/// Analyze a source tree.
///
/// Accepts one path or several. Returns a promise: the analysis runs on
/// tokio's blocking pool via `spawn_blocking` (napi's `tokio_rt`
/// feature), not on the JS thread, so an event loop stays responsive for
/// the ~130 ms a real tree costs. Verified by counting timer ticks during
/// a run: they keep firing under `analyze` and stop under `analyzeSync`.
///
/// ```js
/// const cgg = require("cgg-callgraphgenerator");
/// const g = await cgg.analyze("./src");
/// console.log(g.toMermaid());
/// ```
///
/// Every mistake in the arguments rejects the promise, a wrongly typed
/// option included; nothing is thrown at the call.
#[napi(
    ts_args_type = "paths: string | Array<string>, options?: AnalyzeOptions | undefined | null"
)]
pub async fn analyze(
    paths: Converted<Either<String, Vec<String>>>,
    options: Converted<Option<AnalyzeOptions>>,
) -> Result<Graph> {
    let options = options.0?;
    let paths = match paths.0? {
        Either::A(p) => vec![p],
        Either::B(v) => v,
    };
    let opts = build_options(paths, options)?;
    // The pipeline is synchronous and CPU-bound; run it off the JS thread.
    let outcome = napi::tokio::task::spawn_blocking(move || cgg::analyze(&opts))
        .await
        .map_err(|e| {
            Error::new(Status::GenericFailure, format!("analysis panicked: {e}"))
        })?
        // `{:#}` so the whole anyhow context chain crosses, not just the
        // outermost message.
        .map_err(|e| Error::new(Status::GenericFailure, format!("{e:#}")))?;
    Ok(Graph {
        outcome: Arc::new(outcome),
    })
}

/// Analyze synchronously. Blocks the JS thread — prefer [`analyze`].
///
/// Here for scripts and CLIs, where blocking is what you want and a
/// promise is ceremony.
#[napi]
pub fn analyze_sync(
    paths: Either<String, Vec<String>>,
    options: Option<AnalyzeOptions>,
) -> Result<Graph> {
    let paths = match paths {
        Either::A(p) => vec![p],
        Either::B(v) => v,
    };
    let opts = build_options(paths, options)?;
    let outcome = cgg::analyze(&opts)
        .map_err(|e| Error::new(Status::GenericFailure, format!("{e:#}")))?;
    Ok(Graph {
        outcome: Arc::new(outcome),
    })
}

/// Options for [`taint_trace_json`] and `Graph.taintTraceJson`. Selectors
/// as the `cgg-taint-trace` binary takes them.
#[napi(object)]
#[derive(Default)]
pub struct TaintTraceOptions {
    /// The directory the graph's paths are relative to (where cgg ran);
    /// for a mermaid graph, the tree to reanalyze. Default `.`.
    pub root: Option<String>,
    /// Source selectors (`pattern[@port]`, `global:`/`literal:`/`public:`
    /// prefixes, `receiver:NAME`), as `--source` takes them.
    pub sources: Option<Vec<String>>,
    /// Sink selectors; `"sql"` or `"sql:write,schema"` selects the SQL
    /// text argument of every call cgg labels as sending SQL (of those
    /// statement groups), and such a finding carries `sql`.
    pub sinks: Option<Vec<String>>,
    /// Sanitizer selectors, as `--sanitizer` takes them; each needs a
    /// rule to apply to.
    pub sanitizers: Option<Vec<String>>,
    /// Path of a JSON rules file.
    pub rules: Option<String>,
    /// A rules document as text, instead of `rules`.
    pub rules_json: Option<String>,
    /// The graph as text (`-t json` or mermaid), instead of a path;
    /// read by `taintTraceJson` only.
    pub graph_text: Option<String>,
    /// Worker threads for a mermaid graph's reanalysis (0 = default).
    pub jobs: Option<f64>,
    /// Trace only these languages (`"python"`, `"javascript"`,
    /// `"typescript"`); default every language the graph holds.
    pub languages: Option<Vec<String>>,
    /// Trace minified or bundled JavaScript too (skipped by default).
    pub include_minified: Option<bool>,
    /// Also report the flows a sanitizer stopped (`report.sanitized`).
    /// Never changes the findings.
    pub report_sanitized: Option<bool>,
    /// Bind no Python method call by name alone (`--no-name-fanout`).
    pub no_name_fanout: Option<bool>,
    /// Follow no graph edge cgg marks with these uncertainty causes
    /// (`--skip-uncertain`: `"name-only"`, `"candidates"`, … or `"all"`).
    pub skip_uncertain: Option<Vec<String>>,
    /// Opt in to the certain-edges pass (`--certain-pass`), which runs when
    /// the first pass hits a lossy cap or does not converge.
    pub certain_pass: Option<bool>,
}

/// The languages `taintTraceJson` traces (`["python", "javascript",
/// "typescript"]`).
#[napi]
pub fn taint_trace_languages() -> Vec<String> {
    cgg_taint_trace::SUPPORTED_LANGUAGES
        .iter()
        .map(|language| language.to_string())
        .collect()
}

/// Run `cgg_taint_trace::trace` and render `{report, format, notes}`.
fn run_taint_trace(
    graph: cgg_taint_trace::GraphSource,
    o: TaintTraceOptions,
) -> Result<String> {
    let rules = match (o.rules, o.rules_json) {
        (Some(_), Some(_)) => {
            return Err(Error::new(
                Status::InvalidArg,
                "pass rules or rulesJson, not both",
            ));
        }
        (Some(p), None) => Some(cgg_taint_trace::RulesSource::Path(p.into())),
        (None, Some(j)) => Some(cgg_taint_trace::RulesSource::Json(j)),
        (None, None) => None,
    };
    let opts = cgg_taint_trace::TraceOptions {
        root: o.root.unwrap_or_else(|| ".".into()).into(),
        sources: o.sources.unwrap_or_default(),
        sinks: o.sinks.unwrap_or_default(),
        sanitizers: o.sanitizers.unwrap_or_default(),
        rules,
        jobs: int_opt("jobs", o.jobs, 0, u32::MAX as i64)?.unwrap_or(0) as usize,
        languages: o.languages.unwrap_or_default(),
        include_minified: o.include_minified.unwrap_or(false),
        report_sanitized: o.report_sanitized.unwrap_or(false),
        no_name_fanout: o.no_name_fanout.unwrap_or(false),
        skip_uncertain: o.skip_uncertain.unwrap_or_default(),
        certain_pass: o.certain_pass.unwrap_or(false),
        ..cgg_taint_trace::TraceOptions::new(graph)
    };
    let outcome = cgg_taint_trace::trace(&opts)
        .map_err(|e| Error::new(Status::GenericFailure, format!("{e:#}")))?;
    let doc = serde_json::json!({
        "report": outcome.report,
        "format": outcome.format.as_str(),
        "notes": outcome.notes,
    });
    serde_json::to_string(&doc)
        .map_err(|e| Error::new(Status::GenericFailure, e.to_string()))
}

/// Trace Python, JavaScript and TypeScript taint over a graph cgg saved
/// (`-t json` or mermaid) at
/// `graph`, or over `options.graphText`. Returns the JSON string
/// `{"report": <cgg.taint.v1>, "format", "notes"}` (`JSON.parse` it).
/// The engine of the `cgg-taint-trace` binary. Synchronous.
#[napi]
pub fn taint_trace_json(
    graph: Option<String>,
    options: Option<TaintTraceOptions>,
) -> Result<String> {
    let mut o = options.unwrap_or_default();
    let source = match (graph, o.graph_text.take()) {
        (Some(p), None) => cgg_taint_trace::GraphSource::Path(p.into()),
        (None, Some(t)) => cgg_taint_trace::GraphSource::Text(t),
        _ => {
            return Err(Error::new(
                Status::InvalidArg,
                "pass exactly one of a graph path or options.graphText",
            ));
        }
    };
    run_taint_trace(source, o)
}

/// The cgg version this module was built from.
#[napi]
pub fn version() -> String {
    cgg_core::CGG_VERSION.to_string()
}

/// Every language id cgg can analyze, in registry order.
#[napi]
pub fn languages() -> Vec<String> {
    cgg::plugin_ids().into_iter().map(str::to_string).collect()
}
