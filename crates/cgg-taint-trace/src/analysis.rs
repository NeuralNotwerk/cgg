//! Demand-driven Python, JavaScript and TypeScript taint analysis over a cgg
//! call graph.
//!
//! Reparses the graph's files once, slices the call graph to the functions a
//! source's data can reach on its way to a sink ([`engine`]), and computes
//! compositional per-function summaries shared by every rule of the run.

mod engine;
mod flow;
mod javascript;
mod python;
mod receivers;
mod sql;

pub use sql::TaintSqlSink;

pub(crate) use engine::STEP_KINDS;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use cgg_core::audit::{AuditUnresolvedCall, UnresolvedReason};
use cgg_core::graph::{
    CallableKind, CallableNode, Confidence, Graph, SyntheticKind, Uncertainty, Via,
};
use cgg_core::ids::{CallableId, FileId};
use cgg_lang::{PluginRegistry, parser::ParserPool};
use regex::Regex;
use serde::Serialize;
use tree_sitter::{Node, Tree};

const MAX_TRACE_STEPS: usize = 64;
const MAX_DYNAMIC_TARGETS: usize = 64;
/// The most in-tree methods a call of unknown receiver type fans out to
/// by name: cgg's own default `--fanout-cap`
/// (`cgg_resolve::cross_file::DEFAULT_FANOUT_CAP`). Past it cgg refuses
/// to guess, and so does the tracer: a guessed hop into one of dozens
/// of same-named methods of unrelated classes, chained, made most of the
/// findings a corpus run reported.
const NAME_FANOUT_CAP: usize = 5;

/// A language this build can parse and lower into shared flow operations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum AnalysisLanguage {
    Python,
    JavaScript,
    TypeScript,
}

impl AnalysisLanguage {
    /// Every language the engine traces, in [`crate::SUPPORTED_LANGUAGES`]
    /// order.
    pub(crate) const ALL: [Self; 3] = [Self::Python, Self::JavaScript, Self::TypeScript];

    pub(crate) fn from_id(id: &str) -> Option<Self> {
        match id {
            "python" => Some(Self::Python),
            "javascript" => Some(Self::JavaScript),
            "typescript" => Some(Self::TypeScript),
            _ => None,
        }
    }

    pub(crate) fn bit(self) -> u8 {
        match self {
            Self::Python => 1 << 0,
            Self::JavaScript => 1 << 1,
            Self::TypeScript => 1 << 2,
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
        }
    }

    fn lower(self, node: Node<'_>) -> flow::Kind {
        match self {
            Self::Python => python::lower(node),
            Self::JavaScript | Self::TypeScript => javascript::lower(node),
        }
    }

    /// Whether the language is a bounded JavaScript-family frontend, so a
    /// construct the frontend does not model is disclosed as a loss.
    fn is_javascript_family(self) -> bool {
        matches!(self, Self::JavaScript | Self::TypeScript)
    }
}

/// Which graph files a run traces: the languages it asked for (every
/// supported one when empty) and whether minified JavaScript is in.
#[derive(Clone, Debug, Default)]
pub(crate) struct FileScope {
    languages: Vec<AnalysisLanguage>,
    include_minified: bool,
    /// Bind no method call by name alone (`--no-name-fanout`).
    no_name_fanout: bool,
    /// Graph edges not followed (`--skip-uncertain`).
    skip_uncertain: UncertainSkip,
    /// Run the certain-edges pass when the first one needs it
    /// (`--certain-pass`).
    certain_pass: bool,
    /// Run the certain-edges pass even when the first pass is complete
    /// (`TraceOptions::force_certain_pass`, test-only).
    force_certain_pass: bool,
    /// A fixed fixed-point budget (`TraceOptions::unit_pass_budget`,
    /// test-only).
    unit_pass_budget: Option<usize>,
}

impl FileScope {
    /// Parses language ids (`python`, `javascript`, `typescript`); an
    /// unknown id is an error rather than a filter that matches nothing.
    pub(crate) fn new(languages: &[String], include_minified: bool) -> Result<Self> {
        let mut parsed = Vec::new();
        for id in languages {
            let Some(language) = AnalysisLanguage::from_id(id) else {
                anyhow::bail!(
                    "unknown taint language {id:?}: expected python, javascript or typescript"
                );
            };
            if !parsed.contains(&language) {
                parsed.push(language);
            }
        }
        Ok(Self {
            languages: parsed,
            include_minified,
            no_name_fanout: false,
            skip_uncertain: UncertainSkip::default(),
            certain_pass: false,
            force_certain_pass: false,
            unit_pass_budget: None,
        })
    }

    /// Turns the certain-edges pass on (`--certain-pass`), or, with
    /// `force`, runs it whether or not the first one needs it.
    pub(crate) fn with_passes(
        mut self,
        certain_pass: bool,
        force_certain_pass: bool,
        unit_pass_budget: Option<usize>,
    ) -> Self {
        self.certain_pass = certain_pass;
        self.force_certain_pass = force_certain_pass;
        self.unit_pass_budget = unit_pass_budget;
        self
    }

    /// Turns the by-name method fan-out off (`--no-name-fanout`).
    pub(crate) fn without_name_fanout(mut self, off: bool) -> Self {
        self.no_name_fanout = off;
        self
    }

    /// Leaves out graph edges cgg marks with the named uncertainty causes
    /// (`--skip-uncertain`: cause names or `all`).
    pub(crate) fn skipping_uncertain(mut self, causes: &[String]) -> Result<Self> {
        self.skip_uncertain = UncertainSkip::new(causes)?;
        Ok(self)
    }

    fn allows(&self, language: AnalysisLanguage) -> bool {
        self.languages.is_empty() || self.languages.contains(&language)
    }
}

/// cgg's own notion of a minified file: the bundlers' `name.min.<ext>`
/// convention, or a line longer than `cgg_lang::MINIFIED_LINE_BYTES` (the
/// bound past which cgg's extractors stop reading value references).
fn is_minified(path: &Path, source: &[u8]) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            [".min.js", ".min.mjs", ".min.cjs"]
                .iter()
                .any(|suffix| name.ends_with(suffix))
        })
        || cgg_lang::longest_line_bytes(source) > cgg_lang::MINIFIED_LINE_BYTES
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

/// Stable, structured result returned to library callers and rendered by the CLI.
#[derive(Clone, Debug, Serialize)]
pub struct TaintReport {
    pub schema: &'static str,
    pub language: &'static str,
    /// The languages the run traced: every one of
    /// [`crate::SUPPORTED_LANGUAGES`] with at least one parsed file, in
    /// that order.
    pub languages: Vec<&'static str>,
    pub findings: Vec<TaintFinding>,
    /// Flows a sanitizer stopped (`report_sanitized` /
    /// `--report-sanitized`); absent unless asked for. Never changes
    /// `findings`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sanitized: Option<Vec<TaintSanitizedFlow>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<TaintModel>,
    pub stats: TaintStats,
    pub limitations: Vec<&'static str>,
}

/// A provenance-bearing library model row loaded with the taint rules.
#[derive(Clone, Debug, Serialize)]
pub struct TaintModel {
    pub kind: &'static str,
    pub selector: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    pub provenance: String,
    /// Empty means the row applies to every supported language.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub languages: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintStats {
    pub python_callables: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub javascript_callables: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub typescript_callables: usize,
    pub sliced_callables: usize,
    pub parsed_files: usize,
    /// JavaScript and TypeScript files left out as minified or bundled
    /// (`name.min.js`, or a line over `cgg_lang::MINIFIED_LINE_BYTES`);
    /// `include_minified` traces them.
    #[serde(skip_serializing_if = "is_zero")]
    pub skipped_minified_files: usize,
    /// Files of a language the run's `languages` filter left out.
    #[serde(skip_serializing_if = "is_zero")]
    pub skipped_language_files: usize,
    pub iterations: usize,
    /// False when the fixed point hit its pass budget; findings may then be
    /// missing flows that further passes would have found.
    pub converged: bool,
    /// True when the fixed point converged and no bounded abstraction
    /// dropped facts. A report with `complete: false` may miss flows.
    pub complete: bool,
    /// Every bounded abstraction that gave way during the run.
    pub truncations: Vec<TaintTruncation>,
    pub registrar_specs: usize,
    pub registered_callables: usize,
    pub registry_returning_callables: usize,
    pub propagated_registry_aliases: usize,
    pub inferred_registry_edges: usize,
    pub inferred_method_edges: usize,
    pub inferred_dispatch_edges: usize,
    /// Graph edges left out because cgg marks them with an uncertainty
    /// cause the run's `skip_uncertain` names.
    #[serde(skip_serializing_if = "is_zero")]
    pub skipped_uncertain_edges: usize,
    /// The certain-edges pass: whether it ran and what it added. Absent
    /// unless the run asked for the pass (`certain_pass`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub certain_pass: Option<TaintCertainPass>,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintTruncation {
    /// Which bounded abstraction gave way.
    pub cap: &'static str,
    /// True when facts were dropped, so flows may be missing; false when they
    /// were merged under a coarser key, so findings may be spurious.
    pub lossy: bool,
    /// How many times it happened during the run. Authoritative; the
    /// callables and sites below are bounded examples.
    pub events: u64,
    /// Up to three callables the cap gave way in, first seen first. Omitted
    /// when the cap fired outside any callable, which leaves the scope
    /// unknown.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub callables: Vec<String>,
    /// Up to three example sites, first seen first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<TaintSite>,
}

/// One place a bounded abstraction gave way.
#[derive(Clone, Debug, Serialize)]
pub struct TaintSite {
    pub path: String,
    pub line: u32,
    /// Byte offset of the node, so two sites on one line stay distinct.
    pub byte: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct TaintFinding {
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    pub source: String,
    pub sink: String,
    pub callable: String,
    pub path: String,
    pub line: u32,
    /// True when every call hop of the flow is certain: a graph edge cgg
    /// marks with no uncertainty cause (`TaintStep::uncertain` absent), or
    /// a `registry` or `tracer` binding; never a by-name (`name`) hop.
    /// Judged over the whole flow, steps a long trace leaves out included.
    /// A finding of the certain pass ([`TaintCertainPass`]) always is.
    pub certain_path: bool,
    /// For a `sql` sink: the SQL call reached, its library and statement
    /// groups. Absent for every other sink.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sql: Option<TaintSqlSink>,
    pub trace: Vec<TaintStep>,
}

/// The second, certain-edges pass ([`TaintStats::certain_pass`]): the
/// engine run again over the graph edges cgg marks with no uncertainty
/// cause, with no by-name method fan-out, when the run asked for it
/// (`certain_pass`) and the first pass gave up facts. Its findings join the first pass's: a flow both found (same rule,
/// source and sink selectors, callable, path, line and source site, the
/// trace's first step) is reported with this pass's trace, and a flow
/// only it found is added.
#[derive(Clone, Debug, Serialize)]
pub struct TaintCertainPass {
    /// Whether the pass ran.
    pub ran: bool,
    /// Why it ran or did not: `first-pass-incomplete` (a lossy cap the
    /// graph's edges can cause gave way, or the fixed point ran out of
    /// passes), `first-pass-complete`, `first-pass-certain` (the first pass
    /// already followed only certain edges with no by-name fan-out), or
    /// `forced` (a test-only switch).
    pub reason: &'static str,
    /// What the pass did; absent when it did not run.
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<TaintCertainOutcome>,
}

/// What a certain-edges pass that ran did ([`TaintCertainPass::outcome`]).
#[derive(Clone, Debug, Serialize)]
pub struct TaintCertainOutcome {
    /// Findings the pass made.
    pub findings: usize,
    /// Of those, the ones the first pass did not make: added to the report.
    pub added_findings: usize,
    /// Of those, the ones the first pass made too: reported with this
    /// pass's trace instead.
    pub certain_traces: usize,
    /// Graph edges this pass left out as uncertain.
    pub skipped_uncertain_edges: usize,
    pub sliced_callables: usize,
    pub iterations: usize,
    pub converged: bool,
    /// The pass's own completeness: converged, and no lossy cap gave way.
    pub complete: bool,
    /// The bounded abstractions that gave way in this pass.
    pub truncations: Vec<TaintTruncation>,
}

/// A flow from a source to a sink that a sanitizer stopped: what a finding
/// would have been without the sanitizer.
#[derive(Clone, Debug, Serialize)]
pub struct TaintSanitizedFlow {
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provenance: Option<String>,
    pub source: String,
    pub sink: String,
    /// The sanitizer selector that stopped the flow (the first one, when
    /// several lie on it).
    pub sanitizer: String,
    /// Where it applied; absent when the trace was cut short before it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sanitizer_site: Option<TaintStepSite>,
    pub callable: String,
    pub path: String,
    pub line: u32,
    /// The flow, its `sanitizer` step included.
    pub trace: Vec<TaintStep>,
}

/// One place in a trace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TaintStepSite {
    pub callable: String,
    pub path: String,
    pub line: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TaintStep {
    pub callable: String,
    pub path: String,
    pub line: u32,
    /// What the step did, in words.
    pub operation: String,
    /// What the step did, as one of [`crate::STEP_KINDS`]: `source`,
    /// `argument`, `return`, `call-return`, `response`, `mutation`,
    /// `model`, `template`, `constructor-store`, `sanitizer` or `sink`.
    pub kind: &'static str,
    /// On a call hop (`argument`, `call-return`, `mutation`): how the
    /// tracer found the callee. `graph` is an edge of cgg's graph at the
    /// call; `name` is the tracer's by-name method fan-out and `registry`
    /// its callable-mapping inference, neither in cgg's graph; `tracer` is
    /// its own resolution of a function value, import or class with no
    /// edge at the call. Absent on other steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binding: Option<&'static str>,
    /// On a `graph` call hop: the confidence cgg gave the edge (`high`,
    /// `medium`, `low`). Absent on other steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<&'static str>,
    /// On a `graph` call hop below `high`: why cgg is not sure of the edge,
    /// when it knows (`name-only`, `candidates`, `guessed-type`, … as
    /// `-t json` writes `uncertain`). Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncertain: Option<&'static str>,
}

/// Render the human-readable report the CLI writes for `--taint-format text`.
pub fn render_text(report: &TaintReport, out: &mut dyn Write) -> io::Result<()> {
    let callables = report.stats.python_callables
        + report.stats.javascript_callables
        + report.stats.typescript_callables;
    let language = if report.language == "python" {
        "Python"
    } else {
        "supported"
    };
    writeln!(
        out,
        "cgg taint report: {} finding(s), {} of {} {} callable(s) sliced, {} iteration(s)",
        report.findings.len(),
        report.stats.sliced_callables,
        callables,
        language,
        report.stats.iterations,
    )?;
    for finding in &report.findings {
        writeln!(
            out,
            "\n{}:{}: [{}] {} -> {} [{}]",
            finding.path,
            finding.line,
            finding.rule,
            finding.source,
            finding.sink,
            finding.callable
        )?;
        if let Some(sql) = &finding.sql {
            writeln!(
                out,
                "  SQL call: {} {}, {}{}",
                sql.library,
                sql.callee,
                if sql.groups.is_empty() {
                    "no statement group".to_string()
                } else {
                    sql.groups.join(", ")
                },
                if sql.groups_inferred {
                    " (inferred from the function's name)"
                } else {
                    ""
                }
            )?;
        }
        for step in &finding.trace {
            writeln!(
                out,
                "  {}:{}  {}  ({})",
                step.path, step.line, step.operation, step.callable
            )?;
        }
    }
    if report.findings.is_empty() {
        writeln!(out, "  (no selected source reaches a selected sink)")?;
    }
    if let Some(sanitized) = &report.sanitized {
        writeln!(out, "\nFlows a sanitizer stopped: {}", sanitized.len())?;
        for flow in sanitized {
            writeln!(
                out,
                "\n{}:{}: [{}] {} -> {} [{}] stopped by {}",
                flow.path,
                flow.line,
                flow.rule,
                flow.source,
                flow.sink,
                flow.callable,
                flow.sanitizer
            )?;
            for step in &flow.trace {
                writeln!(
                    out,
                    "  {}:{}  {}  ({})",
                    step.path, step.line, step.operation, step.callable
                )?;
            }
        }
    }
    if !report.stats.truncations.is_empty() {
        writeln!(out, "\nBounded abstractions that gave way:")?;
        for truncation in &report.stats.truncations {
            let kind = if truncation.lossy {
                "lossy: facts dropped, flows may be missing"
            } else {
                "widening: facts merged, findings may be spurious"
            };
            writeln!(
                out,
                "  {} ({}), {} event(s)",
                truncation.cap, kind, truncation.events
            )?;
            if truncation.callables.is_empty() {
                writeln!(out, "    callable: unknown (outside any callable)")?;
            }
            for callable in &truncation.callables {
                writeln!(out, "    callable: {callable}")?;
            }
            for site in &truncation.sites {
                writeln!(
                    out,
                    "    at {}:{} (byte {})",
                    site.path, site.line, site.byte
                )?;
            }
        }
    }
    if let Some(pass) = &report.stats.certain_pass
        && let Some(outcome) = &pass.outcome
    {
        writeln!(
            out,
            "\nCertain-edges pass ({}): {} finding(s), {} added, {} reported with its trace",
            pass.reason, outcome.findings, outcome.added_findings, outcome.certain_traces
        )?;
    }
    writeln!(out, "\nCoverage: {}", report.limitations.join("; "))
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Port {
    Return,
    Any,
    Index(usize),
    Name(String),
}

/// Only a fully anchored, literal ASCII name can bypass regex matching.
/// Compile first so the regex engine still owns validation and size limits.
#[derive(Debug)]
enum NamePattern {
    Exact(Box<str>),
    Other(Regex),
}

impl NamePattern {
    fn new(pattern: &str) -> Result<Self, regex::Error> {
        let regex = Regex::new(pattern)?;
        if let Some(body) = pattern.strip_prefix('^').and_then(|s| s.strip_suffix('$')) {
            if body.split(r"\.").all(|part| {
                !part.is_empty()
                    && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
            }) {
                return Ok(Self::Exact(body.replace(r"\.", ".").into_boxed_str()));
            }
        }
        Ok(Self::Other(regex))
    }

    #[inline]
    fn is_match(&self, name: &str) -> bool {
        match self {
            Self::Exact(expected) => name == expected.as_ref(),
            Self::Other(regex) => regex.is_match(name),
        }
    }
}

#[derive(Debug)]
struct Selector {
    raw: String,
    pattern: NamePattern,
    port: Port,
    global: bool,
    literal: bool,
    /// `public:` — the selector only matches the library's public API:
    /// top-level functions and methods with no `_`-private segment in
    /// their name, outside test code. Parameter sources only.
    public: bool,
    /// `receiver:NAME` (or a rules file's receiver object): request data a
    /// framework puts on a handler method's receiver. Sources only; it
    /// matches no call name.
    receiver: Option<std::rc::Rc<receivers::ReceiverSpec>>,
    /// `?#N=REGEX` / `?NAME=REGEX`: the call matches only when that
    /// argument is a string literal the regex matches.
    args: Option<ArgFilter>,
    /// `sql` / `sql:<group>,…` (sinks only): the SQL text argument of
    /// every call cgg labels as sending SQL, of the groups selected
    /// (`sql::SqlFilter`). It matches no call name.
    sql: Option<sql::SqlFilter>,
}

impl Selector {
    fn parse(raw: &str, source: bool) -> Result<Self> {
        if !source && let Some(filter) = sql::SqlFilter::parse(raw)? {
            return Ok(Self {
                raw: raw.to_string(),
                pattern: NamePattern::Exact("".into()),
                port: Port::Any,
                global: false,
                literal: false,
                public: false,
                receiver: None,
                args: None,
                sql: Some(filter),
            });
        }
        if let Some(name) = raw.strip_prefix("receiver:") {
            if !source {
                bail!(
                    "invalid taint selector {raw:?}: `receiver:` selects request data on a \
                     handler's receiver, so it is a source only"
                );
            }
            let Some(spec) = receivers::builtin(name) else {
                bail!(
                    "unknown receiver source {raw:?}: the built-in ones are {}; a rules \
                     file can define its own",
                    receivers::builtin_names()
                        .iter()
                        .map(|name| format!("receiver:{name}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            };
            return Ok(Self::receiver(raw, spec));
        }
        let (public, rest) = match raw.strip_prefix("public:") {
            Some(rest) => (true, rest),
            None => (false, raw),
        };
        let (global, literal, selector) =
            if let Some(pattern) = rest.strip_prefix("global:") {
                (true, false, pattern)
            } else if let Some(pattern) = rest.strip_prefix("literal:") {
                (false, true, pattern)
            } else {
                (false, false, rest)
            };
        let default = if source { Port::Return } else { Port::Any };
        let (selector, args) = if global || literal {
            (selector, None)
        } else {
            split_arg_filter(selector, raw)?
        };
        let (pattern, port) = if global || literal {
            (selector, default)
        } else {
            split_port(selector, default)?
        };
        if args.is_some() && (public || (source && port != Port::Return)) {
            bail!(
                "invalid taint selector {raw:?}: an argument filter (`?#N=` or \
                 `?NAME=`) constrains a call, so a source taking one selects the \
                 call's result (@return) and takes no `public:` prefix"
            );
        }
        if pattern.is_empty() {
            bail!("empty taint selector in {raw:?}");
        }
        if public && (!source || global || literal || port == Port::Return) {
            bail!(
                "invalid taint selector {raw:?}: `public:` selects the parameters of \
                 public functions as a source, so it takes a parameter port (@*, @#N \
                 or a name) and no other prefix"
            );
        }
        Ok(Self {
            raw: raw.to_string(),
            pattern: NamePattern::new(pattern)
                .with_context(|| format!("invalid taint selector regex {pattern:?}"))?,
            port,
            global,
            literal,
            public,
            receiver: None,
            args,
            sql: None,
        })
    }

    /// A receiver source shown as `raw` (`receiver:NAME`).
    fn receiver(raw: &str, spec: receivers::ReceiverSpec) -> Self {
        Self {
            raw: raw.to_string(),
            pattern: NamePattern::Exact("".into()),
            port: Port::Return,
            global: false,
            literal: false,
            public: false,
            receiver: Some(std::rc::Rc::new(spec)),
            args: None,
            sql: None,
        }
    }

    /// Whether the call's written arguments pass the selector's argument
    /// filter; `literals` is `None` only when no selector of the run has one.
    #[inline]
    fn admits(&self, literals: Option<&CallLiterals>) -> bool {
        admits(&self.args, literals)
    }

    /// Whether the selector can match a definition rather than only a call:
    /// one with an argument filter names calls with a given literal.
    fn matches_definition(&self, name: &str) -> bool {
        self.args.is_none() && self.matches_callable(name)
    }

    fn matches<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> bool {
        !self.global
            && !self.literal
            && self.receiver.is_none()
            && self.sql.is_none()
            && names.into_iter().any(|name| self.pattern.is_match(name))
    }

    fn matches_callable(&self, name: &str) -> bool {
        !self.global
            && !self.literal
            && self.receiver.is_none()
            && self.sql.is_none()
            && self.pattern.is_match(name)
    }

    #[cfg(test)]
    fn matches_global(&self, access: &str) -> bool {
        self.global && self.pattern.is_match(access)
    }
}

#[derive(Debug)]
struct SanitizerSelector {
    raw: String,
    pattern: NamePattern,
    port: Port,
    args: Option<ArgFilter>,
}

impl SanitizerSelector {
    fn parse(raw: &str) -> Result<Self> {
        let (selector, args) = split_arg_filter(raw, raw)?;
        let (pattern, port) = split_port(selector, Port::Return)?;
        if pattern.is_empty() {
            bail!("empty taint sanitizer selector in {raw:?}");
        }
        Ok(Self {
            raw: raw.to_string(),
            pattern: NamePattern::new(pattern)
                .with_context(|| format!("invalid taint sanitizer regex {pattern:?}"))?,
            port,
            args,
        })
    }

    fn matches<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> bool {
        names.into_iter().any(|name| self.pattern.is_match(name))
    }

    #[inline]
    fn admits(&self, literals: Option<&CallLiterals>) -> bool {
        admits(&self.args, literals)
    }
}

/// Which written argument an argument filter reads.
#[derive(Clone, Debug, Eq, PartialEq)]
enum ArgSlot {
    /// The Nth positional argument as written, counted from 0; a method's
    /// receiver is not an argument.
    Index(usize),
    /// A keyword argument (`f(name="…")`, Python only).
    Name(String),
}

/// `?#N=REGEX` or `?NAME=REGEX` after a call selector: the call matches
/// only when that argument is a string literal (no interpolation) the
/// regex matches. Any other argument, or a missing one, never matches.
#[derive(Debug)]
struct ArgFilter {
    slot: ArgSlot,
    pattern: Regex,
}

impl ArgFilter {
    fn admits(&self, literals: &CallLiterals) -> bool {
        let text = match &self.slot {
            ArgSlot::Index(index) => literals.positional.get(*index),
            ArgSlot::Name(name) => literals
                .named
                .iter()
                .find(|(written, _)| written == name)
                .map(|(_, text)| text),
        };
        text.and_then(Option::as_deref)
            .is_some_and(|text| self.pattern.is_match(text))
    }
}

fn admits(filter: &Option<ArgFilter>, literals: Option<&CallLiterals>) -> bool {
    match filter {
        None => true,
        Some(filter) => literals.is_some_and(|literals| filter.admits(literals)),
    }
}

/// Splits `SELECTOR?#N=REGEX` / `SELECTOR?NAME=REGEX` at the first `?`
/// followed by `#digits=` or an identifier and `=`. A `?` that is a regex
/// quantifier stays part of the selector; everything after the `=` is the
/// argument regex, `?` included.
fn split_arg_filter<'r>(
    selector: &'r str,
    raw: &str,
) -> Result<(&'r str, Option<ArgFilter>)> {
    for (at, _) in selector.match_indices('?') {
        let rest = &selector[at + 1..];
        let Some((slot, pattern)) = rest.split_once('=') else {
            continue;
        };
        let slot = if let Some(digits) = slot.strip_prefix('#') {
            match digits.parse::<usize>() {
                Ok(index) if digits.bytes().all(|b| b.is_ascii_digit()) => {
                    ArgSlot::Index(index)
                }
                _ => continue,
            }
        } else if !slot.is_empty()
            && !slot.starts_with(|c: char| c.is_ascii_digit())
            && slot.chars().all(|c| c == '_' || c.is_ascii_alphanumeric())
        {
            ArgSlot::Name(slot.to_string())
        } else {
            continue;
        };
        let pattern = Regex::new(pattern).with_context(|| {
            format!("invalid argument regex {pattern:?} in taint selector {raw:?}")
        })?;
        return Ok((&selector[..at], Some(ArgFilter { slot, pattern })));
    }
    Ok((selector, None))
}

/// The string literals a call writes as arguments, by position and by
/// keyword; `None` where the argument is anything else. Positions after a
/// `*args`/`...spread` are unknown and left out.
#[derive(Debug, Default)]
pub(crate) struct CallLiterals {
    positional: Vec<Option<String>>,
    named: Vec<(String, Option<String>)>,
}

impl CallLiterals {
    pub(crate) fn of(call: Node<'_>, source: &[u8]) -> Self {
        let mut literals = Self::default();
        let Some(arguments) = call.child_by_field_name("arguments") else {
            return literals;
        };
        if !matches!(arguments.kind(), "argument_list" | "arguments") {
            return literals;
        }
        let mut open = true;
        let mut cursor = arguments.walk();
        for argument in arguments.named_children(&mut cursor) {
            match argument.kind() {
                "comment" => {}
                "keyword_argument" => {
                    let name = argument
                        .child_by_field_name("name")
                        .and_then(|name| name.utf8_text(source).ok());
                    if let Some(name) = name {
                        let text = argument
                            .child_by_field_name("value")
                            .and_then(|value| string_literal_text(value, source));
                        literals.named.push((name.to_string(), text));
                    }
                }
                "list_splat" | "dictionary_splat" | "spread_element" => open = false,
                _ if open => literals
                    .positional
                    .push(string_literal_text(argument, source)),
                _ => {}
            }
        }
        literals
    }
}

/// The text of a plain string literal (Python `"…"`, implicitly
/// concatenated `"a" "b"`; JavaScript/TypeScript `"…"`, `'…'`, a template
/// with no substitution), escape sequences as written; `None` for any
/// other expression, an f-string with a field or a template with `${}`.
fn string_literal_text(node: Node<'_>, source: &[u8]) -> Option<String> {
    match node.kind() {
        "string" | "template_string" => {
            let mut text = String::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                match child.kind() {
                    "string_content" | "string_fragment" | "escape_sequence" => {
                        text.push_str(child.utf8_text(source).ok()?);
                    }
                    "string_start" | "string_end" => {}
                    _ => return None,
                }
            }
            Some(text)
        }
        "concatenated_string" => {
            let mut text = String::new();
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                text.push_str(&string_literal_text(child, source)?);
            }
            Some(text)
        }
        _ => None,
    }
}

/// Splits `REGEX@PORT`. A suffix that cannot be a port stays part of the
/// regex (`a@(b|c)`), but one that names a port shape (`#N`, `*`) and is
/// malformed is an error rather than a silently impossible pattern.
fn split_port(raw: &str, default: Port) -> Result<(&str, Port)> {
    let Some((pattern, suffix)) = raw.rsplit_once('@') else {
        return Ok((raw, default));
    };
    if let Some(port) = parse_port(suffix) {
        return Ok((pattern, port));
    }
    if suffix.starts_with('#') {
        bail!("invalid taint port @{suffix} in {raw:?}: expected @#N with N >= 0");
    }
    Ok((raw, default))
}

fn parse_port(raw: &str) -> Option<Port> {
    match raw {
        "return" => Some(Port::Return),
        "*" => Some(Port::Any),
        _ if raw.strip_prefix('#').is_some() => raw
            .strip_prefix('#')
            .and_then(|n| n.parse().ok())
            .map(Port::Index),
        _ if !raw.is_empty()
            && raw.chars().all(|c| c == '_' || c.is_ascii_alphanumeric()) =>
        {
            Some(Port::Name(raw.to_string()))
        }
        _ => None,
    }
}

struct ParsedFile {
    language: AnalysisLanguage,
    path: String,
    source: Vec<u8>,
    tree: Tree,
    /// The calls cgg labels as sending SQL, by the call's byte span; read
    /// only when a `sql` sink is selected (empty otherwise).
    sql_sites: HashMap<(usize, usize), std::rc::Rc<sql::SqlSite>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ParamKind {
    Normal,
    VarArgs,
    KwArgs,
}

#[derive(Clone, Debug)]
struct ParamSpec {
    name: String,
    kind: ParamKind,
    default: Option<(usize, usize)>,
    annotation: Option<String>,
    /// A JavaScript/TypeScript destructuring parameter (`{ a }`, `[a]`):
    /// the pattern's span. The parameter then has a synthetic name (no
    /// access-path characters), and the engine binds the pattern's names
    /// from that name's value once the arguments and defaults are in.
    pattern: Option<(usize, usize)>,
    /// A TypeScript parameter property (`constructor(private x: T)`), which
    /// the constructor also stores as `this.x`.
    property: bool,
}

#[derive(Clone, Debug)]
struct Decorator {
    text: String,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug)]
struct Function {
    id: CallableId,
    file: FileId,
    start: usize,
    end: usize,
    params: Vec<String>,
    specs: Vec<ParamSpec>,
    decorators: Vec<Decorator>,
    class: Option<String>,
    parent: Option<CallableId>,
    stub: bool,
}

/// Whether a callable is code written in the tree: a real definition, or
/// a closure cgg minted for a callback handed to a registrar or test block
/// (`handler_at_<line>`, `SyntheticKind::Closure`), which has a real span.
/// Entries, exit leaves and generated members have no body to evaluate. A
/// graph from before `synthetic_kind` reads a synthetic closure by its kind.
fn is_source_code(callable: &CallableNode) -> bool {
    !callable.synthetic
        || match callable.synthetic_kind {
            Some(kind) => kind == SyntheticKind::Closure,
            None => callable.kind == CallableKind::Closure,
        }
}

#[derive(Clone, Debug)]
struct FunctionNode {
    start: usize,
    end: usize,
    name: String,
    specs: Vec<ParamSpec>,
    decorators: Vec<Decorator>,
    class: Option<String>,
    parent: Option<(usize, usize)>,
    stub: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct RegistrarSpec {
    registrar: String,
    registry: String,
    parameter: usize,
    slot: usize,
    offset: usize,
}

#[derive(Clone, Copy, Debug, Default)]
struct DynamicEdgeStats {
    registrar_specs: usize,
    registered_callables: usize,
    registry_returning_callables: usize,
    propagated_registry_aliases: usize,
    inferred_registry_edges: usize,
    inferred_method_edges: usize,
    inferred_dispatch_edges: usize,
}

/// Analyze Python, JavaScript and TypeScript value flow from selected source
/// ports to selected sink ports.
///
/// Callable selector syntax is `REGEX[@PORT]`. Source ports default to
/// `return`; sink ports default to `*`. Ports are `return`, `*`, `#N`, a
/// parameter name, or `self` for a method receiver. `global:REGEX` selects
/// reads (sources) or writes (sinks) of matching access paths, and
/// `literal:REGEX` selects string literals (sources) or string-building
/// expressions whose literal text matches (sinks). The command-line selectors
/// form the rule `default`; `rules` adds every rule of a JSON rules file.
#[allow(clippy::too_many_arguments)]
pub(crate) fn analyze(
    graph: &Graph,
    root: &Path,
    source_specs: &[String],
    sink_specs: &[String],
    sanitizer_specs: &[String],
    rules: Option<(&str, &str)>,
    scope: &FileScope,
    report_sanitized: bool,
) -> Result<TaintReport> {
    // Counts from an earlier run on this thread must not leak into this one.
    engine::take_cap_events();
    let mut rules =
        engine::RuleSet::load(source_specs, sink_specs, sanitizer_specs, rules)?;

    let want_sql = rules.has_sql_sinks();
    let registry = PluginRegistry::with_v1_plugins();
    let pool = ParserPool::new(&registry);
    let mut files = HashMap::new();
    let mut defs_by_file: HashMap<FileId, Vec<FunctionNode>> = HashMap::new();

    let mut skipped_minified_files = 0;
    let mut skipped_language_files = 0;
    for file in graph.files.values() {
        let Some(language) = AnalysisLanguage::from_id(&file.language) else {
            continue;
        };
        if !scope.allows(language) {
            skipped_language_files += 1;
            continue;
        }
        let on_disk = root.join(&file.path);
        let source = fs::read(&on_disk).with_context(|| {
            format!("reading {} for taint analysis", on_disk.display())
        })?;
        if language.is_javascript_family()
            && !scope.include_minified
            && is_minified(&file.path, &source)
        {
            skipped_minified_files += 1;
            continue;
        }
        let parsed = pool
            .parse_file(language.id(), Some(&file.path), &source)
            .with_context(|| {
                format!("parsing {} for taint analysis", file.path.display())
            })?;
        if language.is_javascript_family()
            && javascript::has_unsupported(parsed.tree.root_node())
        {
            engine::note(engine::Cap::UnsupportedConstruct);
        }
        let mut defs = Vec::new();
        match language {
            AnalysisLanguage::Python => {
                collect_functions(
                    parsed.tree.root_node(),
                    &source,
                    None,
                    None,
                    &mut defs,
                );
            }
            AnalysisLanguage::JavaScript | AnalysisLanguage::TypeScript => {
                javascript::collect_functions(
                    parsed.tree.root_node(),
                    &source,
                    None,
                    None,
                    &mut defs,
                );
            }
        }
        defs_by_file.insert(file.id, defs);
        let sql_sites = if want_sql {
            sql::file_sites(
                &registry,
                language,
                file.id,
                &file.path,
                &parsed.tree,
                &source,
            )
        } else {
            HashMap::new()
        };
        files.insert(
            file.id,
            ParsedFile {
                language,
                path: file.path.display().to_string(),
                source,
                tree: parsed.tree,
                sql_sites,
            },
        );
    }

    let mut functions = HashMap::new();
    let mut parents = HashMap::new();
    for callable in graph.callables.values().filter(|callable| {
        AnalysisLanguage::from_id(&callable.language).is_some()
            && is_source_code(callable)
    }) {
        let Some(defs) = defs_by_file.get(&callable.file) else {
            continue;
        };
        let language = files[&callable.file].language;
        let best = defs
            .iter()
            .filter(|definition| {
                language != AnalysisLanguage::Python
                    || definition.name == callable.simple_name
            })
            .filter(|definition| {
                let callable_start = callable.start_byte as usize;
                let callable_end = callable.end_byte as usize;
                (callable_start <= definition.start && definition.end <= callable_end)
                    // A JavaScript or TypeScript callable strictly inside a
                    // definition is not that definition: a method an
                    // interface declares has no body, and is no second name
                    // for the function around it.
                    || (language == AnalysisLanguage::Python
                        && definition.start <= callable_start
                        && callable_end <= definition.end)
            })
            .min_by_key(|definition| {
                if language == AnalysisLanguage::Python {
                    definition.end - definition.start
                } else {
                    // Graph spans sometimes include a declaration wrapper.
                    // An inner function must not replace the enclosing body.
                    definition.start.abs_diff(callable.start_byte as usize)
                        + definition.end.abs_diff(callable.end_byte as usize)
                }
            });
        if let Some(def) = best {
            if let Some(parent) = def.parent {
                parents.insert(callable.id, (callable.file, parent));
            }
            functions.insert(
                callable.id,
                Function {
                    id: callable.id,
                    file: callable.file,
                    start: def.start,
                    end: def.end,
                    params: def.specs.iter().map(|spec| spec.name.clone()).collect(),
                    specs: def.specs.clone(),
                    decorators: def.decorators.clone(),
                    class: def.class.clone(),
                    parent: None,
                    stub: def.stub,
                },
            );
        }
    }
    let by_span = span_owners(graph, &functions, |function| {
        (function.file, function.start, function.end)
    });
    for (file, defs) in &defs_by_file {
        if files[file].language.is_javascript_family()
            && defs
                .iter()
                .any(|def| !by_span.contains_key(&(*file, def.start, def.end)))
        {
            engine::note(engine::Cap::MissingGraphCallable);
        }
    }
    for (id, (file, (start, end))) in parents {
        let parent = by_span.get(&(file, start, end)).copied();
        if let Some(function) = functions.get_mut(&id) {
            function.parent = parent;
        }
    }

    let first = trace_pass(
        graph,
        &files,
        &functions,
        &rules,
        &scope.skip_uncertain,
        !scope.no_name_fanout,
        scope.unit_pass_budget,
    );
    let truncations = truncations_from(engine::take_cap_events());
    let lossy = truncations.iter().any(|truncation| truncation.lossy);
    // The sanitized-flow pass is a second run whose sanitizers mark what
    // they stop instead of dropping it, over the first pass's edges. The
    // findings and every count above come from the first run alone, so
    // asking for it changes none.
    let sanitized = if !report_sanitized {
        None
    } else if !rules.has_sanitizers() {
        Some(Vec::new())
    } else {
        rules.mark_sanitized = true;
        let marked = engine::run(
            graph,
            &files,
            &functions,
            &first.edges,
            &rules,
            &first.inferred,
            scope.unit_pass_budget,
        );
        rules.mark_sanitized = false;
        engine::take_cap_events();
        Some(marked.sanitized)
    };
    let models = rules.model_catalog();
    let dynamic_stats = first.dynamic_stats;
    let skipped_uncertain_edges = first.skipped_uncertain_edges;
    let outcome = first.outcome;
    let mut findings = outcome.findings;
    // The certain-edges pass. A lossy cap the first pass hit may have been
    // spent on flows through uncertain edges and dropped a flow over
    // certain ones; running again without them recovers it. The caps a
    // parse notes (an unsupported construct, a function the graph lacks)
    // do not depend on the edges and do not call for it.
    let edge_bound_loss = !outcome.converged
        || truncations
            .iter()
            .any(|truncation| truncation.lossy && !PARSE_CAPS.contains(&truncation.cap));
    let already_certain = scope.skip_uncertain.skips_all() && scope.no_name_fanout;
    let certain_pass = if !(scope.certain_pass || scope.force_certain_pass) {
        None
    } else {
        let reason = if already_certain {
            "first-pass-certain"
        } else if edge_bound_loss {
            "first-pass-incomplete"
        } else if scope.force_certain_pass {
            "forced"
        } else {
            "first-pass-complete"
        };
        if matches!(reason, "first-pass-incomplete" | "forced") {
            let second = trace_pass(
                graph,
                &files,
                &functions,
                &rules,
                &UncertainSkip::all(),
                false,
                scope.unit_pass_budget,
            );
            let second_truncations = truncations_from(engine::take_cap_events());
            let second_lossy = second_truncations.iter().any(|t| t.lossy);
            let made = second.outcome.findings.len();
            let (added, replaced) = merge_certain(&mut findings, second.outcome.findings);
            Some(TaintCertainPass {
                ran: true,
                reason,
                outcome: Some(TaintCertainOutcome {
                    findings: made,
                    added_findings: added,
                    certain_traces: replaced,
                    skipped_uncertain_edges: second.skipped_uncertain_edges,
                    sliced_callables: second.outcome.sliced_callables,
                    iterations: second.outcome.iterations,
                    converged: second.outcome.converged,
                    complete: second.outcome.converged && !second_lossy,
                    truncations: second_truncations,
                }),
            })
        } else {
            Some(TaintCertainPass {
                ran: false,
                reason,
                outcome: None,
            })
        }
    };
    // `truncations` lists the first pass's caps (and the parse's), as a
    // run without the pass does; the certain pass's are in its own block.
    let complete = outcome.converged
        && !lossy
        && certain_pass
            .as_ref()
            .and_then(|pass| pass.outcome.as_ref())
            .is_none_or(|outcome| outcome.complete);
    let python_callables = functions
        .keys()
        .filter(|id| graph.callables[*id].language == "python")
        .count();
    let javascript_callables = functions
        .keys()
        .filter(|id| graph.callables[*id].language == "javascript")
        .count();
    let typescript_callables = functions
        .keys()
        .filter(|id| graph.callables[*id].language == "typescript")
        .count();
    let has_python = files
        .values()
        .any(|file| file.language == AnalysisLanguage::Python);
    let has_javascript = files
        .values()
        .any(|file| file.language == AnalysisLanguage::JavaScript);
    let has_typescript = files
        .values()
        .any(|file| file.language == AnalysisLanguage::TypeScript);
    let languages = AnalysisLanguage::ALL
        .into_iter()
        .filter(|language| files.values().any(|file| file.language == *language))
        .map(AnalysisLanguage::id)
        .collect();
    let language_count = usize::from(has_python)
        + usize::from(has_javascript)
        + usize::from(has_typescript);
    let report_language =
        match (language_count, has_python, has_javascript, has_typescript) {
            (1, true, _, _) => "python",
            (1, _, true, _) => "javascript",
            (1, _, _, true) => "typescript",
            _ => "mixed",
        };
    let mut limitations = vec![
        if report_language == "python" {
            "only Python files were traced (cgg.taint.v1 also reads JavaScript and TypeScript)"
        } else {
            "cgg.taint.v1 supports Python, JavaScript and TypeScript syntax"
        },
        "control-flow reachability is not path-sensitive",
        "access paths are read to three segments after the root (`a.b.c.d.e` as `a.b.c.d.*`), and one built up across calls is bounded to four, then widens to its first field",
        "unknown external calls conservatively propagate argument taint to their return",
        if report_language == "python" {
            "dynamic Python method fan-out is capped at 64 candidate methods per call site"
        } else {
            "dynamic method fan-out is capped at 64 candidate methods per call site"
        },
        "closures, decorators and higher-order calls are inlined at most three levels deep",
    ];
    if has_javascript || has_typescript {
        limitations.push("JavaScript and TypeScript bodies require graph-provided callables; unrepresented parsed functions are reported as missing_graph_callable");
    }
    if skipped_minified_files > 0 {
        limitations.push("minified or bundled JavaScript files were not traced (stats.skipped_minified_files); calls into them are unknown calls");
    }
    if truncations.iter().any(|truncation| !truncation.lossy) {
        limitations.insert(
            0,
            "IMPRECISE: bounded abstractions merged facts under coarser keys (see stats.truncations), so findings may be spurious",
        );
    }
    if lossy {
        limitations.insert(
            0,
            "INCOMPLETE: bounded abstractions dropped facts (see stats.truncations), so flows may be missing",
        );
    }
    if !outcome.converged {
        limitations.insert(
            0,
            "INCOMPLETE: the fixed point ran out of its pass budget, so flows may be missing",
        );
    }
    if certain_pass.as_ref().is_some_and(|pass| pass.ran) {
        limitations.push(
            "a second pass over certain edges only (no edge cgg marks with an uncertainty cause, no by-name fan-out) added its findings (stats.certain_pass); flows through uncertain edges the first pass dropped stay missing",
        );
    }
    Ok(TaintReport {
        schema: "cgg.taint.v1",
        language: report_language,
        languages,
        findings,
        sanitized,
        models,
        stats: TaintStats {
            python_callables,
            javascript_callables,
            typescript_callables,
            sliced_callables: outcome.sliced_callables,
            parsed_files: files.len(),
            skipped_minified_files,
            skipped_language_files,
            iterations: outcome.iterations,
            converged: outcome.converged,
            complete,
            truncations,
            registrar_specs: dynamic_stats.registrar_specs,
            registered_callables: dynamic_stats.registered_callables,
            registry_returning_callables: dynamic_stats.registry_returning_callables,
            propagated_registry_aliases: dynamic_stats.propagated_registry_aliases,
            inferred_registry_edges: dynamic_stats.inferred_registry_edges,
            inferred_method_edges: dynamic_stats.inferred_method_edges,
            skipped_uncertain_edges,
            inferred_dispatch_edges: dynamic_stats.inferred_dispatch_edges,
            certain_pass,
        },
        limitations,
    })
}

/// The caps a parse notes, before any pass: they do not depend on the
/// graph's edges, so a second pass over fewer edges cannot recover what
/// they lost.
const PARSE_CAPS: [&str; 2] = ["unsupported_construct", "missing_graph_callable"];

/// One engine run over one edge index, with what building the index did.
struct Pass {
    outcome: engine::Outcome,
    edges: HashMap<CallableId, Vec<EdgeEntry>>,
    inferred: HashSet<engine::InferredEdge>,
    dynamic_stats: DynamicEdgeStats,
    skipped_uncertain_edges: usize,
}

/// Builds the edge index (`skip` left out, the tracer's inferred edges
/// added, by-name method fan-out only with `name_fanout`) and runs the
/// engine over it. The caps it notes stay recorded for the caller to take.
fn trace_pass(
    graph: &Graph,
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
    rules: &engine::RuleSet,
    skip: &UncertainSkip,
    name_fanout: bool,
    unit_pass_budget: Option<usize>,
) -> Pass {
    let (mut edges, skipped_uncertain_edges) = edge_index_skipping(graph, skip);
    let graph_edge_counts: HashMap<CallableId, usize> = edges
        .iter()
        .map(|(caller, edges)| (*caller, edges.len()))
        .collect();
    let dynamic_stats = augment_dynamic_edges(
        graph,
        files,
        functions,
        &|name| rules.is_sink_callable(name),
        name_fanout,
        &mut edges,
    );
    // The edges the tracer added after cgg's own (it only appends), so a
    // hop through one is told apart from a graph edge.
    let inferred: HashSet<engine::InferredEdge> = edges
        .iter()
        .flat_map(|(caller, edges)| {
            let from = graph_edge_counts.get(caller).copied().unwrap_or(0);
            edges[from.min(edges.len())..]
                .iter()
                .map(move |edge| (*caller, edge.site, edge.dst))
        })
        .collect();
    let outcome = engine::run(
        graph,
        files,
        functions,
        &edges,
        rules,
        &inferred,
        unit_pass_budget,
    );
    Pass {
        outcome,
        edges,
        inferred,
        dynamic_stats,
        skipped_uncertain_edges,
    }
}

/// The caps that gave way, in [`engine::CAPS`] order.
fn truncations_from(events: engine::CapEvents) -> Vec<TaintTruncation> {
    events
        .into_parts()
        .into_iter()
        .zip(engine::CAPS)
        .filter(|((events, _, _), _)| *events > 0)
        .map(
            |((events, callables, sites), (cap, lossy))| TaintTruncation {
                cap,
                lossy,
                events,
                callables: callables.into_iter().map(|name| name.to_string()).collect(),
                sites: sites
                    .into_iter()
                    .map(|site| TaintSite {
                        path: site.path.to_string(),
                        line: site.line,
                        byte: site.byte,
                    })
                    .collect(),
            },
        )
        .collect()
}

/// What makes two findings one flow across passes: the rule, the source
/// and sink selectors, the callable, path and line of the sink, and the
/// source site (the trace's first step). The trace between them is not
/// part of it, so one flow found over different edges is one finding.
type FlowKey = (
    String,
    String,
    String,
    String,
    String,
    u32,
    Option<(String, String, u32)>,
);

fn flow_key(finding: &TaintFinding) -> FlowKey {
    (
        finding.rule.clone(),
        finding.source.clone(),
        finding.sink.clone(),
        finding.callable.clone(),
        finding.path.clone(),
        finding.line,
        finding
            .trace
            .first()
            .map(|step| (step.callable.clone(), step.path.clone(), step.line)),
    )
}

/// Joins the certain pass's findings to the first pass's: a flow both
/// found takes the certain pass's finding (its trace), one only the
/// certain pass found is added, and the list is sorted again
/// ([`engine::finding_order`], stable, so ties keep the first pass's order
/// with additions after). Returns (added, replaced).
fn merge_certain(
    findings: &mut Vec<TaintFinding>,
    certain: Vec<TaintFinding>,
) -> (usize, usize) {
    let mut by_key: HashMap<FlowKey, TaintFinding> = HashMap::new();
    let mut order = Vec::new();
    for finding in certain {
        let key = flow_key(&finding);
        if let std::collections::hash_map::Entry::Vacant(slot) = by_key.entry(key) {
            order.push(slot.key().clone());
            slot.insert(finding);
        }
    }
    let mut replaced = 0;
    for finding in findings.iter_mut() {
        if let Some(certain) = by_key.remove(&flow_key(finding)) {
            *finding = certain;
            replaced += 1;
        }
    }
    let mut added = 0;
    for key in order {
        if let Some(finding) = by_key.remove(&key) {
            findings.push(finding);
            added += 1;
        }
    }
    if added > 0 {
        findings.sort_by(engine::finding_order);
    }
    (added, replaced)
}

fn collect_functions(
    node: Node<'_>,
    source: &[u8],
    class: Option<&str>,
    parent: Option<(usize, usize)>,
    out: &mut Vec<FunctionNode>,
) {
    match node.kind() {
        "function_definition" | "lambda" => {
            let is_def = node.kind() == "function_definition";
            let name = if is_def {
                node.child_by_field_name("name")
                    .and_then(|name| name.utf8_text(source).ok())
                    .unwrap_or("")
                    .to_string()
            } else {
                node.parent()
                    .and_then(|parent| parent.child_by_field_name("left"))
                    .and_then(|left| left.utf8_text(source).ok())
                    .unwrap_or("<lambda>")
                    .to_string()
            };
            let specs = node
                .child_by_field_name("parameters")
                .map(|parameters| param_specs(parameters, source))
                .unwrap_or_default();
            let decorators = node
                .parent()
                .filter(|parent| parent.kind() == "decorated_definition")
                .map(|parent| {
                    let mut cursor = parent.walk();
                    parent
                        .named_children(&mut cursor)
                        .filter(|child| child.kind() == "decorator")
                        .filter_map(|decorator| {
                            let expression = decorator.named_child(0)?;
                            Some(Decorator {
                                text: expression
                                    .utf8_text(source)
                                    .ok()?
                                    .replace(char::is_whitespace, ""),
                                start: expression.start_byte(),
                                end: expression.end_byte(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let stub = is_def
                && node
                    .child_by_field_name("body")
                    .is_some_and(|body| is_stub_body(body));
            let span = (node.start_byte(), node.end_byte());
            out.push(FunctionNode {
                start: span.0,
                end: span.1,
                name,
                specs,
                decorators,
                class: if is_def {
                    class.map(str::to_string)
                } else {
                    None
                },
                parent,
                stub,
            });
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, None, Some(span), out);
            }
        }
        "class_definition" => {
            let name = node
                .child_by_field_name("name")
                .and_then(|name| name.utf8_text(source).ok());
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, name, parent, out);
            }
        }
        _ => {
            let mut cursor = node.walk();
            for child in node.named_children(&mut cursor) {
                collect_functions(child, source, class, parent, out);
            }
        }
    }
}

/// A body of only `...` (optionally after a docstring) declares a stub whose
/// behaviour is unknown, so callers apply the obscure argument-to-return rule.
fn is_stub_body(body: Node<'_>) -> bool {
    let mut cursor = body.walk();
    let statements: Vec<_> = body
        .named_children(&mut cursor)
        .filter(|statement| statement.kind() != "comment")
        .collect();
    let is_expression = |statement: &Node<'_>, kind: &str| {
        statement.kind() == "expression_statement"
            && statement.named_child_count() == 1
            && statement
                .named_child(0)
                .is_some_and(|child| child.kind() == kind)
    };
    match statements.as_slice() {
        [only] => is_expression(only, "ellipsis"),
        [doc, only] => is_expression(doc, "string") && is_expression(only, "ellipsis"),
        _ => false,
    }
}

fn param_specs(parameters: Node<'_>, source: &[u8]) -> Vec<ParamSpec> {
    let mut cursor = parameters.walk();
    parameters
        .named_children(&mut cursor)
        .filter_map(|parameter| param_spec(parameter, source))
        .collect()
}

fn param_spec(node: Node<'_>, source: &[u8]) -> Option<ParamSpec> {
    let text = |node: Node<'_>| node.utf8_text(source).ok().map(str::to_string);
    let spec = |name: String, kind: ParamKind| ParamSpec {
        name,
        kind,
        default: None,
        annotation: None,
        pattern: None,
        property: false,
    };
    match node.kind() {
        "identifier" => Some(spec(text(node)?, ParamKind::Normal)),
        "typed_parameter" => {
            let mut parameter = param_spec(node.named_child(0)?, source)?;
            parameter.annotation = node.child_by_field_name("type").and_then(text);
            Some(parameter)
        }
        "default_parameter" | "typed_default_parameter" => Some(ParamSpec {
            name: node.child_by_field_name("name").and_then(text)?,
            kind: ParamKind::Normal,
            default: node
                .child_by_field_name("value")
                .map(|value| (value.start_byte(), value.end_byte())),
            annotation: node.child_by_field_name("type").and_then(text),
            pattern: None,
            property: false,
        }),
        "list_splat_pattern" => {
            Some(spec(text(node.named_child(0)?)?, ParamKind::VarArgs))
        }
        "dictionary_splat_pattern" => {
            Some(spec(text(node.named_child(0)?)?, ParamKind::KwArgs))
        }
        _ => None,
    }
}

/// What an edge means for evaluation, derived exhaustively from its `Via`.
///
/// Only a `Call` and a `Dynamic` edge can stand for an invocation: a
/// `Direct` edge resolved at a call expression, or an ambiguous target
/// matched at one. Everything else is a relation for analysis reachability
/// and is never evaluated as a call at the edge's own site.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EdgeRole {
    /// A resolved call expression: bind the call's arguments, and its
    /// result is the call's value.
    Call,
    /// Ambiguous dispatch. Matched inside a call's callee span it is the
    /// invocation; a declaration-to-implementation fan-out matched nowhere
    /// is only a reachability relation.
    Dynamic,
    /// A callback passed by name to a registrar. The registrar call does
    /// not receive the callback's arguments or return; the later
    /// invocation through the registry does.
    Registration,
    /// An attribute read that runs a property getter. The receiver is the
    /// getter's `self`, no positional argument exists, and the getter's
    /// result is the read expression's value.
    Read,
    /// A cross-language FFI mapping with no modeled call syntax. Anchored at
    /// a real call site it claims the call but is reachability only.
    Mapping,
    /// An FFI mapping whose family documents a call syntax this evaluator
    /// models (`kv-python`): at a callee expression it is an invocation.
    Mapped,
    /// A framework hand-off with no call expression (a dispatch edge, a
    /// descriptor, a framework entry). Reachability only, no inferred
    /// arguments or return.
    Handoff,
    /// A request/response channel (`Via::Dispatch` of a protocol in
    /// `RESPONSE_PROTOCOLS`: an HTTP client request reaching a route, a
    /// gRPC stub reaching its servicer). Like a hand-off, the client's
    /// arguments are not the handler's parameters, but what the handler
    /// returns is the response the client call evaluates to: the source
    /// labels of the handler's return reach the call's value.
    Response,
    /// A foreign leaf with no body (an external or stdlib exit node).
    /// Reachability only; the unknown call at the site keeps its
    /// conservative argument-to-result policy.
    Boundary,
}

/// One edge of a caller, kept for both reachability and its evaluation
/// role. `site` is the edge's recorded byte offset; a real `0` is a valid
/// site and is decided by span containment, not by a sentinel.
#[derive(Clone, Copy, Debug)]
pub(super) struct EdgeEntry {
    pub site: u32,
    pub dst: CallableId,
    pub role: EdgeRole,
    /// A method the tracer bound by name alone, with no evidence of the
    /// receiver's class: the engine follows it only when the receiver's
    /// value carries a class that dispatches to it.
    pub guessed: bool,
    /// The graph edge's confidence and why it is below `high`, read onto
    /// a `graph` step (`TaintStep::confidence`, `TaintStep::uncertain`).
    /// An edge the tracer added carries `low` and no cause; its step says
    /// `name` or `registry` and reads neither.
    pub confidence: Confidence,
    pub uncertain: Option<Uncertainty>,
}

/// FFI families whose call syntax has an explicit evaluator model. A
/// family not listed here is an unmodeled mapping: reachable, never run.
/// `kv-python` binds a `.kv` event expression (`root.handler()`), a call
/// in the KV language.
const MODELED_FFI: [&str; 1] = ["kv-python"];

/// Channel protocols (`frameworks::channels`, `frameworks::http`) whose
/// client call evaluates to the handler's reply. Fire-and-forget channels
/// (queues, events, Celery `delay`, signals) are not listed: their client
/// call returns a receipt, never the handler's return.
const RESPONSE_PROTOCOLS: [&str; 8] = [
    "http",
    "grpc",
    "mcp",
    "trpc",
    "graphql",
    "gwt-rpc",
    "workers-rpc",
    "aws-lambda",
];

fn edge_role(via: &Via) -> EdgeRole {
    match via {
        Via::Direct => EdgeRole::Call,
        Via::Dynamic => EdgeRole::Dynamic,
        Via::Reference => EdgeRole::Registration,
        Via::Property => EdgeRole::Read,
        Via::Ffi(family) if MODELED_FFI.contains(&family.as_str()) => EdgeRole::Mapped,
        Via::Ffi(_) => EdgeRole::Mapping,
        Via::Dispatch(protocol) if RESPONSE_PROTOCOLS.contains(&protocol.as_str()) => {
            EdgeRole::Response
        }
        // `this.repo.find(id)` on an object the injector supplied is an
        // ordinary call: `inversify-di`, `nestjs-di`, `spring-di`.
        Via::Dispatch(family) if family.ends_with("-di") => EdgeRole::Dynamic,
        Via::Descriptor(_) | Via::Dispatch(_) | Via::FrameworkEntry(_) => {
            EdgeRole::Handoff
        }
        // The leaf stand-ins have no body here; the evaluator's unknown
        // call policy at the call site models them.
        Via::External | Via::Stdlib => EdgeRole::Boundary,
    }
}

/// Each caller's edges, for both the slice (`Engine::slice`) and evaluation.
/// Every edge is kept: dropping a hand-off would also drop its callee from the
/// slice.
/// The callable each definition span stands for, keyed by `key`. Several
/// graph callables can settle on one definition (a bodiless declaration and
/// the function enclosing it, or a declaration wrapper and the function it
/// holds): the one whose own graph span fits the definition best wins, then
/// the first in graph order. Never whichever a hash map yields last, which
/// varied run to run and decided which units the slicing pass joined.
fn span_owners<K: std::hash::Hash + Eq>(
    graph: &Graph,
    functions: &HashMap<CallableId, Function>,
    key: impl Fn(&Function) -> K,
) -> HashMap<K, CallableId> {
    let mut owners: HashMap<K, (usize, CallableId)> = HashMap::new();
    for callable in graph.callables.values() {
        let Some(function) = functions.get(&callable.id) else {
            continue;
        };
        let misfit = function.start.abs_diff(callable.start_byte as usize)
            + function.end.abs_diff(callable.end_byte as usize);
        owners
            .entry(key(function))
            .and_modify(|best| {
                if misfit < best.0 {
                    *best = (misfit, function.id);
                }
            })
            .or_insert((misfit, function.id));
    }
    owners.into_iter().map(|(key, (_, id))| (key, id)).collect()
}

#[cfg(test)]
fn edge_index(graph: &Graph) -> HashMap<CallableId, Vec<EdgeEntry>> {
    edge_index_skipping(graph, &UncertainSkip::default()).0
}

/// [`edge_index`] without the edges `skip` names (`--skip-uncertain`),
/// and how many it left out. Only an edge cgg marks with one of the
/// causes is dropped; a `high` edge or one with no cause never is.
fn edge_index_skipping(
    graph: &Graph,
    skip: &UncertainSkip,
) -> (HashMap<CallableId, Vec<EdgeEntry>>, usize) {
    let mut by_caller: HashMap<CallableId, Vec<EdgeEntry>> = HashMap::new();
    let mut skipped = 0;
    for edge in &graph.edges {
        if edge.uncertain.is_some_and(|cause| skip.skips(cause)) {
            skipped += 1;
            continue;
        }
        by_caller.entry(edge.src).or_default().push(EdgeEntry {
            site: edge.site_byte,
            dst: edge.dst,
            role: edge_role(&edge.via),
            guessed: false,
            confidence: edge.confidence,
            uncertain: edge.uncertain,
        });
    }
    (by_caller, skipped)
}

/// The uncertainty causes whose graph edges a run does not follow
/// (`--skip-uncertain`): every cause, or the ones listed.
#[derive(Clone, Debug, Default)]
pub(crate) struct UncertainSkip {
    all: bool,
    causes: Vec<Uncertainty>,
}

/// The cause names `--skip-uncertain` accepts, as `-t json` writes them.
pub const UNCERTAINTY_CAUSES: [&str; 8] = [
    "guessed-type",
    "candidates",
    "overloads",
    "preprocessor",
    "name-only",
    "shared-include",
    "out-of-scope",
    "unreachable",
];

impl UncertainSkip {
    /// Parses cause names (`name-only`, `candidates`, …) or `all`; an
    /// unknown name is an error rather than a filter that skips nothing.
    pub(crate) fn new(names: &[String]) -> Result<Self> {
        let mut skip = Self::default();
        for name in names.iter().flat_map(|n| n.split(',')).map(str::trim) {
            if name.is_empty() {
                continue;
            }
            if name == "all" {
                skip.all = true;
                continue;
            }
            let cause: Uncertainty = serde_json::from_value(serde_json::Value::String(
                name.to_string(),
            ))
            .ok()
            .filter(|cause| *cause != Uncertainty::Unknown)
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "unknown uncertainty cause {name:?}: expected all or one of {}",
                    UNCERTAINTY_CAUSES.join(", ")
                )
            })?;
            if !skip.causes.contains(&cause) {
                skip.causes.push(cause);
            }
        }
        Ok(skip)
    }

    /// Every cause: the certain pass's index.
    fn all() -> Self {
        Self {
            all: true,
            causes: Vec::new(),
        }
    }

    /// Whether every cause is skipped (`all`, or each one named).
    fn skips_all(&self) -> bool {
        self.all
            || UNCERTAINTY_CAUSES
                .iter()
                .all(|name| self.causes.iter().any(|cause| cause.as_str() == *name))
    }

    fn skips(&self, cause: Uncertainty) -> bool {
        self.all || self.causes.contains(&cause)
    }
}

/// Whether an edge may be evaluated as the invocation at a call node.
fn edge_matches(
    role: EdgeRole,
    site: u32,
    callee: std::ops::Range<usize>,
    _call: std::ops::Range<usize>,
) -> bool {
    let site = site as usize;
    match role {
        EdgeRole::Call | EdgeRole::Dynamic | EdgeRole::Mapped => {
            callee.start <= site && site < callee.end
        }
        _ => false,
    }
}

/// The innermost call strictly below `call` whose span holds `site`, if
/// any. A registration inside an argument belongs to that inner call, not
/// to the call that encloses it.
fn nested_call_holds(call: Node<'_>, site: usize) -> bool {
    let mut cursor = call.walk();
    let mut stack: Vec<Node<'_>> = call.named_children(&mut cursor).collect();
    while let Some(node) = stack.pop() {
        if site < node.start_byte() || node.end_byte() <= site {
            continue;
        }
        if CALL_KINDS.contains(&node.kind()) {
            return true;
        }
        let mut cursor = node.walk();
        stack.extend(node.named_children(&mut cursor));
    }
    false
}

/// Whether some edge already explains the call at this site with a role
/// that must not be evaluated as a call. Such a claim suppresses the
/// evaluator's value/name and method-name fallbacks: a hand-off, boundary
/// or mapping is the edge, not a same-named imported function.
fn edge_claims(
    role: EdgeRole,
    site: u32,
    callee: std::ops::Range<usize>,
    call: std::ops::Range<usize>,
    nested: bool,
) -> bool {
    let site = site as usize;
    match role {
        // A registration claims the registrar call it is an argument of,
        // but not an enclosing wrapper call.
        EdgeRole::Registration => !nested && call.start <= site && site < call.end,
        EdgeRole::Handoff
        | EdgeRole::Response
        | EdgeRole::Boundary
        | EdgeRole::Mapping
        | EdgeRole::Read => callee.start <= site && site < callee.end,
        EdgeRole::Call | EdgeRole::Dynamic | EdgeRole::Mapped => false,
    }
}

fn site_claimed(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
) -> bool {
    claim(call, edges, graph, source, |_| true)
}

/// A claim whose call returns no value at the site: the handler's return
/// is not the call's (a boundary keeps the unknown-call policy instead).
fn site_silent(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
) -> bool {
    claim(call, edges, graph, source, |role| {
        role != EdgeRole::Boundary
    })
}

/// A silent claim by something other than a callback registration
/// (`p.then(f)`): one saying the call itself is a hand-off.
fn site_handed_off(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
) -> bool {
    claim(call, edges, graph, source, |role| {
        !matches!(role, EdgeRole::Boundary | EdgeRole::Registration)
    })
}

fn claim(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
    counts: impl Fn(EdgeRole) -> bool,
) -> bool {
    let callee_span = callee_span(call);
    let call_span = call.start_byte()..call.end_byte();
    let mut chain = None;
    edges.iter().any(|edge| {
        if !counts(edge.role) {
            return false;
        }
        let registration = edge.role == EdgeRole::Registration;
        edge_claims(
            edge.role,
            edge.site,
            callee_span.clone(),
            call_span.clone(),
            registration && nested_call_holds(call, edge.site as usize),
        ) && (registration || owns_edge(call, edge, &mut chain, graph, source))
    })
}

/// Whether a call inside `call`'s callee starts at `site`: `src()` in
/// `[src()].forEach(…)`. An edge there is that call's.
fn starts_nested_call(call: Node<'_>, site: usize) -> bool {
    let Some(callee) = callee_node(call) else {
        return false;
    };
    let mut current = callee.descendant_for_byte_range(site, site + 1);
    while let Some(node) = current
        && node.start_byte() == site
        && node.id() != call.id()
    {
        if CALL_KINDS.contains(&node.kind()) {
            return true;
        }
        current = node.parent();
    }
    false
}

/// Whether an edge whose site lies in `call`'s callee is `call`'s, and not
/// that of another call of the chain sharing the site byte.
fn owns_edge<'t>(
    call: Node<'t>,
    edge: &EdgeEntry,
    chain: &mut Option<Vec<Node<'t>>>,
    graph: &Graph,
    source: &[u8],
) -> bool {
    let site = edge.site as usize;
    if site != call.start_byte() {
        return !starts_nested_call(call, site);
    }
    let chain = chain.get_or_insert_with(|| same_start_chain(call));
    owns_shared_site(call, chain, graph.callables.get(&edge.dst), source)
}

/// Segments after the root an access path is read with: `cfg.a.b.c` whole,
/// anything deeper as `cfg.a.b.c.*`. One below the engine's
/// `MAX_PATH_SEGMENTS`, which leaves the `.*` its own segment, so a
/// `global:` selector can only name the first three.
const MAX_WRITTEN_SEGMENTS: usize = 3;

fn access_key(
    language: AnalysisLanguage,
    node: Node<'_>,
    source: &[u8],
) -> Option<String> {
    fn collect(
        language: AnalysisLanguage,
        node: Node<'_>,
        source: &[u8],
        segments: &mut Vec<String>,
    ) -> Option<String> {
        match language.lower(node) {
            flow::Kind::Name => node.utf8_text(source).ok().map(str::to_string),
            flow::Kind::Field => {
                let object = node.child_by_field_name("object")?;
                let root = collect(language, object, source, segments)?;
                let attribute = node
                    .child_by_field_name("attribute")
                    .or_else(|| node.child_by_field_name("property"))
                    .and_then(|attribute| attribute.utf8_text(source).ok())?;
                if segments.len() < MAX_WRITTEN_SEGMENTS {
                    segments.push(format!(".{attribute}"));
                } else if segments.last().is_none_or(|segment| segment != ".*") {
                    segments.push(".*".to_string());
                }
                Some(root)
            }
            flow::Kind::Index => {
                let object = node
                    .child_by_field_name("value")
                    .or_else(|| node.child_by_field_name("object"))?;
                let root = collect(language, object, source, segments)?;
                let index = node
                    .child_by_field_name("subscript")
                    .or_else(|| node.child_by_field_name("index"))
                    .and_then(|index| index.utf8_text(source).ok())
                    .and_then(|index| {
                        let quoted = index.len() >= 2
                            && ((index.starts_with('"') && index.ends_with('"'))
                                || (index.starts_with('\'') && index.ends_with('\'')));
                        if quoted {
                            Some(format!("\"{}\"", &index[1..index.len() - 1]))
                        } else if !index.is_empty()
                            && index.chars().all(|character| character.is_ascii_digit())
                        {
                            Some(index.to_string())
                        } else {
                            None
                        }
                    })
                    .unwrap_or_else(|| "*".to_string());
                if segments.len() < MAX_WRITTEN_SEGMENTS {
                    segments.push(format!("[{index}]"));
                } else if segments.last().is_none_or(|segment| segment != ".*") {
                    segments.push(".*".to_string());
                }
                Some(root)
            }
            flow::Kind::Transparent => first_named(node)
                .and_then(|inner| collect(language, inner, source, segments)),
            _ => None,
        }
    }

    let mut segments = Vec::new();
    let root = collect(language, node, source, &mut segments)?;
    Some(format!("{root}{}", segments.concat()))
}

fn access_root_and_suffix(key: &str) -> (&str, &str) {
    let boundary = key.find(['.', '[']).unwrap_or(key.len());
    key.split_at(boundary)
}

/// Value nodes of a call's arguments, keyword arguments included.
fn call_arguments(call: Node<'_>) -> Vec<Node<'_>> {
    let Some(arguments) = call.child_by_field_name("arguments") else {
        return Vec::new();
    };
    let mut cursor = arguments.walk();
    arguments
        .named_children(&mut cursor)
        .filter_map(|arg| {
            if arg.kind() == "keyword_argument" {
                arg.child_by_field_name("value")
            } else {
                Some(arg)
            }
        })
        .collect()
}

/// Parameters recovered from a callable's signature hint, for callables whose
/// body cgg did not parse (externals and stubs).
fn signature_specs(callable: &cgg_core::graph::CallableNode) -> Vec<ParamSpec> {
    let Some(open) = callable.signature_hint.find('(') else {
        return Vec::new();
    };
    let mut depth = 0usize;
    let mut current = String::new();
    let mut parts = Vec::new();
    for character in callable.signature_hint[open + 1..].chars() {
        match character {
            '(' | '[' | '{' => {
                depth += 1;
                current.push(character);
            }
            ')' if depth == 0 => break,
            ')' | ']' | '}' => {
                depth = depth.saturating_sub(1);
                current.push(character);
            }
            ',' if depth == 0 => parts.push(std::mem::take(&mut current)),
            _ => current.push(character),
        }
    }
    parts.push(current);
    parts
        .iter()
        .filter_map(|raw| {
            let raw = raw.trim();
            let (kind, rest) = if let Some(rest) = raw.strip_prefix("**") {
                (ParamKind::KwArgs, rest)
            } else if let Some(rest) = raw.strip_prefix('*') {
                (ParamKind::VarArgs, rest)
            } else {
                (ParamKind::Normal, raw)
            };
            let name = rest.split(['=', ':']).next().unwrap_or(rest).trim();
            (!name.is_empty() && name != "/").then(|| ParamSpec {
                name: name.to_string(),
                kind,
                default: None,
                annotation: None,
                pattern: None,
                property: false,
            })
        })
        .collect()
}

fn call_targets(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
) -> Vec<CallableId> {
    let callee_span = callee_span(call);
    let call_span = call.start_byte()..call.end_byte();
    let mut chain = None;
    let mut out = Vec::new();
    for edge in edges.iter().filter(|edge| {
        edge_matches(edge.role, edge.site, callee_span.clone(), call_span.clone())
    }) {
        if !owns_edge(call, edge, &mut chain, graph, source) {
            continue;
        }
        if !out.contains(&edge.dst) {
            out.push(edge.dst);
        }
    }
    // No name-only fallback. A same-named external call such as
    // `md.markdown(...)` inside the local `markdown` function is not a
    // recursive internal call. If cgg did not resolve an edge at this exact
    // callee span, the evaluator applies its conservative external TITO rule.
    out
}

const CALL_KINDS: [&str; 3] = ["call", "call_expression", "new_expression"];
const MEMBER_KINDS: [&str; 2] = ["attribute", "member_expression"];

/// What a call names: `f` in `f(…)`, `K` in JavaScript's `new K(…)`.
fn callee_node(call: Node<'_>) -> Option<Node<'_>> {
    call.child_by_field_name("function").or_else(|| {
        (call.kind() == "new_expression")
            .then(|| call.child_by_field_name("constructor"))
            .flatten()
    })
}

/// The bytes an edge of `call` may have its site in: the callee, with the
/// `new` before it, where cgg puts a construction's site.
fn callee_span(call: Node<'_>) -> std::ops::Range<usize> {
    match callee_node(call) {
        Some(callee) if call.kind() == "new_expression" => {
            call.start_byte()..callee.end_byte()
        }
        Some(callee) => callee.byte_range(),
        None => call.byte_range(),
    }
}

/// The calls starting where `call` starts that hold it through their
/// callee, or that it holds through its own: `View(1)` and
/// `View(1).run(…)`, `a.b()` and `a.b().c()`. cgg records a call's site at
/// the start of its expression, so every call of such a chain has one site
/// byte. `call` comes first.
fn same_start_chain(call: Node<'_>) -> Vec<Node<'_>> {
    let start = call.start_byte();
    let mut chain = vec![call];
    // Down: the callee, or the object it is a member of, is a call.
    let mut current = call;
    while let Some(function) = current.child_by_field_name("function") {
        let inner = if CALL_KINDS.contains(&function.kind()) {
            Some(function)
        } else if MEMBER_KINDS.contains(&function.kind()) {
            function
                .child_by_field_name("object")
                .filter(|object| CALL_KINDS.contains(&object.kind()))
        } else {
            None
        };
        match inner {
            Some(inner) if inner.start_byte() == start => {
                chain.push(inner);
                current = inner;
            }
            _ => break,
        }
    }
    // Up: a call whose callee is this call, or a member of it.
    let mut current = call;
    while let Some(parent) = current.parent() {
        let callee = if MEMBER_KINDS.contains(&parent.kind())
            && parent
                .child_by_field_name("object")
                .is_some_and(|object| object.id() == current.id())
        {
            parent
        } else {
            current
        };
        let holder = if callee.id() == current.id() {
            Some(parent)
        } else {
            parent.parent()
        };
        let Some(holder) = holder.filter(|holder| {
            CALL_KINDS.contains(&holder.kind())
                && holder.start_byte() == start
                && holder
                    .child_by_field_name("function")
                    .is_some_and(|function| function.id() == callee.id())
        }) else {
            break;
        };
        chain.push(holder);
        current = holder;
    }
    chain
}

/// The name a call is written under: `f` in `f(…)`, `m` in `x.m(…)`.
fn written_call_name<'s>(call: Node<'_>, source: &'s [u8]) -> Option<&'s str> {
    let function = call.child_by_field_name("function")?;
    let name = match function.kind() {
        "identifier" => function,
        "attribute" => function.child_by_field_name("attribute")?,
        "member_expression" => function.child_by_field_name("property")?,
        _ => return None,
    };
    name.utf8_text(source).ok()
}

/// Whether `call` is written under `callee`'s name, or under its class's
/// for a constructor (`View(…)` for `View.__init__`).
fn names_callee(call: Node<'_>, source: &[u8], callee: &CallableNode) -> bool {
    if call.kind() == "new_expression" {
        // `new B(…)` may run the constructor `B` inherits.
        return callee.simple_name == "constructor";
    }
    let Some(written) = written_call_name(call, source) else {
        return false;
    };
    if callee.simple_name == written {
        return true;
    }
    matches!(
        callee.simple_name.as_str(),
        "__init__" | "__new__" | "constructor"
    ) && callee
        .qualified_name
        .strip_suffix(callee.simple_name.as_str())
        .and_then(|owner| owner.strip_suffix('.'))
        .and_then(|owner| owner.rsplit('.').next())
        == Some(written)
}

/// Whether an edge at the shared site byte of `chain` is `call`'s: it
/// belongs to the one call of the chain written under the callee's name.
/// When no call of the chain, or several, is so named, every call whose
/// callee holds the site keeps it, as before chains were told apart.
fn owns_shared_site(
    call: Node<'_>,
    chain: &[Node<'_>],
    callee: Option<&CallableNode>,
    source: &[u8],
) -> bool {
    let Some(callee) = callee else {
        return true;
    };
    if chain.len() < 2 {
        return true;
    }
    let mut named = chain
        .iter()
        .filter(|candidate| names_callee(**candidate, source, callee));
    match (named.next(), named.next()) {
        (Some(only), None) => only.id() == call.id(),
        _ => true,
    }
}
/// The handlers a request/response channel edge at this call's callee
/// reaches: their return is the call's response.
fn response_targets(
    call: Node<'_>,
    edges: &[EdgeEntry],
    graph: &Graph,
    source: &[u8],
) -> Vec<CallableId> {
    let callee = callee_span(call);
    let mut chain = None;
    let mut out = Vec::new();
    for edge in edges {
        if edge.role == EdgeRole::Response
            && callee.contains(&(edge.site as usize))
            && owns_edge(call, edge, &mut chain, graph, source)
            && !out.contains(&edge.dst)
        {
            out.push(edge.dst);
        }
    }
    out
}

fn augment_dynamic_edges(
    graph: &Graph,
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
    is_sink: &dyn Fn(&str) -> bool,
    name_fanout: bool,
    edges: &mut HashMap<CallableId, Vec<EdgeEntry>>,
) -> DynamicEdgeStats {
    let mut registrar_specs = Vec::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let registrar = graph.callables[&function.id].simple_name.clone();
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "assignment" {
                return;
            }
            let (Some(left), Some(right)) = (
                candidate.child_by_field_name("left"),
                candidate.child_by_field_name("right"),
            ) else {
                return;
            };
            let Some(registry) = registry_name(left, &file.source) else {
                return;
            };
            for (slot, value) in value_slots(right) {
                let Ok(name) = value.utf8_text(&file.source) else {
                    continue;
                };
                let Some(parameter) = function.params.iter().position(|p| p == name)
                else {
                    continue;
                };
                registrar_specs.push(RegistrarSpec {
                    registrar: registrar.clone(),
                    registry: registry.clone(),
                    parameter,
                    slot,
                    offset: usize::from(
                        function.params.first().is_some_and(|first| {
                            matches!(first.as_str(), "self" | "cls")
                        }),
                    ),
                });
            }
        });
    }
    registrar_specs.sort_by(|a, b| {
        (&a.registrar, &a.registry, a.parameter, a.slot, a.offset).cmp(&(
            &b.registrar,
            &b.registry,
            b.parameter,
            b.slot,
            b.offset,
        ))
    });

    let references = ReferenceIndex::new(graph);
    let mut specs_by_registrar: HashMap<&str, Vec<&RegistrarSpec>> = HashMap::new();
    for spec in &registrar_specs {
        specs_by_registrar
            .entry(spec.registrar.as_str())
            .or_default()
            .push(spec);
    }
    let mut registry_targets: HashMap<(String, usize), Vec<CallableId>> = HashMap::new();
    // The names written as registered values (`register("k", Selected)`):
    // a registered class has no callable of its own.
    let mut registry_names: HashMap<(String, usize), Vec<String>> = HashMap::new();
    for file in files.values() {
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        scan_all_calls(file.tree.root_node(), |call| {
            let Some(callee) = call.child_by_field_name("function") else {
                return;
            };
            let Ok(written) = callee.utf8_text(&file.source) else {
                return;
            };
            let written = written.replace(char::is_whitespace, "");
            let leaf = written.rsplit('.').next().unwrap_or(&written);
            let Some(specs) = specs_by_registrar.get(leaf) else {
                return;
            };
            let arguments = call_arguments(call);
            for spec in specs {
                let Some(argument_index) = spec.parameter.checked_sub(spec.offset) else {
                    continue;
                };
                let Some(argument) = arguments.get(argument_index) else {
                    continue;
                };
                let Ok(reference) = argument.utf8_text(&file.source) else {
                    continue;
                };
                let targets = reference_targets(&references, reference);
                let name = last_segment(reference.trim()).to_string();
                let names = registry_names
                    .entry((spec.registry.clone(), spec.slot))
                    .or_default();
                if !names.contains(&name) {
                    names.push(name);
                }
                let entry = registry_targets
                    .entry((spec.registry.clone(), spec.slot))
                    .or_default();
                for target in targets {
                    if !entry.contains(&target) {
                        entry.push(target);
                    }
                }
            }
        });
    }

    let base_edges = edges.clone();
    let mut additions = Vec::new();
    let mut registry_additions = HashSet::new();
    let mut method_additions = HashSet::new();
    let mut methods_by_name: HashMap<&str, Vec<CallableId>> = HashMap::new();
    for callable in graph.callables.values().filter(|callable| {
        callable.language == "python"
            && !callable.synthetic
            && callable.kind == CallableKind::Method
    }) {
        methods_by_name
            .entry(callable.simple_name.as_str())
            .or_default()
            .push(callable.id);
    }

    // What cgg concluded at each call site it left unresolved, by file and
    // byte.
    let mut refusals: std::collections::BTreeMap<
        (FileId, u32),
        Vec<&AuditUnresolvedCall>,
    > = std::collections::BTreeMap::new();
    for record in &graph.unresolved {
        refusals
            .entry((record.file, record.site_byte))
            .or_default()
            .push(record);
    }

    // What each class's methods declare its `self.<field>`s hold: an
    // annotation, an annotated parameter assigned in, or a construction.
    let field_types = if name_fanout {
        self_field_types(files, functions)
    } else {
        HashMap::new()
    };

    let mut direct_aliases = HashMap::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        direct_aliases.insert(function.id, direct_registry_aliases(node, &file.source));
    }

    let mut registry_returns: HashMap<CallableId, Vec<(String, usize)>> = HashMap::new();
    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let Some(aliases) = direct_aliases.get(&function.id) else {
            continue;
        };
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "return_statement" {
                return;
            }
            let Some(value) = first_named(candidate) else {
                return;
            };
            if value.kind() != "call" {
                return;
            }
            let Some(callee) = value.child_by_field_name("function") else {
                return;
            };
            if callee.kind() != "identifier" {
                return;
            }
            let Ok(name) = callee.utf8_text(&file.source) else {
                return;
            };
            let entry = registry_returns.entry(function.id).or_default();
            for registry in aliases.get(name).into_iter().flatten() {
                if !entry.contains(registry) {
                    entry.push(registry.clone());
                }
            }
        });
    }
    let mut propagated_registry_aliases = HashSet::new();

    for function in functions.values() {
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        let mut aliases = direct_aliases
            .get(&function.id)
            .cloned()
            .unwrap_or_default();
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "assignment" {
                return;
            }
            let (Some(left), Some(right)) = (
                candidate.child_by_field_name("left"),
                candidate.child_by_field_name("right"),
            ) else {
                return;
            };
            if right.kind() != "call" {
                return;
            }
            let targets = call_targets(
                right,
                base_edges
                    .get(&function.id)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                graph,
                &file.source,
            );
            for target in targets {
                for registry in registry_returns.get(&target).into_iter().flatten() {
                    for (_, name) in binding_slots(left, &file.source) {
                        let entry = aliases.entry(name.clone()).or_default();
                        if !entry.contains(registry) {
                            propagated_registry_aliases.insert((
                                function.id,
                                name,
                                registry.0.clone(),
                                registry.1,
                            ));
                            entry.push(registry.clone());
                        }
                    }
                }
            }
        });

        scan_calls(node, |call| {
            let Some(callee) = call.child_by_field_name("function") else {
                return;
            };
            let site = callee.start_byte() as u32;
            if callee.kind() == "identifier" {
                let Ok(name) = callee.utf8_text(&file.source) else {
                    return;
                };
                let Some(registries) = aliases.get(name) else {
                    return;
                };
                // A resolved name-only edge can point at an unrelated
                // callable. Registry provenance is stronger evidence for a
                // local variable loaded from a callable-valued mapping.
                for (registry, slot) in registries {
                    for target in registry_targets
                        .get(&(registry.clone(), *slot))
                        .into_iter()
                        .flatten()
                    {
                        let edge = (function.id, site, *target);
                        registry_additions.insert(edge);
                        additions.push((edge.0, edge.1, edge.2, false));
                    }
                }
                return;
            }
            let base = base_edges
                .get(&function.id)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if !call_targets(call, base, graph, &file.source).is_empty()
                || site_claimed(call, base, graph, &file.source)
            {
                return;
            }
            if !name_fanout || callee.kind() != "attribute" {
                return;
            }
            let method = callee
                .child_by_field_name("attribute")
                .and_then(|attribute| attribute.utf8_text(&file.source).ok())
                .or_else(|| {
                    callee
                        .utf8_text(&file.source)
                        .ok()
                        .and_then(|text| text.rsplit('.').next())
                });
            let Some(candidates) = method.and_then(|name| methods_by_name.get(name))
            else {
                return;
            };
            let at_site = refusals
                .range(
                    (function.file, callee.start_byte() as u32)
                        ..(function.file, callee.end_byte() as u32),
                )
                .flat_map(|(_, records)| records.iter().copied());
            let Some(record) = name_fanout_allowed(
                callee,
                method.unwrap_or_default(),
                at_site,
                &file.source,
            ) else {
                return;
            };
            // The receiver's class as cgg typed it, when its refusal names
            // one: a candidate of that class is no guess.
            let typed_owner = refusal_receiver_type(callee, record, &file.source);
            // The types the caller's class declares the receiver field to
            // hold (`self.repo.find()`, `self.repo` assigned from a
            // parameter annotated `Repo`).
            let field_owners: &[String] = callee
                .child_by_field_name("object")
                .and_then(|receiver| {
                    self_field(receiver, function.params.first()?, &file.source)
                })
                .and_then(|field| {
                    field_types.get(&(function.class.clone()?, field.to_string()))
                })
                .map_or(&[], Vec::as_slice);
            let declared = |class: &str| {
                typed_owner == Some(class) || field_owners.iter().any(|t| t == class)
            };
            if candidates.len() > NAME_FANOUT_CAP {
                // As many candidates as cgg refuses to guess between: the
                // unknown-call policy applies instead, unless the receiver's
                // declared type names the class.
                for target in candidates {
                    let class = functions
                        .get(target)
                        .and_then(|function| function.class.as_deref())
                        .map(last_segment);
                    if class.is_some_and(declared) {
                        let edge = (function.id, site, *target);
                        method_additions.insert(edge);
                        additions.push((edge.0, edge.1, edge.2, false));
                    }
                }
            } else {
                let receiver_registries = callee
                    .child_by_field_name("object")
                    .filter(|receiver| receiver.kind() == "identifier")
                    .and_then(|receiver| receiver.utf8_text(&file.source).ok())
                    .and_then(|receiver| aliases.get(receiver));
                let receiver_is_registry = receiver_registries.is_some();
                // What the registry the receiver was loaded from holds: a
                // registered class (or a callable of it) is evidence for
                // that class's method.
                let registered: Vec<&str> = receiver_registries
                    .into_iter()
                    .flatten()
                    .flat_map(|key| registry_targets.get(key).into_iter().flatten())
                    .filter_map(|target| graph.callables.get(target))
                    .flat_map(|callable| {
                        let qualified = callable.qualified_name.as_str();
                        [
                            last_segment(qualified),
                            qualified
                                .rsplit_once('.')
                                .map_or("", |(owner, _)| last_segment(owner)),
                        ]
                    })
                    .chain(
                        receiver_registries
                            .into_iter()
                            .flatten()
                            .flat_map(|key| registry_names.get(key).into_iter().flatten())
                            .map(String::as_str),
                    )
                    .filter(|name| !name.is_empty())
                    .collect();
                for target in candidates {
                    let is_selected_sink = graph
                        .callables
                        .get(target)
                        .is_some_and(|callable| is_sink(&callable.qualified_name));
                    if candidates.len() > 1 && is_selected_sink && !receiver_is_registry {
                        continue;
                    }
                    let class = functions
                        .get(target)
                        .and_then(|function| function.class.as_deref())
                        .map(last_segment);
                    let evidenced = class.is_some_and(|class| {
                        declared(class) || registered.contains(&class)
                    });
                    let edge = (function.id, site, *target);
                    method_additions.insert(edge);
                    additions.push((edge.0, edge.1, edge.2, !evidenced));
                }
            }
        });
    }

    additions.sort_unstable();
    additions.dedup();
    let inferred_dispatch_edges = additions
        .iter()
        .map(|(caller, site, target, _)| (caller, site, target))
        .collect::<HashSet<_>>()
        .len();
    let mut previous = None;
    for (caller, site, target, guessed) in additions {
        // Sorted, an evidenced copy of an edge precedes its guessed one.
        if previous == Some((caller, site, target)) {
            continue;
        }
        previous = Some((caller, site, target));
        let outgoing = edges.entry(caller).or_default();
        if !outgoing
            .iter()
            .any(|existing| existing.site == site && existing.dst == target)
        {
            outgoing.push(EdgeEntry {
                site,
                dst: target,
                role: EdgeRole::Call,
                guessed,
                confidence: Confidence::Low,
                uncertain: None,
            });
        }
    }
    DynamicEdgeStats {
        registrar_specs: registrar_specs.len(),
        registered_callables: registry_targets.values().map(Vec::len).sum(),
        registry_returning_callables: registry_returns.len(),
        propagated_registry_aliases: propagated_registry_aliases.len(),
        inferred_registry_edges: registry_additions.len(),
        inferred_method_edges: method_additions.len(),
        inferred_dispatch_edges,
    }
}

/// Whether a method call cgg left without an edge may fan out to every
/// in-tree method of its name (at most [`NAME_FANOUT_CAP`] of them): only
/// when cgg could not tell the receiver's type. That is a site refused as
/// ambiguous or for a fan-out cap below the default, or one
/// whose untyped receiver (the hint is the receiver as written) met a
/// name-only screen. A site with no record cgg filed as an external or
/// standard-library call, and a refusal through a typed receiver (the hint
/// names the type propagation gave it: `form` read as `Form`) or a module
/// says the method is not one of the tree's; either keeps the unknown-call
/// policy instead.
fn name_fanout_allowed<'g>(
    callee: Node<'_>,
    method: &str,
    mut refusals: impl Iterator<Item = &'g AuditUnresolvedCall>,
    source: &[u8],
) -> Option<&'g AuditUnresolvedCall> {
    let record = refusals.find(|record| record.name == method)?;
    let allowed = match &record.reason {
        // A graph written with a lower `--fanout-cap` than the default
        // refuses sets the default would have bound; past the default,
        // cgg's refusal stands.
        UnresolvedReason::FanoutCapExceeded { candidates } => {
            *candidates as usize <= NAME_FANOUT_CAP
        }
        UnresolvedReason::AmbiguousInFile => true,
        UnresolvedReason::CandidatesInOtherFiles { .. } => callee
            .child_by_field_name("object")
            .and_then(|receiver| receiver.utf8_text(source).ok())
            .is_some_and(|written| {
                written.replace(char::is_whitespace, "") == record.receiver_hint
            }),
        _ => false,
    };
    allowed.then_some(record)
}

/// The class cgg gave a refused call's receiver: its hint when a
/// declaration typed it (`receiver_provenance`), or when type propagation
/// rewrote it (`form` read as `Form`). `None` for an untyped receiver,
/// whose hint is the text as written.
fn refusal_receiver_type<'g>(
    callee: Node<'_>,
    record: &'g AuditUnresolvedCall,
    source: &[u8],
) -> Option<&'g str> {
    let hint = record.receiver_hint.as_str();
    if hint.is_empty() {
        return None;
    }
    if record.receiver_provenance != cgg_core::audit::ReceiverProvenance::None {
        return Some(last_segment(hint));
    }
    let written = callee
        .child_by_field_name("object")
        .and_then(|receiver| receiver.utf8_text(source).ok())?
        .replace(char::is_whitespace, "");
    (hint != written).then(|| last_segment(hint))
}

/// `self.<field>` (the method's first parameter, any name): the field.
fn self_field<'s>(receiver: Node<'_>, first: &str, source: &'s [u8]) -> Option<&'s str> {
    if receiver.kind() != "attribute" {
        return None;
    }
    let object = receiver.child_by_field_name("object")?;
    if object.kind() != "identifier" || object.utf8_text(source).ok()? != first {
        return None;
    }
    receiver
        .child_by_field_name("attribute")?
        .utf8_text(source)
        .ok()
}

/// For each Python class (as `Function::class` names it) and `self` field,
/// the simple names of the types its methods declare the field holds:
/// `self.f: T = …`, `self.f = p` with `p` a parameter annotated `T`
/// (every name in the annotation, so `Optional[T]` gives `T`), and
/// `self.f = T(…)` (a capitalized callee, Python's class convention). A
/// name that is no class matches no candidate.
fn self_field_types(
    files: &HashMap<FileId, ParsedFile>,
    functions: &HashMap<CallableId, Function>,
) -> HashMap<(String, String), Vec<String>> {
    fn words(text: &str, out: &mut Vec<String>) {
        for word in text
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.'))
            .map(last_segment)
            .filter(|word| !word.is_empty())
        {
            if !out.iter().any(|known| known == word) {
                out.push(word.to_string());
            }
        }
    }
    let mut sorted: Vec<&Function> = functions
        .values()
        .filter(|function| function.class.is_some())
        .collect();
    sorted.sort_by_key(|function| (function.file, function.start));
    let mut types: HashMap<(String, String), Vec<String>> = HashMap::new();
    for function in sorted {
        let (Some(class), Some(first)) = (&function.class, function.params.first())
        else {
            continue;
        };
        let Some(file) = files.get(&function.file) else {
            continue;
        };
        if file.language != AnalysisLanguage::Python {
            continue;
        }
        let Some(node) = exact_node(&file.tree, function.start, function.end) else {
            continue;
        };
        scan_local_nodes(node, |candidate| {
            if candidate.kind() != "assignment" {
                return;
            }
            let Some(field) = candidate
                .child_by_field_name("left")
                .and_then(|left| self_field(left, first, &file.source))
            else {
                return;
            };
            let mut found = Vec::new();
            if let Some(annotation) = candidate
                .child_by_field_name("type")
                .and_then(|node| node.utf8_text(&file.source).ok())
            {
                words(annotation, &mut found);
            }
            if let Some(right) = candidate.child_by_field_name("right") {
                match right.kind() {
                    "identifier" => {
                        let name = right.utf8_text(&file.source).unwrap_or_default();
                        if let Some(annotation) = function
                            .specs
                            .iter()
                            .find(|spec| spec.name == name)
                            .and_then(|spec| spec.annotation.as_deref())
                        {
                            words(annotation, &mut found);
                        }
                    }
                    "call" => {
                        if let Some(constructed) = right
                            .child_by_field_name("function")
                            .filter(|callee| {
                                matches!(callee.kind(), "identifier" | "attribute")
                            })
                            .and_then(|callee| callee.utf8_text(&file.source).ok())
                            .filter(|callee| {
                                last_segment(callee)
                                    .starts_with(|c: char| c.is_uppercase())
                            })
                        {
                            words(constructed, &mut found);
                        }
                    }
                    _ => {}
                }
            }
            if found.is_empty() {
                return;
            }
            let entry = types.entry((class.clone(), field.to_string())).or_default();
            for word in found {
                if !entry.contains(&word) {
                    entry.push(word);
                }
            }
        });
    }
    types
}

fn last_segment(name: &str) -> &str {
    name.rsplit(['.', ':']).next().unwrap_or(name)
}

fn registry_name(node: Node<'_>, source: &[u8]) -> Option<String> {
    if node.kind() != "subscript" {
        return None;
    }
    let text = node.utf8_text(source).ok()?;
    let base = text.split('[').next()?.trim();
    let name = base.rsplit('.').next()?.trim();
    (!name.is_empty()).then(|| name.to_string())
}

fn direct_registry_aliases(
    node: Node<'_>,
    source: &[u8],
) -> HashMap<String, Vec<(String, usize)>> {
    let mut aliases = HashMap::new();
    scan_local_nodes(node, |candidate| {
        if candidate.kind() != "assignment" {
            return;
        }
        let (Some(left), Some(right)) = (
            candidate.child_by_field_name("left"),
            candidate.child_by_field_name("right"),
        ) else {
            return;
        };
        let Some(registry) = registry_name(right, source) else {
            return;
        };
        for (slot, name) in binding_slots(left, source) {
            let entry = aliases.entry(name).or_insert_with(Vec::new);
            let value = (registry.clone(), slot);
            if !entry.contains(&value) {
                entry.push(value);
            }
        }
    });
    aliases
}

fn value_slots(node: Node<'_>) -> Vec<(usize, Node<'_>)> {
    if matches!(
        node.kind(),
        "expression_list" | "tuple" | "list" | "pattern_list"
    ) {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).enumerate().collect()
    } else {
        vec![(0, node)]
    }
}

fn binding_slots(node: Node<'_>, source: &[u8]) -> Vec<(usize, String)> {
    value_slots(node)
        .into_iter()
        .filter_map(|(slot, value)| {
            (value.kind() == "identifier")
                .then(|| value.utf8_text(source).ok().map(str::to_string))
                .flatten()
                .map(|name| (slot, name))
        })
        .collect()
}

/// The Python callables a dotted reference may name, by the last segment of
/// their qualified name and by simple name: a scan of every callable per
/// reference took half of a large tree's run.
struct ReferenceIndex<'g> {
    by_tail: HashMap<&'g str, Vec<&'g CallableNode>>,
    by_simple_name: HashMap<&'g str, Vec<&'g CallableNode>>,
}

impl<'g> ReferenceIndex<'g> {
    fn new(graph: &'g Graph) -> Self {
        let mut index = Self {
            by_tail: HashMap::new(),
            by_simple_name: HashMap::new(),
        };
        for callable in graph
            .callables
            .values()
            .filter(|callable| callable.language == "python" && !callable.synthetic)
        {
            let qualified = callable.qualified_name.as_str();
            let tail = qualified.rsplit('.').next().unwrap_or(qualified);
            index.by_tail.entry(tail).or_default().push(callable);
            index
                .by_simple_name
                .entry(callable.simple_name.as_str())
                .or_default()
                .push(callable);
        }
        index
    }
}

fn reference_targets(index: &ReferenceIndex<'_>, reference: &str) -> Vec<CallableId> {
    let reference = reference.replace(char::is_whitespace, "");
    let suffix = format!(".{reference}");
    let tail = reference.rsplit('.').next().unwrap_or(&reference);
    let mut targets: Vec<_> = index
        .by_tail
        .get(tail)
        .into_iter()
        .flatten()
        .filter(|callable| {
            callable.qualified_name == reference
                || callable.qualified_name.ends_with(&suffix)
        })
        .map(|callable| callable.id)
        .collect();
    if targets.is_empty()
        && let Some((owner, method)) = reference.rsplit_once('.')
        && owner
            .rsplit('.')
            .next()
            .is_some_and(|name| name.starts_with(char::is_uppercase))
    {
        // Python permits `Derived.inherited_method` even though the callable
        // declaration belongs to `Base`. Resolve the method leaf only after
        // the exact class-qualified lookup failed.
        targets.extend(
            index
                .by_simple_name
                .get(method)
                .into_iter()
                .flatten()
                .filter(|callable| callable.kind == CallableKind::Method)
                .map(|callable| callable.id),
        );
    } else if targets.is_empty() && !reference.contains('.') {
        targets.extend(
            index
                .by_simple_name
                .get(reference.as_str())
                .into_iter()
                .flatten()
                .map(|callable| callable.id),
        );
    }
    targets.sort_unstable();
    targets.dedup();
    if targets.len() > MAX_DYNAMIC_TARGETS {
        engine::note(engine::Cap::DynamicTargets);
        Vec::new()
    } else {
        targets
    }
}

fn scan_local_nodes(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>), root: bool) {
        if !root
            && matches!(
                node.kind(),
                "function_definition" | "class_definition" | "lambda"
            )
        {
            return;
        }
        visit(node);
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit, false);
        }
    }
    walk(node, &mut visit, true);
}

fn scan_all_calls(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>)) {
        if node.kind() == "call" {
            visit(node);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit);
        }
    }
    walk(node, &mut visit);
}

fn scan_calls(node: Node<'_>, mut visit: impl FnMut(Node<'_>)) {
    fn walk(node: Node<'_>, visit: &mut dyn FnMut(Node<'_>), root: bool) {
        if !root
            && matches!(
                node.kind(),
                "function_definition" | "class_definition" | "lambda"
            )
        {
            return;
        }
        if node.kind() == "call" {
            visit(node);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            walk(child, visit, false);
        }
    }
    walk(node, &mut visit, true);
}

fn exact_node(tree: &Tree, start: usize, end: usize) -> Option<Node<'_>> {
    let node = tree.root_node().descendant_for_byte_range(start, end)?;
    if node.start_byte() == start && node.end_byte() == end {
        Some(node)
    } else {
        find_exact(node, start, end)
    }
}

fn find_exact(node: Node<'_>, start: usize, end: usize) -> Option<Node<'_>> {
    if node.start_byte() == start && node.end_byte() == end {
        return Some(node);
    }
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .find_map(|child| find_exact(child, start, end))
}

fn first_named(node: Node<'_>) -> Option<Node<'_>> {
    node.named_child(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_types_its_receiver_only_from_type_evidence() {
        let record = |hint: &str, provenance: &str| -> AuditUnresolvedCall {
            serde_json::from_str(&format!(
                r#"{{"src": "C524n1sasq3", "file": "Ffctelg89k0", "site_line": 1,
                    "site_byte": 0, "name": "all", "receiver_hint": "{hint}",
                    "reason": {{"stage": "fanout-cap-exceeded",
                                "detail": {{"candidates": 2}}}}{provenance}}}"#
            ))
            .unwrap()
        };
        let source = b"query.all()\nform.all()\n";
        let registry = PluginRegistry::with_v1_plugins();
        let pool = ParserPool::new(&registry);
        let parsed = pool.parse("python", source).unwrap();
        let root = parsed.tree.root_node();
        let callee = |start: usize, end: usize| {
            let node = root.descendant_for_byte_range(start, end).unwrap();
            assert_eq!(node.kind(), "attribute");
            node
        };
        let (untyped, retyped) = (&callee(0, 9), &callee(12, 20));
        // The receiver as written is no type.
        assert_eq!(
            refusal_receiver_type(*untyped, &record("query", ""), source),
            None
        );
        // Propagation rewrote the receiver to a class.
        assert_eq!(
            refusal_receiver_type(*retyped, &record("app.forms.Form", ""), source),
            Some("Form")
        );
        // A declaration typed it, even under the name as written.
        assert_eq!(
            refusal_receiver_type(
                *untyped,
                &record("query", r#", "receiver_provenance": "param-annotation""#),
                source
            ),
            Some("query")
        );
    }

    #[test]
    fn exact_names_and_regex_fallback_match_the_same_language() {
        for pattern in [
            r"^a\.b$", "^a$", r"^a+b$", r".*x$", "x$", "^é$", "^a.b$", r"(?i)^a$", "^$",
            "a|b",
        ] {
            let matcher = NamePattern::new(pattern).unwrap();
            let regex = Regex::new(pattern).unwrap();
            for name in [
                "", "a", "A", "a.b", "axb", "a.b\n", "ab", "aaab", "é", "éx", "foo.a.b",
            ] {
                assert_eq!(
                    matcher.is_match(name),
                    regex.is_match(name),
                    "{pattern:?} against {name:?}"
                );
            }
        }
    }

    #[test]
    fn selector_ports_are_unambiguous() {
        assert_eq!(
            Selector::parse("input@#1", true).unwrap().port,
            Port::Index(1)
        );
        assert_eq!(
            Selector::parse("sink@data", false).unwrap().port,
            Port::Name("data".into())
        );
        assert_eq!(
            Selector::parse("mail@host:25", false).unwrap().port,
            Port::Any
        );
        let global = Selector::parse("global:(^|\\.)secret$", true).unwrap();
        assert!(global.matches_global("module.secret"));
        assert!(!global.matches(["module.secret"]));
        assert_eq!(
            SanitizerSelector::parse("clean@value").unwrap().port,
            Port::Name("value".into())
        );
        for malformed in ["sink$@#no", "sink@#-1", "sink@#"] {
            assert!(Selector::parse(malformed, false).is_err(), "{malformed}");
            assert!(SanitizerSelector::parse(malformed).is_err(), "{malformed}");
        }
        assert_eq!(Selector::parse("source@*", true).unwrap().port, Port::Any);
        for public_misuse in ["public:api$", "public:api$@return", "public:global:x@*"] {
            assert!(
                Selector::parse(public_misuse, true).is_err(),
                "{public_misuse}"
            );
        }
        assert!(Selector::parse("public:api$@*", false).is_err());
        assert!(Selector::parse("public:api$@*", true).unwrap().public);
        assert_eq!(Selector::parse("sink@*", false).unwrap().port, Port::Any);
    }

    #[test]
    fn only_call_and_matched_dynamic_edges_are_invocations() {
        let span = |start: usize| start..start + 4;
        for role in [EdgeRole::Call, EdgeRole::Dynamic, EdgeRole::Mapped] {
            assert!(edge_matches(role, 3, span(3), span(0)), "{role:?}");
            assert!(!edge_matches(role, 9, span(3), span(0)), "{role:?}");
            // Byte 0 is a real site when the callee expression starts
            // there, and unmatched when the callee starts later.
            assert!(edge_matches(role, 0, span(0), span(0)), "{role:?}");
            assert!(!edge_matches(role, 0, span(8), span(0)), "{role:?}");
        }
        for role in [
            EdgeRole::Registration,
            EdgeRole::Read,
            EdgeRole::Mapping,
            EdgeRole::Handoff,
            EdgeRole::Response,
            EdgeRole::Boundary,
        ] {
            assert!(!edge_matches(role, 3, span(3), span(0)), "{role:?}");
        }
    }

    #[test]
    fn only_hand_offs_registrations_and_boundaries_claim_a_call() {
        let callee = 3..7;
        let call = 0..20;
        for role in [
            EdgeRole::Handoff,
            EdgeRole::Response,
            EdgeRole::Boundary,
            EdgeRole::Mapping,
            EdgeRole::Read,
        ] {
            assert!(
                edge_claims(role, 4, callee.clone(), call.clone(), false),
                "{role:?}"
            );
            assert!(
                !edge_claims(role, 9, callee.clone(), call.clone(), false),
                "{role:?}"
            );
        }
        // A registration site is in the registrar call's arguments, and
        // claims it only when no nested call owns the site.
        assert!(edge_claims(
            EdgeRole::Registration,
            15,
            callee.clone(),
            call.clone(),
            false
        ));
        assert!(!edge_claims(
            EdgeRole::Registration,
            15,
            callee.clone(),
            call.clone(),
            true
        ));
        assert!(!edge_claims(
            EdgeRole::Registration,
            21,
            callee.clone(),
            call.clone(),
            false
        ));
        for role in [EdgeRole::Call, EdgeRole::Dynamic, EdgeRole::Mapped] {
            assert!(
                !edge_claims(role, 4, callee.clone(), call.clone(), false),
                "{role:?}"
            );
        }
    }

    #[test]
    fn edge_index_keeps_every_edge_with_its_role() {
        use cgg_core::graph::CallEdge;

        let cases = [
            (Via::Direct, EdgeRole::Call),
            (Via::Dynamic, EdgeRole::Dynamic),
            (Via::Reference, EdgeRole::Registration),
            (Via::Property, EdgeRole::Read),
            (Via::Ffi("kv-python".into()), EdgeRole::Mapped),
            (Via::Ffi("future-unknown".into()), EdgeRole::Mapping),
            (Via::Descriptor("grpc".into()), EdgeRole::Handoff),
            (Via::Dispatch("http".into()), EdgeRole::Response),
            (Via::Dispatch("grpc".into()), EdgeRole::Response),
            (Via::Dispatch("celery".into()), EdgeRole::Handoff),
            (Via::Dispatch("inversify-di".into()), EdgeRole::Dynamic),
            (Via::FrameworkEntry("flask".into()), EdgeRole::Handoff),
            (Via::External, EdgeRole::Boundary),
            (Via::Stdlib, EdgeRole::Boundary),
        ];
        for (via, role) in cases {
            let mut graph = Graph::new();
            graph.edges.push(CallEdge {
                src: CallableId::new(1),
                dst: CallableId::new(2),
                // A synthetic byte-0 site must survive: the role, not the
                // offset, decides whether it is an invocation.
                site_byte: 0,
                via,
                ..CallEdge::default()
            });
            let index = edge_index(&graph);
            let entries = index.get(&CallableId::new(1)).expect("the edge is kept");
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].site, 0);
            assert_eq!(entries[0].dst, CallableId::new(2));
            assert_eq!(entries[0].role, role);
        }
    }
}
