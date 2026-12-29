//! `cgg-taint-trace`: Python, JavaScript and TypeScript source-to-sink
//! taint tracing over a cgg call graph ([`SUPPORTED_LANGUAGES`]).
//!
//! cgg writes the graph; this crate reads it back and follows values
//! through it. The graph may be a `-t json` document or a mermaid diagram
//! cgg wrote, and the source files it names are reparsed from `root`.
//!
//! The library follows cgg's own split. [`trace`] is the whole tool: it
//! reads the graph, the rules and the sources, and returns a
//! [`TraceOutcome`]. It writes nothing, prints nothing and never exits the
//! process, so other programs can call it as they call `cgg::analyze`. The
//! `cgg-taint-trace` binary, the `cgg.taint_trace` Python function and the
//! Node `taintTraceJson` function are front ends over it.
//!
//! ```no_run
//! use cgg_taint_trace::{GraphSource, TraceOptions, trace};
//!
//! let outcome = trace(&TraceOptions {
//!     sources: vec![r"request\.args\.get$".into()],
//!     sinks: vec![r"cursor\.execute$@#0".into()],
//!     ..TraceOptions::new(GraphSource::Path("graph.json".into()))
//! })?;
//! for finding in &outcome.report.findings {
//!     println!("{}:{} {} -> {}", finding.path, finding.line, finding.source, finding.sink);
//! }
//! # Ok::<(), anyhow::Error>(())
//! ```
//!
//! The analysis engine was contributed by Vince Ovando (@cybersharkvin)
//! as cgg PR #29.

mod analysis;
mod mermaid;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use cgg_core::graph::Graph;

pub use analysis::{
    TaintCertainOutcome, TaintCertainPass, TaintFinding, TaintModel, TaintReport,
    TaintSanitizedFlow, TaintSite, TaintSqlSink, TaintStats, TaintStep, TaintStepSite,
    TaintTruncation, render_text,
};

/// The `schema` of the report [`TaintReport`] serializes to.
pub const REPORT_SCHEMA: &str = "cgg.taint.v1";

/// The languages cgg-taint-trace traces, as cgg names them (the graph's
/// `language` ids and [`TraceOptions::languages`]). Files of any other
/// language in the graph are not read; [`TaintReport::languages`] lists
/// the ones a run actually traced.
pub const SUPPORTED_LANGUAGES: &[&str] = &["python", "javascript", "typescript"];

/// Every [`TaintStep::kind`] a trace step can carry.
pub const STEP_KINDS: &[&str] = &analysis::STEP_KINDS;

/// The uncertainty causes [`TraceOptions::skip_uncertain`] accepts (with
/// `all`), as `-t json` writes an edge's `uncertain`.
pub const UNCERTAINTY_CAUSES: &[&str] = &analysis::UNCERTAINTY_CAUSES;

/// The graph schemas [`load_graph`] reads.
pub const GRAPH_SCHEMAS: &[&str] = &["cgg.graph.v2", "cgg.graph.v1"];

/// Where the call graph comes from.
#[derive(Clone, Debug)]
pub enum GraphSource {
    /// A file cgg wrote: `-t json` or mermaid, told apart by content.
    Path(PathBuf),
    /// The text of such a file.
    Text(String),
    /// A graph already in memory, from `cgg::analyze`.
    Graph(Box<Graph>),
}

/// JSON rules (`{"rules": [...], "transforms": [...], "tito": [...], "models": [...]}`).
#[derive(Clone, Debug)]
pub enum RulesSource {
    Path(PathBuf),
    Json(String),
}

/// Which kind of graph [`load_graph`] read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GraphFormat {
    Json,
    Mermaid,
    /// Handed over in memory ([`GraphSource::Graph`]).
    InMemory,
}

impl GraphFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            GraphFormat::Json => "json",
            GraphFormat::Mermaid => "mermaid",
            GraphFormat::InMemory => "in-memory",
        }
    }
}

/// Everything one trace needs. Build with [`TraceOptions::new`] and
/// struct-update syntax; every field but `graph` has a working default.
#[derive(Clone, Debug)]
pub struct TraceOptions {
    pub graph: GraphSource,
    /// The directory the graph's file paths are relative to: the
    /// directory cgg ran in for a JSON graph, the tree to reanalyze for a
    /// mermaid one. Default `.`.
    pub root: PathBuf,
    /// Source selectors (`pattern[@port]`, `global:`/`literal:`/`public:`
    /// prefixes, `receiver:NAME`).
    pub sources: Vec<String>,
    /// Sink selectors (`pattern[@#N|@name|@*]`), or `sql` /
    /// `sql:<group>,…` for the SQL text of the calls cgg labels as sending
    /// SQL.
    pub sinks: Vec<String>,
    /// Sanitizer selectors; need a rule to apply to.
    pub sanitizers: Vec<String>,
    /// Further rules, added to the one `sources`/`sinks` make.
    pub rules: Option<RulesSource>,
    /// Worker threads for the reanalysis a mermaid graph needs (0 = cgg's
    /// default).
    pub jobs: usize,
    /// Languages to trace (`python`, `javascript`, `typescript`); empty
    /// traces every supported language the graph holds.
    pub languages: Vec<String>,
    /// Trace minified or bundled JavaScript too (`name.min.js`, or a line
    /// over `cgg_lang::MINIFIED_LINE_BYTES`). Off by default: such files
    /// are build output, not the code under review.
    pub include_minified: bool,
    /// Also report the flows a sanitizer stopped
    /// ([`TaintReport::sanitized`]), naming the sanitizer. Off by default;
    /// it runs the engine a second time and never changes the findings.
    pub report_sanitized: bool,
    /// Bind no Python method call by name alone. By default a call cgg
    /// left unresolved for want of the receiver's type may reach the
    /// in-tree methods of its name (at most five), but only where the
    /// receiver's value carries a class that dispatches to them; this
    /// turns even that off, to measure what the fan-out contributes.
    pub no_name_fanout: bool,
    /// Follow no graph edge cgg marks with one of these uncertainty causes
    /// ([`UNCERTAINTY_CAUSES`], or `all`; comma-separated lists are split).
    /// Empty by default: every edge is followed, and a `graph` step says
    /// how sure cgg was of it (`TaintStep::confidence`, `uncertain`). Set,
    /// it measures what the guessed edges contribute.
    pub skip_uncertain: Vec<String>,
    /// Opt in to the certain-edges pass. When the first pass (every
    /// edge, by-name fan-out on) hits a lossy cap the graph's edges can
    /// cause or does not converge, a second pass runs over the edges cgg
    /// marks with no uncertainty cause, with no by-name fan-out, and its
    /// findings join the report ([`TaintStats::certain_pass`]). The caps
    /// may have been spent on flows through uncertain edges; the second
    /// pass keeps them from costing a flow over certain ones. Off by
    /// default: where it runs it costs about half again the run's time.
    pub certain_pass: bool,
    /// Test-only: run the certain pass (implies `certain_pass`) even when
    /// the first pass does not call for it (`stats.certain_pass.reason` `forced`), to check that a
    /// complete first pass leaves it nothing to add. Not part of the
    /// supported interface.
    #[doc(hidden)]
    pub force_certain_pass: bool,
    /// Test-only: a fixed budget of unit passes for each fixed point, in
    /// place of the one scaled to the slice, so a small fixture can fall
    /// short of convergence. Not part of the supported interface.
    #[doc(hidden)]
    pub unit_pass_budget: Option<usize>,
}

impl TraceOptions {
    pub fn new(graph: GraphSource) -> Self {
        Self {
            graph,
            root: PathBuf::from("."),
            sources: Vec::new(),
            sinks: Vec::new(),
            sanitizers: Vec::new(),
            rules: None,
            jobs: 0,
            languages: Vec::new(),
            include_minified: false,
            report_sanitized: false,
            no_name_fanout: false,
            skip_uncertain: Vec::new(),
            certain_pass: false,
            force_certain_pass: false,
            unit_pass_budget: None,
        }
    }
}

/// A graph ready to trace, with what loading it had to say.
#[derive(Debug)]
pub struct LoadedGraph {
    pub graph: Graph,
    pub format: GraphFormat,
    /// Facts the reader should know about the input (a version mismatch,
    /// mermaid arrows that matched nothing). Never errors.
    pub notes: Vec<String>,
}

/// What [`trace`] found.
#[derive(Debug)]
pub struct TraceOutcome {
    pub report: TaintReport,
    pub format: GraphFormat,
    pub notes: Vec<String>,
}

/// Trace every rule over the graph. Reads the graph, the rules file and
/// the source files; writes nothing.
pub fn trace(opts: &TraceOptions) -> Result<TraceOutcome> {
    validate(opts)?;
    let rules_text = match &opts.rules {
        None => None,
        Some(RulesSource::Json(text)) => {
            Some(("(inline rules)".to_string(), text.clone()))
        }
        Some(RulesSource::Path(path)) => Some((
            path.display().to_string(),
            fs::read_to_string(path)
                .with_context(|| format!("reading taint rules {}", path.display()))?,
        )),
    };
    let mut loaded = match &opts.graph {
        GraphSource::Graph(graph) => LoadedGraph {
            graph: (**graph).clone(),
            format: GraphFormat::InMemory,
            notes: Vec::new(),
        },
        GraphSource::Path(path) => {
            let text = fs::read_to_string(path)
                .with_context(|| format!("reading graph {}", path.display()))?;
            load_graph(&text, &opts.root, opts.jobs)
                .with_context(|| format!("loading graph {}", path.display()))?
        }
        GraphSource::Text(text) => load_graph(text, &opts.root, opts.jobs)?,
    };
    // A `--since` graph also holds what the diff deleted; data flows only
    // through code that is there.
    loaded.graph.drop_deleted();
    let report = analysis::analyze(
        &loaded.graph,
        &opts.root,
        &opts.sources,
        &opts.sinks,
        &opts.sanitizers,
        rules_text.as_ref().map(|(l, t)| (l.as_str(), t.as_str())),
        &analysis::FileScope::new(&opts.languages, opts.include_minified)?
            .without_name_fanout(opts.no_name_fanout)
            .skipping_uncertain(&opts.skip_uncertain)?
            .with_passes(
                opts.certain_pass,
                opts.force_certain_pass,
                opts.unit_pass_budget,
            ),
        opts.report_sanitized,
    )?;
    Ok(TraceOutcome {
        report,
        format: loaded.format,
        notes: loaded.notes,
    })
}

/// Read a graph cgg wrote, as JSON or mermaid.
///
/// JSON is the graph itself. A mermaid diagram names callables and
/// arrows but no spans or call sites, so `root` is reanalyzed with cgg
/// (Python, JavaScript and TypeScript, every opt-in edge kind on) and only
/// the diagram's arrows are kept as edges. A `--locations` diagram
/// narrows each arrow to the lines it lists. The engine also binds
/// Python module-level names and `from` imports by itself, so a call of that
/// kind is followed whether or not an arrow names it.
pub fn load_graph(text: &str, root: &Path, jobs: usize) -> Result<LoadedGraph> {
    let head = text.trim_start();
    if head.starts_with('{') {
        return load_json(text);
    }
    if mermaid::looks_like_mermaid(text) {
        return mermaid::load(text, root, jobs);
    }
    bail!(
        "not a graph cgg wrote: expected a `-t json` document or a mermaid \
         `flowchart` (dot and graphml are not read)"
    )
}

fn load_json(text: &str) -> Result<LoadedGraph> {
    let doc: serde_json::Value =
        serde_json::from_str(text).context("parsing JSON graph")?;
    let schema = doc.get("schema").and_then(|s| s.as_str()).unwrap_or("");
    if !GRAPH_SCHEMAS.contains(&schema) {
        bail!(
            "unsupported graph schema {schema:?}: expected one of {}",
            GRAPH_SCHEMAS.join(", ")
        );
    }
    let mut notes = Vec::new();
    if let Some(v) = doc.get("cgg_version").and_then(|v| v.as_str())
        && v != cgg_core::CGG_VERSION
    {
        notes.push(format!(
            "graph written by cgg {v}; this is cgg-taint-trace {}",
            cgg_core::CGG_VERSION
        ));
    }
    let graph: Graph = serde_json::from_value(doc).context("reading JSON graph")?;
    if graph.callables.values().any(|c| c.rollup.is_some()) {
        bail!("the graph is rolled up (--rollup): its nodes are groups, not functions");
    }
    Ok(LoadedGraph {
        graph,
        format: GraphFormat::Json,
        notes,
    })
}

/// The errors a half-specified run would otherwise hide.
fn validate(opts: &TraceOptions) -> Result<()> {
    if opts.sources.is_empty() != opts.sinks.is_empty() {
        bail!("taint tracing needs at least one source and one sink");
    }
    if !opts.sanitizers.is_empty() && opts.sources.is_empty() {
        bail!("a sanitizer needs a source and a sink to apply to");
    }
    if opts.sources.is_empty() && opts.rules.is_none() {
        bail!("nothing to trace: give a source and a sink, or a rules file");
    }
    Ok(())
}
