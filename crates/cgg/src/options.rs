//! Analysis options, decoupled from the command line.
//!
//! [`RunOptions`] is what [`crate::analyze`] takes. It carries only the
//! knobs that change what the graph *contains*; everything about where
//! bytes go — `-o`, `-t`, `--metrics`, `--audit-format`, `-q`, `-v`,
//! `--dead-code-report` — stays on [`crate::cli::Cli`] and is consumed
//! by [`crate::emit`].
//!
//! Anything here is a question about the analysis, so every front end
//! (the CLI, Python, Node and the C ABI) needs it; anything left on `Cli` is a question about I/O.

use std::path::PathBuf;

use cgg_core::graph::Confidence;

use crate::rollup::RollupLevel;

/// Everything [`crate::analyze`] needs to decide what the graph contains.
///
/// `Default` mirrors the clap defaults exactly — `hops: -1`,
/// `max_paths: 1000`, `dead_code_confidence: High`, everything else
/// empty or off. `crates/cgg/tests/lib_api.rs` asserts that equivalence
/// against a freshly parsed bare command line, so the two cannot drift.
/// `serde` so the options can cross a boundary that has no Rust types:
/// `crates/cgg-ffi` takes them as a JSON document, which is what lets one
/// C ABI serve every language without gaining a function per flag. Every
/// field is `#[serde(default)]` via the container attribute, so a caller
/// sends only what it wants to change and a *new* field never breaks a
/// caller that predates it.
///
/// `deny_unknown_fields` on purpose: a typo'd key in a hand-written JSON
/// options blob would otherwise be silently ignored, which is the same
/// class of failure as a framework rule naming a verb cgg does not ship.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RunOptions {
    /// Source directories or files to analyze. Must be non-empty unless
    /// [`Self::from_graph`] is set, which replays a saved graph instead.
    pub paths: Vec<PathBuf>,

    /// Callable-name patterns to keep. Regex, or `glob:` prefixed.
    pub filter: Vec<String>,
    /// Resolve one shortest call path from the callable matching this
    /// pattern. Requires [`Self::path_to`]; both must match exactly one
    /// callable. When set, the path replaces `filter` / [`Self::hops`]
    /// as the query. Reference and descriptor-only edges are not
    /// invocation and are not walked.
    pub path_from: Option<String>,
    /// Resolve one shortest call path ending at the callable matching
    /// this pattern. Requires [`Self::path_from`].
    pub path_to: Option<String>,
    /// Git revspec whose changed callables are appended to `filter`. When it
    /// changed none and `filter` is empty, the graph is empty.
    pub since: Option<String>,
    /// Leave out what `since` deleted. By default the callables the diff
    /// removed join the graph, marked `deleted`, with the calls to and from
    /// them marked `removed`.
    pub no_deleted: bool,
    /// Drop callables whose qualified name contains this substring.
    pub exclude_partial: Vec<String>,
    /// Drop callables whose qualified name matches this glob.
    pub exclude_glob: Vec<String>,
    /// Drop callables whose qualified name matches this regex.
    pub exclude_regex: Vec<String>,
    /// Neighborhood depth around each `filter` match. `-1` means no
    /// query at all (emit everything); `0` enumerates full call paths.
    /// A neighborhood shows entry and exit nodes but does not walk through
    /// them.
    pub hops: i32,
    /// Cap on per-match path count in `hops == 0` mode.
    pub max_paths: u32,
    /// Emit the unreferenced-callable report in place of the graph.
    pub report_unreferenced: bool,

    /// Token budget for the rendered graph. `Some(n)` rolls the graph up
    /// to a coarser granularity — and only then — if rendering it at the
    /// current one would exceed `n` estimated tokens. `None` never rolls
    /// up on its own, so a run without it is byte-identical to one from
    /// before the flag existed.
    pub rollup: Option<u64>,
    /// Granularity to roll up to. With [`Self::rollup`] this is the
    /// *floor* the budget search starts from and may coarsen past; on
    /// its own it is applied exactly.
    pub rollup_by: Option<RollupLevel>,
    /// The format [`Self::rollup`]'s budget is measured against.
    ///
    /// The one output format that belongs here rather than on
    /// [`crate::cli::Cli`], and only because of what a token budget is:
    /// a statement about *rendered bytes*. The same graph is 256 KB of
    /// mermaid and 3.8 MB of JSON, so a budget measured against the
    /// wrong renderer is not a budget. Read only when `rollup` is set;
    /// it never decides where output goes or what shape it takes, which
    /// is still entirely `Cli`'s business.
    pub rollup_format: crate::OutputFormat,

    /// How nodes are named in the rendered graph, or `None` for whatever
    /// the format being rendered defaults to (`short` for mermaid).
    ///
    /// This is presentation, and it would live on `Cli` alone but for
    /// `--rollup`: the budget is measured against the *rendered* size, so
    /// the scheme decides how much of the graph survives folding. A run
    /// that measured numbered ids and emitted hashed ones would blow its
    /// own budget by about a third. Same reason `rollup_format` is here.
    ///
    /// It holds the *choice*, not the resolved scheme, because one
    /// analysis can be rendered in several formats — `cgg-ffi` and
    /// `cgg-py` both do — and each of those resolves `None` against its
    /// own format. Storing the resolved value would freeze one format's
    /// default onto every later rendering.
    pub node_ids: Option<cgg_format::NodeIds>,

    /// Annotate mermaid, DOT and GraphML with each call's file and line.
    ///
    /// Presentation, and it would live on `Cli` alone but for `--rollup`:
    /// a location label is larger than a bare arrow, so a budget measured
    /// without it would let the emitted document sail past. JSON ignores
    /// it — that document already carries `site_line` — and the CLI says
    /// so rather than pretending the flag changed the bytes.
    ///
    /// Off by default. An ordinary rendering is byte-identical to one
    /// from before the flag existed.
    pub locations: bool,

    /// Re-query a graph saved by an earlier `-t json` run instead of
    /// walking source.
    ///
    /// The one option here that is not a question about analysis, and it
    /// is here anyway because it decides what the graph *is*. Everything
    /// downstream — `filter`, `hops`, the `exclude_*` family, `rollup` —
    /// applies to the loaded graph exactly as it applies to an analyzed
    /// one. See `crate::replay`.
    pub from_graph: Option<PathBuf>,
    /// Max same-named candidates before a duck-typed method call's
    /// fan-out is dropped. The drop is always recorded.
    pub fanout_cap: u32,

    /// Additional gitignore-syntax ignore file.
    pub ignore_file: Option<PathBuf>,
    /// Skip minified JS/CSS at walk time. Off by default: a bundle is
    /// real source that parses, so removing it from the graph is the
    /// caller's call. See [`cgg_walk::WalkConfig::skip_minified`].
    pub skip_minified: bool,
    /// Directory names removed from the walk's built-in deny list for
    /// this run (`vendor`, `build`, `dist`, …). See
    /// [`cgg_walk::WalkConfig::allow_dirs`]; `--allow-dir` on the CLI.
    /// Empty by default, so the deny list is intact unless the caller
    /// names directories.
    pub allow_dirs: Vec<String>,
    /// Restrict analysis to these language ids.
    pub lang: Vec<String>,
    /// Worker threads. `0` means auto (half the physical cores).
    pub jobs: usize,
    /// Stop after this many milliseconds with an error, using no more CPU.
    /// `None` is no limit. Read between files and between steps, so a run
    /// overshoots by the step it is in. Library-only: a shell has `timeout`.
    pub timeout_ms: Option<u64>,

    /// Add deduplicated leaf nodes for calls into third-party code.
    pub include_external: bool,
    /// Add deduplicated leaf nodes for calls into the standard library.
    pub include_stdlib: bool,
    /// Add over-approximated interface → implementation fan-out edges.
    pub dynamic_dispatch: bool,
    /// Emit edges for functions passed by name as values.
    pub reference_edges: bool,
    /// Bind an unplaced Rust call whose name is unique in the tree, at
    /// `low` confidence (`--guess-unique-names`).
    pub guess_unique_names: bool,
    /// Bind calls written outside every definition (module top level:
    /// script bodies, `if __name__ == "__main__"` blocks) to a synthetic
    /// per-file `<module>` callable, so they become edges instead of
    /// only a count (`metrics.module_level_calls`). Off by default: a run
    /// without it is byte-identical to one from before the flag existed,
    /// and the dead-code analyzer's top-level-invocation rule still
    /// keeps such callees alive. The module scope is one extra
    /// definition per file that has top-level references, marked
    /// `synthetic`, so it never counts as a dead-code candidate.
    pub module_scope_calls: bool,
    /// Emit edges for attribute reads that run code (`x.shape` on a
    /// `@property` getter; Python today). See
    /// [`cgg_resolve::property_edges`]; `--property-edges` on the CLI.
    /// Off by default: a run without it is byte-identical to one from
    /// before the flag existed.
    pub property_edges: bool,
    /// Writer → reader edges through a shared store (react-query keys,
    /// Redux action types; [`cgg_resolve::frameworks::shared_state`]);
    /// `--shared-state-edges` on the CLI. Off by default.
    pub shared_state_edges: bool,
    /// Suppress synthesized `<framework-entry>` nodes. Negative sense
    /// to match the flag; entry nodes are ON by default.
    pub no_entry_nodes: bool,
    /// Mint no test/bench/fuzz harness nodes (`--no-test-entries`); the
    /// cases stay test roots for the dead-code pass.
    pub no_test_entries: bool,
    /// Include the full coverage table in the notices even when nothing
    /// was recognised. Affects only the notice text, never the graph or
    /// [`crate::outcome::RunOutcome::framework_coverage`].
    pub framework_coverage: bool,

    /// Report callables nothing appears to call.
    pub dead_code: bool,
    /// Lowest confidence band to report.
    pub dead_code_confidence: Confidence,
    /// Suppress findings whose qualified name matches.
    pub ignore_names: Vec<String>,
    /// Suppress findings on callables carrying a matching attribute.
    pub ignore_attributes: Vec<String>,
    /// Declared-roots config file. `None` triggers the upward search for
    /// `cgg-deadcode.toml` from the analyzed paths.
    pub roots: Option<PathBuf>,
    /// Produce a baseline config accepting every finding, instead of a
    /// graph. Implies `dead_code`.
    pub write_roots: bool,
    /// Explain why these callables are live. Implies `dead_code`.
    pub why_live: Vec<String>,
    /// Show findings that live in test scope.
    pub include_tests: bool,

    /// `--externals`: inventory the libraries the tree reaches and add one
    /// leaf per library symbol to the graph. `None` = off.
    pub externals: Option<cgg_core::ExternalsSpec>,

    /// Collect per-phase timings. `cgg_core::profile`'s registry is
    /// process-global and accumulates, so a long-lived process would
    /// report the sum of every run so far.
    pub profile: bool,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            paths: Vec::new(),
            filter: Vec::new(),
            path_from: None,
            path_to: None,
            since: None,
            no_deleted: false,
            exclude_partial: Vec::new(),
            exclude_glob: Vec::new(),
            exclude_regex: Vec::new(),
            // -1, not 0: 0 is the "enumerate full paths" mode, so the
            // sentinel for "no query" has to be outside the valid range.
            hops: -1,
            max_paths: 1000,
            report_unreferenced: false,
            rollup: None,
            rollup_by: None,
            rollup_format: crate::OutputFormat::Mermaid,
            node_ids: None,
            locations: false,
            from_graph: None,
            fanout_cap: cgg_resolve::cross_file::DEFAULT_FANOUT_CAP as u32,
            ignore_file: None,
            skip_minified: false,
            allow_dirs: Vec::new(),
            lang: Vec::new(),
            jobs: 0,
            timeout_ms: None,
            include_external: false,
            include_stdlib: false,
            dynamic_dispatch: false,
            reference_edges: false,
            guess_unique_names: false,
            module_scope_calls: false,
            property_edges: false,
            shared_state_edges: false,
            no_entry_nodes: false,
            no_test_entries: false,
            framework_coverage: false,
            dead_code: false,
            dead_code_confidence: Confidence::High,
            ignore_names: Vec::new(),
            ignore_attributes: Vec::new(),
            roots: None,
            write_roots: false,
            why_live: Vec::new(),
            include_tests: false,
            externals: None,
            profile: false,
        }
    }
}

impl RunOptions {
    /// Options for a plain analysis of `paths`, all defaults otherwise.
    pub fn new(paths: Vec<PathBuf>) -> Self {
        Self {
            paths,
            ..Self::default()
        }
    }

    /// Whether this run is in dead-code mode.
    ///
    /// `--why-live` and `--write-roots` are both questions about the
    /// dead-code model, so they turn it on rather than requiring the
    /// caller to remember `dead_code` as well. `write_roots` without it
    /// used to emit an ordinary graph — a silent no-op wearing the
    /// costume of a baseline.
    pub fn dead_mode(&self) -> bool {
        self.dead_code || !self.why_live.is_empty() || self.write_roots
    }

    /// Whether this run asks for a `path_from` → `path_to` witness.
    pub fn path_query(&self) -> bool {
        self.path_from.is_some() || self.path_to.is_some()
    }

    /// Refuse a path query combined with options it would silently
    /// ignore. Checked before any analysis, so a two-minute run does not
    /// end in an error the arguments alone already decided, and checked
    /// here rather than only in clap so Python, Node and the C ABI get
    /// the same answer as the CLI.
    pub fn check_path_query(&self) -> Result<(), String> {
        match (&self.path_from, &self.path_to) {
            (None, None) => return Ok(()),
            (Some(_), None) => {
                return Err("--path-from needs --path-to: the two are a pair".into());
            }
            (None, Some(_)) => {
                return Err("--path-to needs --path-from: the two are a pair".into());
            }
            (Some(_), Some(_)) => {}
        }
        let d = Self::default();
        let mut clash = Vec::new();
        if !self.filter.is_empty() {
            clash.push("--filter");
        }
        if self.since.is_some() {
            clash.push("--since");
        }
        if self.hops != d.hops {
            clash.push("-n/--hops");
        }
        if self.max_paths != d.max_paths {
            clash.push("--max-paths");
        }
        if self.report_unreferenced {
            clash.push("--report-unreferenced");
        }
        if clash.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "--path-from/--path-to is its own query and cannot be combined \
                 with {}; drop one or the other",
                clash.join(", ")
            ))
        }
    }
}

impl From<&crate::cli::Cli> for RunOptions {
    /// Route every `Cli` field to its analysis counterpart, or explicitly
    /// to `_` when it is an I/O concern.
    ///
    /// The pattern below has **no `..` rest**, so adding a field to `Cli`
    /// breaks this function until someone routes it. Field-by-field
    /// `cli.foo` reads would compile while ignoring a new flag.
    fn from(cli: &crate::cli::Cli) -> Self {
        let crate::cli::Cli {
            paths,
            filter,
            path_from,
            path_to,
            since,
            no_deleted,
            exclude_partial,
            exclude_glob,
            exclude_regex,
            hops,
            max_paths,
            report_unreferenced,
            rollup,
            rollup_by,
            from_graph,
            // Read below as `rollup_format` — the budget has to be
            // measured against the renderer that will actually run.
            format,
            // Output-shape only: `--no-graph` suppresses the artifact,
            // it does not change the graph, so `RunOptions` — which is
            // strictly what changes the graph — must not carry it.
            no_graph: _,
            fanout_cap,
            include_tests,
            ignore_file,
            skip_minified,
            // Read below as `allow_dirs` — plural on `RunOptions`, where
            // it lands as a set, singular on `Cli`, where it is one
            // occurrence of a repeatable flag.
            allow_dir,
            jobs,
            lang,
            include_external,
            include_stdlib,
            dynamic_dispatch,
            no_entry_nodes,
            no_test_entries,
            framework_coverage,
            reference_edges,
            guess_unique_names,
            module_scope_calls,
            property_edges,
            shared_state_edges,
            dead_code,
            dead_code_confidence,
            ignore_names,
            ignore_attributes,
            roots,
            write_roots,
            why_live,
            profile,
            externals,

            // Read below as `node_ids` — presentation, except that the
            // `--rollup` budget is measured against the rendering.
            node_ids,
            // Read below as `locations` — presentation, except that the
            // `--rollup` budget is measured against the rendering, and a
            // location label is larger than a bare arrow.
            locations,

            // --- I/O and presentation: consumed by `crate::emit`. ---
            output: _,
            metrics: _,
            audit_format: _,
            dead_code_format: _,
            dead_code_report: _,
            externals_format: _,
            externals_report: _,
            fail_on_dead: _,
            quiet: _,
            verbose: _,

            // --- Accepted for compatibility, no effect. ---
            stack_graphs: _,
            no_update_check: _,
        } = cli;

        Self {
            paths: paths.clone(),
            filter: filter.clone(),
            path_from: path_from.clone(),
            path_to: path_to.clone(),
            since: since.clone(),
            no_deleted: *no_deleted,
            exclude_partial: exclude_partial.clone(),
            exclude_glob: exclude_glob.clone(),
            exclude_regex: exclude_regex.clone(),
            hops: *hops,
            max_paths: *max_paths,
            report_unreferenced: *report_unreferenced,
            rollup: *rollup,
            rollup_by: *rollup_by,
            rollup_format: (*format).into(),
            node_ids: node_ids.map(Into::into),
            locations: *locations,
            from_graph: from_graph.clone(),
            fanout_cap: *fanout_cap,
            ignore_file: ignore_file.clone(),
            skip_minified: *skip_minified,
            allow_dirs: allow_dir.clone(),
            lang: lang.clone(),
            jobs: *jobs,
            timeout_ms: None,
            include_external: *include_external,
            include_stdlib: *include_stdlib,
            dynamic_dispatch: *dynamic_dispatch,
            reference_edges: *reference_edges,
            guess_unique_names: *guess_unique_names,
            module_scope_calls: *module_scope_calls,
            property_edges: *property_edges,
            shared_state_edges: *shared_state_edges,
            no_entry_nodes: *no_entry_nodes,
            no_test_entries: *no_test_entries,
            framework_coverage: *framework_coverage,
            dead_code: *dead_code,
            dead_code_confidence: (*dead_code_confidence).into(),
            ignore_names: ignore_names.clone(),
            ignore_attributes: ignore_attributes.clone(),
            roots: roots.clone(),
            write_roots: *write_roots,
            why_live: why_live.clone(),
            include_tests: *include_tests,
            externals: externals.clone(),
            profile: *profile,
        }
    }
}
