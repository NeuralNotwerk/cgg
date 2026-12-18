//! `cgg-taint-trace` command-line entry point.
//!
//! A thin shim over [`cgg_taint_trace::trace`]. The allocator, every write
//! and the exit code live here; the library does none of them.
//!
//! Exit codes: 0 no finding, 3 findings (as `cgg --fail-on-dead`), 1 error,
//! 2 bad arguments.

use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, ValueEnum};

use cgg_taint_trace::{GraphSource, RulesSource, TraceOptions, render_text, trace};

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
    graph: PathBuf,

    /// Directory the graph's file paths are relative to (where cgg ran);
    /// for a mermaid graph, the tree to reanalyze for call sites.
    #[arg(long, default_value = ".")]
    root: PathBuf,

    /// Source selector: a regex over qualified call names, `@return`
    /// (default) or `@#N`/`@name`/`@*` for a callable's parameters;
    /// `global:` and `literal:` prefixes, `public:REGEX@*` for every
    /// parameter of the library's public functions, and
    /// `receiver:http.server`/`socketserver`/`tornado`/`aiohttp` for
    /// request data on a handler's `self`. Repeatable.
    #[arg(long = "source", value_name = "SELECTOR")]
    sources: Vec<String>,

    /// Sink selector: a regex, `@#N`, `@name` or `@*` for the argument
    /// that must not be tainted. Repeatable.
    #[arg(long = "sink", value_name = "SELECTOR")]
    sinks: Vec<String>,

    /// Sanitizer selector: a call whose result is clean. Repeatable.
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

    /// Bind no Python method call by name alone. By default a call cgg
    /// left unresolved for want of the receiver's type may reach the
    /// in-tree methods of its name, only where the receiver's value
    /// carries a class that dispatches to them.
    #[arg(long)]
    no_name_fanout: bool,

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
    let graph = if cli.graph.as_os_str() == "-" {
        let mut text = String::new();
        io::Read::read_to_string(&mut io::stdin(), &mut text)?;
        GraphSource::Text(text)
    } else {
        GraphSource::Path(cli.graph.clone())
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
        no_name_fanout: cli.no_name_fanout,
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
