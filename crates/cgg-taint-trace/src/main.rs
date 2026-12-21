//! `cgg-taint-trace` command-line entry point.
//!
//! A thin shim over [`cgg_taint_trace::trace`]. The allocator, every write
//! and the exit code live here; the library does none of them.
//!
//! Exit codes: 0 no finding (or any, with `--no-fail`), 3 findings (as
//! `cgg --fail-on-dead`), 1 error (a selector or rules file the library
//! rejects included), 2 a command line clap cannot parse.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};

use cgg_taint_trace::{
    GraphSource, RulesSource, SUPPORTED_LANGUAGES, TraceOptions, render_text, trace,
};

#[global_allocator]
static ALLOC: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Format {
    Text,
    Json,
}

/// Trace Python, JavaScript and TypeScript values from sources to sinks
/// over a call graph cgg wrote.
///
/// Write the graph first (`cgg . -t json -o graph.json`, or a mermaid
/// diagram), then run this from the same directory, or pass --root.
#[derive(Debug, Parser)]
#[command(name = "cgg-taint-trace", version = cgg_core::CGG_VERSION)]
struct Cli {
    /// The graph: a cgg `-t json` document or a cgg mermaid diagram
    /// (`-` reads stdin).
    #[arg(required_unless_present = "list_languages")]
    graph: Option<PathBuf>,

    /// Directory the graph's file paths are relative to (where cgg ran);
    /// for a mermaid graph, the tree to reanalyze for call sites.
    #[arg(long, default_value = ".")]
    root: PathBuf,

    /// Source selector: a regex over qualified call names, `@return`
    /// (default) or `@#N`/`@name`/`@*` for a callable's parameters;
    /// `global:` and `literal:` prefixes, `public:REGEX@*` for every
    /// parameter of the library's public functions, and
    /// `receiver:http.server`/`socketserver`/`tornado`/`aiohttp` for
    /// request data on a handler's `self`. A call selector may end in
    /// `?#N=REGEX` (or `?NAME=REGEX` for a keyword argument): only calls
    /// whose argument N is a string literal the regex matches. Repeatable.
    #[arg(long = "source", value_name = "SELECTOR")]
    sources: Vec<String>,

    /// Sink selector: a regex, `@#N`, `@name` or `@*` for the argument
    /// that must not be tainted, optionally `?#N=REGEX`/`?NAME=REGEX`.
    /// `sql` is the SQL text argument of every call cgg labels as sending
    /// SQL (bound parameters never), `sql:write,schema` only the calls of
    /// those statement groups (read, write, schema, proc, transaction;
    /// none for calls with no group). Repeatable.
    #[arg(long = "sink", value_name = "SELECTOR")]
    sinks: Vec<String>,

    /// Sanitizer selector: a call whose result is clean, optionally
    /// `?#N=REGEX`/`?NAME=REGEX`. Repeatable.
    #[arg(long = "sanitizer", value_name = "SELECTOR")]
    sanitizers: Vec<String>,

    /// JSON rules (`{"rules": [...], "transforms": [...], "tito": [...], "models": [...]}`).
    #[arg(long, value_name = "FILE")]
    rules: Option<PathBuf>,

    /// Trace only this language (`python`, `javascript`, `typescript`).
    /// Repeatable; default every language the graph holds.
    #[arg(long = "language", value_name = "LANG")]
    languages: Vec<String>,

    /// Trace minified or bundled JavaScript too (`name.min.js`, or a line
    /// over 2,000 bytes), which is skipped by default.
    #[arg(long)]
    include_minified: bool,

    /// Also report the flows a sanitizer stopped, naming the sanitizer
    /// and where it applied. Never changes the findings.
    #[arg(long)]
    report_sanitized: bool,

    /// Print the languages cgg-taint-trace traces (one per line, or a
    /// JSON array with `-t json`) and exit.
    #[arg(long)]
    list_languages: bool,

    /// Bind no Python method call by name alone. By default a call cgg
    /// left unresolved for want of the receiver's type may reach the
    /// in-tree methods of its name, only where the receiver's value
    /// carries a class that dispatches to them.
    #[arg(long)]
    no_name_fanout: bool,

    /// Follow no graph edge cgg marks with one of these uncertainty causes
    /// (comma-separated: name-only, candidates, guessed-type, overloads,
    /// preprocessor, shared-include, out-of-scope, unreachable; or all).
    /// By default every edge is followed and each graph step carries the
    /// edge's confidence and cause.
    #[arg(long, value_name = "CAUSES")]
    skip_uncertain: Vec<String>,

    /// Opt in to a second pass: when the first pass hits a lossy cap or
    /// does not converge, trace again over the edges cgg marks with no
    /// uncertainty cause (no by-name fan-out) and add the flows the caps
    /// cost (`stats.certain_pass`). Slower where it runs.
    #[arg(long)]
    certain_pass: bool,

    /// Test-only: run the certain-edges pass (implies --certain-pass) even
    /// when the first pass does not need it.
    #[arg(long, hide = true)]
    force_certain_pass: bool,

    /// Report format.
    #[arg(short = 't', long, value_enum, default_value = "text")]
    format: Format,

    /// Write the report here instead of stdout.
    #[arg(short = 'o', long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Worker threads for a mermaid graph's reanalysis (0 = cgg's default).
    #[arg(long, default_value_t = 0)]
    jobs: usize,

    /// Exit 0 even when findings exist.
    #[arg(long)]
    no_fail: bool,

    /// Print no notes on stderr.
    #[arg(short, long)]
    quiet: bool,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            let code = e.exit_code();
            e.print().ok();
            return ExitCode::from(code as u8);
        }
    };
    match run(&cli) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("cgg-taint-trace: error: {e:#}");
            ExitCode::from(1)
        }
    }
}

fn run(cli: &Cli) -> anyhow::Result<ExitCode> {
    if cli.list_languages {
        let mut body = Vec::new();
        match cli.format {
            Format::Text => {
                for language in SUPPORTED_LANGUAGES {
                    writeln!(body, "{language}")?;
                }
            }
            Format::Json => {
                serde_json::to_writer(&mut body, SUPPORTED_LANGUAGES)?;
                body.push(b'\n');
            }
        }
        match &cli.output {
            Some(path) => fs::write(path, &body)?,
            None => io::stdout().write_all(&body)?,
        }
        return Ok(ExitCode::SUCCESS);
    }
    let Some(graph) = &cli.graph else {
        anyhow::bail!("no graph given");
    };
    let graph = if graph.as_os_str() == "-" {
        let mut text = String::new();
        io::Read::read_to_string(&mut io::stdin(), &mut text)?;
        GraphSource::Text(text)
    } else {
        GraphSource::Path(graph.clone())
    };
    let outcome = trace(&TraceOptions {
        root: cli.root.clone(),
        sources: cli.sources.clone(),
        sinks: cli.sinks.clone(),
        sanitizers: cli.sanitizers.clone(),
        rules: cli.rules.clone().map(RulesSource::Path),
        jobs: cli.jobs,
        languages: cli.languages.clone(),
        include_minified: cli.include_minified,
        report_sanitized: cli.report_sanitized,
        no_name_fanout: cli.no_name_fanout,
        skip_uncertain: cli.skip_uncertain.clone(),
        certain_pass: cli.certain_pass,
        force_certain_pass: cli.force_certain_pass,
        ..TraceOptions::new(graph)
    })?;
    if !cli.quiet {
        for note in &outcome.notes {
            eprintln!("cgg-taint-trace: {note}");
        }
    }
    let mut body = Vec::new();
    match cli.format {
        Format::Text => render_text(&outcome.report, &mut body)?,
        Format::Json => {
            serde_json::to_writer_pretty(&mut body, &outcome.report)?;
            body.push(b'\n');
        }
    }
    match &cli.output {
        Some(path) => fs::write(path, &body)?,
        None => io::stdout().write_all(&body)?,
    }
    Ok(if outcome.report.findings.is_empty() || cli.no_fail {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(3)
    })
}
