// Pipeline helpers thread run state explicitly rather than through a
// context struct, which keeps each stage's inputs visible at the call
// site. The arity is the point, not an accident.
#![allow(clippy::too_many_arguments)]
// See cgg-lang/src/lib.rs: the `..Default::default()` spreads are
// deliberate source-compatibility for future optional fields.
#![allow(clippy::needless_update)]
//! The `cgg` pipeline, as a library.
//!
//! ```text
//! walker -> language detector -> parser pool -> extract
//!        -> build Graph -> resolvers -> query -> format + audit
//! ```
//!
//! `src/main.rs` is a thin shim over this: it parses the command line,
//! installs the tracing subscriber and the global allocator, and calls
//! [`analyze`]. Everything that decides what the graph *contains* lives
//! here, so a second consumer — the Python extension module in
//! `crates/cgg-py` — runs the identical pipeline in the identical order
//! rather than reassembling one from the library crates. CLAUDE.md is
//! explicit that the resolver ordering is load-bearing; a second copy of
//! it would drift from this one silently.

mod auto_imports;
pub mod cli;
pub mod emit;
// Public: a library caller naming `--rollup-by` needs to name a
// `RollupLevel`, and `RunOptions` carries one.
pub mod rollup;

// Private: consumers reach these types through the re-exports below, and
// the modules themselves have no out-of-crate callers.
mod annotation_routes;
mod deadcode;
mod deleted;
pub mod externals_report;
mod options;
mod outcome;
mod package_manifest;
mod query;
mod replay;
mod route_constants;
mod since;
mod stable_ids;
mod tokens;
pub mod unreferenced_report;
mod wrappers;

use stable_ids::StableIds;

pub use options::RunOptions;
pub use outcome::{Emission, RunOutcome, UnreferencedFinding};

/// Everything needed to call this crate, re-exported.
///
/// A consumer had to add `cgg-format` and `anyhow` to its own manifest
/// just to *use* the API: `analyze` returns `anyhow::Result`, and
/// [`emit::graph_to_string`] takes a `cgg_format::OutputFormat`. Naming a
/// dependency you never `use` directly is a papercut, and worse, it lets
/// a consumer's version drift from the one this crate was built against.
///
/// These are the same types, not wrappers — `cgg::OutputFormat` *is*
/// `cgg_format::OutputFormat`, so a value crosses between them freely.
/// The graph types are re-exported below, on the imports this module
/// already needed, rather than listed twice.
pub use anyhow::Error;
pub use cgg_core as core;
pub use cgg_format::OutputFormat;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::Context;
pub use anyhow::Result;

use rayon::prelude::*;

use cgg_core::audit::{
    AuditCallableRef, AuditEvent, AuditFileRecord, RunMetrics, SkipReason,
};
use cgg_core::graph::FileRecord as GraphFileRecord;
pub use cgg_core::graph::{
    CallEdge, CallableKind, CallableNode, Confidence, Graph, Uncertainty, Via,
};
use cgg_core::ids::ResolverId;
pub use cgg_core::ids::{CallableId, FileId};
use cgg_core::{DefVariant, FileAliases, FileFacts, build_known_names};
use cgg_lang::plugins::cpp_ns_macros::NamespaceEvent;
use cgg_lang::{
    PluginRegistry,
    detect::{DetectVerdict, LanguageDetector},
    parser::ParserPool,
};
use cgg_resolve::intra_file::{DefIdMap, link_file_in};
use cgg_walk::{WalkConfig, walk};

/// Every language id cgg can analyze, in registry order.
///
/// Read off the plugin registry rather than listed anywhere. The count has
/// changed with almost every release, and `scripts/docs-check.py` exists
/// because every hand-maintained copy of it in this repo has been wrong at
/// some point.
pub fn plugin_ids() -> Vec<&'static str> {
    PluginRegistry::with_v1_plugins()
        .all()
        .iter()
        .map(|p| p.id())
        .collect()
}

/// Run the whole pipeline and return what it produced.
///
/// Performs no I/O beyond reading the source tree: no writes, no stdout,
/// no stderr, no `process::exit`. Diagnostics come back as
/// [`RunOutcome::notices`], and everything the run writes — diagnostics and
/// artifacts alike — as [`RunOutcome::transcript`]. `cgg`'s own front end is
/// [`emit::all`] applied to the result.
///
/// Runs inside a worker pool sized by [`RunOptions::jobs`], which every
/// `par_iter` in the pipeline inherits — including those in
/// `cgg_resolve::cross_file` and `cgg_resolve::frameworks`. Per-call, not
/// global: the global pool can only be set once, so a second call would
/// silently reuse the first's thread count.
///
/// Safe to call concurrently. Extraction's two switches — the dead-code
/// signals and the user-supplied registrar verbs — travel in a
/// [`cgg_lang::ExtractCtx`] built per run, so there is no shared state for
/// two analyses to fight over. They were process-globals through 0.5.0,
/// which forced this function to hold a process-wide lock for its whole
/// duration.
/// The default duck-typing fan-out cap, re-exported so front ends can
/// name the same default the CLI does rather than hard-coding 5.
pub fn cross_file_default_fanout_cap() -> u32 {
    cgg_resolve::cross_file::DEFAULT_FANOUT_CAP as u32
}

/// Stack size for every thread that runs analysis work — the pool
/// workers and the thread that hosts the run.
///
/// The per-language extractors and the `-n 0` path DFS are recursive, so
/// a deeply nested file or a very long call chain descends deep. The
/// default 2 MiB thread stack overflows at roughly 2,000 levels, which
/// **aborts the process** on input as ordinary as a long `a + b + c …`
/// expression — and a stack overflow is not a panic, so the `catch_unwind`
/// in the C/Python/Node front ends cannot save the host. This gives every
/// analysis thread generous headroom; [`MAX_TREE_DEPTH`] and the path DFS
/// cap are the actual bound, this is the margin under them.
const ANALYZE_STACK_SIZE: usize = 128 * 1024 * 1024;

/// Deepest syntax tree the extractors will walk. A file whose tree nests
/// deeper is skipped with [`cgg_core::audit::SkipReason::TooDeep`] rather
/// than walked, so recursion depth is bounded regardless of how hostile
/// or machine-generated the input is.
///
/// Measured in *tree* levels, which is not source nesting one-for-one: a
/// nested call costs two (`call` → `argument_list` → `call`), a nested
/// list or a chained `+` costs one. So this admits roughly 2,000 nested
/// calls or 4,000 nested operators — far beyond hand-written code and
/// about double the depth that used to abort the process — while
/// [`ANALYZE_STACK_SIZE`] leaves even a debug build's larger frames a
/// wide margin under it.
const MAX_TREE_DEPTH: usize = cgg_lang::MAX_NESTING;

/// A line longer than this marks a minified or bundled file (WS14): no
/// parameter/local scope evidence is collected for it.
const MINIFIED_LINE_BYTES: usize = cgg_lang::MINIFIED_LINE_BYTES;

pub fn analyze(opts: &RunOptions) -> Result<RunOutcome> {
    // Host the whole run on a thread with a large stack. Extraction and
    // the `-n 0` path DFS recurse, and rayon lets the calling thread join
    // the pool's work — so both the pool workers (sized below) and this
    // hosting thread must have the headroom, or a deep input could still
    // overflow whichever thread happened to touch it. `scope` lets the
    // thread borrow `opts` without a `'static` bound.
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("cgg-analyze".into())
            .stack_size(ANALYZE_STACK_SIZE)
            .spawn_scoped(scope, || analyze_hosted(opts))
            .expect("spawning the analysis host thread")
            .join()
            .unwrap_or_else(|payload| {
                Err(match opts.timeout_ms {
                    Some(ms) if payload.is::<cgg_core::deadline::TimedOut>() => {
                        anyhow::anyhow!(
                            "analysis stopped: it reached its time limit of {ms} ms"
                        )
                    }
                    _ => anyhow::anyhow!("analysis thread panicked"),
                })
            })
    })
}

/// The body of [`analyze`], always running on the large-stack host thread.
fn analyze_hosted(opts: &RunOptions) -> Result<RunOutcome> {
    // One limit for the whole run, `deleted`'s analysis of the base revision
    // included. A limit too far off for the clock is none.
    let deadline = opts.timeout_ms.and_then(|ms| {
        std::time::Instant::now().checked_add(std::time::Duration::from_millis(ms))
    });
    cgg_core::deadline::set(deadline);
    // A replay reads a finished graph instead of a source tree, so there
    // is nothing here for a worker pool to do — building one would cost
    // more than the whole run. It still runs on the host thread, because
    // `--from-graph … -n 0` runs the same recursive path DFS.
    if opts.from_graph.is_some() {
        return replay::replay(opts);
    }
    // `jobs: 0` means half the PHYSICAL cores. rayon defaults to one per
    // LOGICAL cpu, which on an SMT machine is double that — and cgg's hot
    // loops are allocator-bound, so siblings contend rather than add.
    let jobs = if opts.jobs > 0 {
        opts.jobs
    } else {
        cgg_core::cpu::default_jobs()
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .stack_size(ANALYZE_STACK_SIZE)
        .start_handler(move |_| cgg_core::deadline::set(deadline))
        .build()
        .context("building the worker thread pool")?;
    pool.install(|| analyze_in_pool(opts))
}

/// The pipeline proper. Always called inside [`analyze`]'s thread pool.
fn analyze_in_pool(opts: &RunOptions) -> Result<RunOutcome> {
    // No "cgg starting" line here. It names the output format, which is a
    // `Cli` concern that never reaches `RunOptions`, and emitting an
    // application's startup banner is the application's call for the same
    // reason installing the subscriber is. `main.rs` logs it.
    if opts.paths.is_empty() {
        return Err(anyhow::anyhow!("no input paths given"));
    }
    opts.check_path_query().map_err(|e| anyhow::anyhow!(e))?;
    if opts.externals.is_some() && (opts.include_external || opts.include_stdlib) {
        return Err(anyhow::anyhow!(
            "--externals replaces --include-external / --include-stdlib: it mints \
             the same leaves, attributed to their library; pass only --externals \
             (use --externals=all to include stdlib calls)"
        ));
    }

    // Diagnostics, in the order the run produces them. `emit::all` writes
    // these verbatim; nothing here touches a file descriptor.
    let mut transcript: Vec<Emission> = Vec::new();

    // Read here rather than in `analyze`: this function already runs inside
    // the pool, so this is the width the work actually ran at.
    let jobs = rayon::current_num_threads();

    for p in &opts.paths {
        if !p.exists() {
            return Err(anyhow::anyhow!(
                "input path does not exist: {}",
                p.display()
            ));
        }
    }

    // Dead-code mode biases every knob toward false negatives. Edges
    // that only ever mark something live are switched on; node-only
    // additions, which would be reported as findings themselves, are
    // switched off. The rule: enable anything that can add inbound
    // edges, disable anything that can only add nodes.
    // `--why-live` and `--write-roots` are both questions about the
    // dead-code model, so they turn it on rather than requiring the user
    // to remember `--dead-code` as well. `--write-roots` without it used
    // to emit an ordinary graph — a silent no-op wearing the costume of
    // a baseline.
    let dead_mode = opts.dead_mode();
    // Shadowed so no later `opts.` read can bypass the adjustment.
    let opts = &if dead_mode {
        RunOptions {
            reference_edges: true,
            dynamic_dispatch: true,
            include_external: false,
            include_stdlib: false,
            ..opts.clone()
        }
    } else {
        opts.clone()
    };

    // The config file is read on every run, not only in dead-code mode:
    // it carries local framework rules, and entry nodes are on by
    // default. Discovery starts from the analyzed paths so that
    // `cgg /path/to/project` from elsewhere still finds that project's
    // rules — searching only the working directory made a present config
    // silently do nothing.
    let config_path = match &opts.roots {
        Some(p) => Some(p.clone()),
        None => deadcode::config::DeadCodeConfigFile::discover_for(
            &opts.paths,
            std::env::current_dir().ok().as_deref(),
        ),
    };
    let config = match &config_path {
        // Named by the caller: read as given.
        Some(p) if opts.roots.is_some() => deadcode::config::DeadCodeConfigFile::load(p)?,
        Some(p) => deadcode::config::DeadCodeConfigFile::load_discovered(p)?,
        None => deadcode::config::DeadCodeConfigFile::default(),
    };

    // Argument capture is gated on the built-in registrar verbs, so a user
    // rule naming a verb cgg does not ship would be inert without this.
    // Lowercased once here rather than compared case-insensitively per call
    // site, and owned by this run alone.
    let extra_verbs: std::collections::HashSet<String> = config
        .frameworks
        .iter()
        .flat_map(|r| r.registrars.iter())
        // The slot (`Agent:tools`) is not part of the verb. The gate asks
        // the callee's last segment (`tool` of `server.tool`), so a dotted
        // user registrar is keyed by that too; the rule engine still checks
        // the receiver.
        .flat_map(|v| {
            let lower = cgg_core::frameworks::split_registrar_slot(v)
                .0
                .to_ascii_lowercase();
            let verb = lower
                .rsplit(['.', ':'])
                .next()
                .unwrap_or(&lower)
                .to_string();
            [lower, verb]
        })
        .collect();
    // Every worker shares this by reference; extraction pays a pointer.
    // Receiver-carrying value references only ever become reference
    // edges, which an ordinary run drops — so only a run that keeps them
    // (`--reference-edges`, or `--dead-code`, which forces it) records them.
    let extract_ctx = cgg_lang::ExtractCtx::new(dead_mode, &extra_verbs)
        .with_reference_sites(opts.reference_edges)
        .with_externals(opts.externals.is_some())
        .with_property_sites(opts.property_edges)
        .with_user_rules(&config.frameworks);

    if opts.profile {
        cgg_core::profile::enable();
    }

    let started = Instant::now();

    // --- Phase 1: walk -----------------------------------------------------
    let cfg = WalkConfig {
        roots: opts.paths.clone(),
        extra_ignore_file: opts.ignore_file.clone(),
        skip_minified: opts.skip_minified,
        allow_dirs: opts.allow_dirs.clone(),
        ..Default::default()
    };
    let walk_started = Instant::now();
    let outcome = walk(&cfg).context("walking input paths")?;
    let walk_ms = walk_started.elapsed().as_secs_f64() * 1000.0;
    // An extractor reading a file besides its own (Angular `templateUrl`,
    // a package manifest, markup beside a code-behind) reads only one the
    // walk admitted, under a root; above it, only the manifests that name
    // a subdirectory's package (`cgg_lang::tree_files`).
    // Under a root a manifest git ignores is read too: it may be committed.
    let manifests = cgg_walk::gitignored_manifests(
        &cfg,
        &outcome,
        &cgg_lang::tree_files::ANCESTOR_MANIFESTS,
    )
    .context("looking for ignored manifests")?;
    let tree_files = cgg_lang::TreeFiles::new(
        outcome
            .candidates
            .iter()
            .map(|c| c.path.clone())
            .chain(manifests),
        &opts.paths,
    );
    let extract_ctx = extract_ctx.with_tree_files(&tree_files);

    // --- Phase 2: detect + parse + extract --------------------------------
    let registry = PluginRegistry::with_v1_plugins();
    let detector = LanguageDetector::new(&registry).with_tree_files(&tree_files);
    let pool = ParserPool::new(&registry);

    let mut events: Vec<AuditEvent> =
        Vec::with_capacity(outcome.candidates.len() + outcome.skips.len() + 2);
    events.push(AuditEvent::RunStarted {
        cgg_version: cgg_core::CGG_VERSION.to_string(),
        argv: std::env::args().collect(),
    });

    let metrics = RunMetrics {
        files_discovered: (outcome.candidates.len() + outcome.skips.len()) as u64,
        ..Default::default()
    };
    let mut metrics = metrics;

    let lang_filter: Vec<&str> = opts.lang.iter().map(|s| s.as_str()).collect();
    let langs_enabled =
        |lang: &str| -> bool { lang_filter.is_empty() || lang_filter.contains(&lang) };

    let parse_started = Instant::now();
    let mut stable_ids = StableIds::new();
    let id_roots = stable_ids::id_roots(&opts.paths);

    // Collected facts per file, used by the intra-file linker below.
    let mut all_facts: Vec<FileFacts> = Vec::new();
    // Audit-grade per-file records, enriched as we go.
    let mut file_records: Vec<AuditFileRecord> = Vec::new();

    // Graph under construction.
    let mut graph = Graph::new();
    // (FileId, def-index) -> CallableId.
    let mut def_ids: DefIdMap = DefIdMap::new();

    // --- Parallel phase: detect + read + hash + parse + extract -----------
    // Each candidate is processed independently; results are merged below.
    struct FileResult {
        path: std::path::PathBuf,
        lang: String,
        detected_via: String,
        hash: String,
        size_bytes: u64,
        lines: u32,
        parse_ms: f64,
        parse_status: String,
        facts: Option<FileFacts>,
    }
    // Clippy flags this as a large-variant enum (`FileResult` ~368
    // bytes vs `Skipped` ~56). Boxing would shrink the Vec element but
    // adds an allocation per analyzed file; measured at 2941ms either
    // way, i.e. inside the noise floor. Left unboxed because the
    // unmeasured version of this change is exactly the kind that gets
    // shipped on a plausible-sounding rationale.
    #[allow(clippy::large_enum_variant)]
    enum FileOutcome {
        Analyzed(FileResult),
        Skipped {
            path: std::path::PathBuf,
            reason: SkipReason,
        },
    }

    // The worker pool is built by `analyze` and entered with
    // `ThreadPool::install`, so every `par_iter` below — here, in type
    // propagation, in the intra-file link, and inside cross_file and
    // frameworks — inherits it. Nothing sets a *global* pool any more.
    // `lombok.config` files by directory, for the Java plugin's Lombok
    // naming defaults.
    let lombok_files = lombok_configs(&outcome.candidates);
    // The `using`s each C# project declares for all its files.
    let cs_usings = langs_enabled("csharp")
        .then(|| cs_project_usings(&outcome.candidates, &tree_files))
        .flatten();
    // Jinja/Django templates are read as Python only in a run holding
    // Python (`cgg_lang::jinja`).
    let jinja_on = langs_enabled("python")
        && outcome
            .candidates
            .iter()
            .any(|c| c.path.extension().and_then(|e| e.to_str()) == Some("py"));
    // One file, detected, read, parsed and extracted. `wrappers` are the
    // in-tree registrar wrappers it calls, on its re-extraction only.
    let process = |cand: &cgg_walk::FileCandidate,
                   wrappers: Option<&cgg_lang::WrapperCalls>,
                   namespaces: &[NamespaceEvent]|
     -> FileOutcome {
        let det = detector.detect(&cand.path);
        let jinja = jinja_on
            && matches!(det.verdict, DetectVerdict::Unknown)
            && cgg_lang::jinja::is_candidate_path(&stable_ids::root_relative(
                &cand.path, &id_roots,
            ))
            && {
                use std::io::Read;
                let mut head = Vec::new();
                std::fs::File::open(&cand.path)
                    .and_then(|f| f.take(8 << 10).read_to_end(&mut head))
                    .is_ok()
                    && cgg_lang::jinja::has_tags(&head)
            };
        let lang = match det.verdict {
            _ if jinja => "python",
            DetectVerdict::Language(id) if langs_enabled(id) => id,
            DetectVerdict::Language(id) => {
                return FileOutcome::Skipped {
                    path: cand.path.clone(),
                    reason: SkipReason::LanguageFilter(id.to_string()),
                };
            }
            DetectVerdict::Unknown => {
                return FileOutcome::Skipped {
                    path: cand.path.clone(),
                    reason: SkipReason::UnknownExtension,
                };
            }
        };

        let raw_bytes = match read_file(&cand.path) {
            Ok(b) => b,
            Err(err) => {
                return FileOutcome::Skipped {
                    path: cand.path.clone(),
                    reason: SkipReason::ParseError(err.to_string()),
                };
            }
        };

        // `.ipynb` is JSON, not Python source. Pull the code cells
        // out so the Python plugin sees ordinary Python text.
        // An SSM document's own text, for the step attributes.
        let raw_ssm = if det.detected_via == cgg_lang::ssm::DETECTED_VIA {
            raw_bytes.clone()
        } else {
            Vec::new()
        };
        // Custom tags of `uri` tag libraries a JSP page writes.
        let jsp_tags = if lang == "java" && cgg_lang::jsp::is_jsp(&cand.path) {
            cgg_lang::jsp::tag_refs(&raw_bytes)
        } else {
            Vec::new()
        };
        // A Jinja template's own text, for its include tags.
        let raw_jinja = if jinja { raw_bytes.clone() } else { Vec::new() };
        // An EEx/HEEx template's own text, for its LiveView bindings
        // (`phx-click="inc"`), which the Elixir rewrite blanks.
        let raw_eex = if lang == "elixir"
            && cgg_lang::eex::is_eex(&cand.path)
            && cgg_lang::channels::phx_bindings_apply(&raw_bytes)
        {
            raw_bytes.clone()
        } else {
            Vec::new()
        };
        // A HAML or ERB view's unescaped-output lines (`!=`, `<%==`,
        // `raw`).
        let haml_unencoded = if lang == "ruby" && cgg_lang::haml::is_haml(&cand.path) {
            cgg_lang::haml::unencoded_lines(&cand.path, &raw_bytes)
        } else if lang == "ruby" && cgg_lang::erb::is_erb(&cand.path) {
            cgg_lang::erb::unencoded_lines(&cand.path, &raw_bytes)
        } else if lang == "elixir" && cgg_lang::eex::is_eex(&cand.path) {
            cgg_lang::eex::unencoded_lines(&cand.path, &raw_bytes)
        } else if jinja {
            cgg_lang::jinja::unencoded_lines(&cand.path, &raw_bytes)
        } else {
            Vec::new()
        };
        let bytes = if lang == "python"
            && cand.path.extension().and_then(|e| e.to_str()) == Some("ipynb")
        {
            match cgg_lang::notebook::extract_python_source(&raw_bytes) {
                Some(transformed) => transformed,
                None => {
                    return FileOutcome::Skipped {
                        path: cand.path.clone(),
                        reason: SkipReason::ParseError(
                            "ipynb: malformed notebook JSON".into(),
                        ),
                    };
                }
            }
        } else if lang == "java" && cgg_lang::jsp::is_jsp(&cand.path) {
            // A JSP page or tag file: its Java, line for line.
            cgg_lang::jsp::to_java(&cand.path, &raw_bytes)
        } else if lang == "csharp" && cgg_lang::razor::is_razor(&cand.path) {
            // A Razor view: its C#, line for line.
            cgg_lang::razor::to_csharp(&cand.path, &raw_bytes)
        } else if lang == "ruby" && cgg_lang::haml::is_haml(&cand.path) {
            // A HAML view: its Ruby, line for line.
            cgg_lang::haml::to_ruby(&cand.path, &raw_bytes)
        } else if lang == "ruby" && cgg_lang::erb::is_erb(&cand.path) {
            // An ERB template: its Ruby, line for line.
            cgg_lang::erb::to_ruby(&cand.path, &raw_bytes)
        } else if lang == "elixir" && cgg_lang::eex::is_eex(&cand.path) {
            // An EEx/HEEx template: its Elixir, line for line.
            cgg_lang::eex::to_elixir(&cand.path, &raw_bytes)
        } else if jinja {
            // A Jinja/Django template: its Python, line for line.
            cgg_lang::jinja::to_python(&cand.path, &raw_bytes)
        } else if det.detected_via == cgg_lang::ssm::DETECTED_VIA {
            // An SSM document: the scripts its steps run, line for line.
            cgg_lang::ssm::to_script(&cand.path, &raw_bytes).unwrap_or_default()
        } else {
            raw_bytes
        };

        let hash = blake3::hash(&bytes).to_hex().to_string();
        let line_count = count_lines(&bytes);

        let _sp = cgg_core::profile::span("parse::tree-sitter+extract");
        // Some grammars (Kivy KV) parse in time quadratic in
        // line length. Check the per-plugin cap before parsing.
        if let Some(plugin) = pool.plugin(lang)
            && let Some(cap) = plugin.max_line_bytes()
        {
            let longest = cgg_lang::longest_line_bytes(&bytes);
            if longest > cap {
                return FileOutcome::Skipped {
                    path: cand.path.clone(),
                    reason: SkipReason::LongLine(cap, longest),
                };
            }
        }
        // The grammar is chosen per file (TypeScript `.ts` vs `.tsx`).
        // A plugin may have the grammar read a same-length rewrite
        // (`LanguagePlugin::parse_source`); extraction reads `bytes`.
        let blanked = (!namespaces.is_empty())
            .then(|| cgg_lang::plugins::cpp_ns_macros::blank(&bytes, namespaces));
        let rewritten = pool
            .plugin(lang)
            .and_then(|p| {
                p.parse_source(&cand.path, blanked.as_deref().unwrap_or(&bytes))
            })
            .or(blanked);
        let unread =
            !extract_ctx.externals && pool.plugin(lang).is_some_and(|p| !p.reads_tree());
        let rewritten = if unread {
            Some(vec![b' '; bytes.len()])
        } else {
            rewritten
        };
        let parsed = pool.parse_file(
            lang,
            Some(&cand.path),
            rewritten.as_deref().unwrap_or(&bytes),
        );
        let (parse_status, parse_ms, facts) = match parsed {
            Ok(out) => {
                // The extractors recurse over the tree. A tree deeper
                // than the stack can hold would abort the process, so
                // a file that nests past the cap is skipped rather
                // than walked — reported, never silently dropped.
                if cgg_lang::exceeds_depth(&out.tree, MAX_TREE_DEPTH) {
                    return FileOutcome::Skipped {
                        path: cand.path.clone(),
                        reason: SkipReason::TooDeep(MAX_TREE_DEPTH),
                    };
                }
                let status = if out.tree.root_node().has_error() {
                    "error"
                } else {
                    "ok"
                };
                let plugin = pool.plugin(lang);
                let facts = plugin.map(|p| {
                    let _s = cgg_core::profile::span("parse::extract");
                    // Narrow the registrar-verb gate to this file's
                    // language; the union of every rule in the table
                    // makes each language pay for the others'.
                    // A test file admits its harness's block verbs
                    // (`describe`, `it`) to the same gate.
                    let lombok = (lang == "java" && !lombok_files.is_empty())
                        .then(|| lombok_for(&lombok_files, &cand.path))
                        .filter(|c| !c.is_default());
                    // A view template registers nothing.
                    let mint_evidence = cgg_lang::MintEvidence::new();
                    let ctx = extract_ctx
                        .for_mint_evidence(Some(&mint_evidence))
                        .for_wrappers(wrappers)
                        .for_cpp_namespaces(namespaces)
                        .for_lombok(lombok.as_ref())
                        .for_language(lang)
                        .for_test_file(
                            cgg_core::classify_test_file(
                                &stable_ids::root_relative(&cand.path, &id_roots),
                                lang,
                            )
                            .is_some(),
                        )
                        .for_template(
                            cgg_lang::jsp::is_jsp(&cand.path)
                                || cgg_lang::razor::is_razor(&cand.path)
                                || cgg_lang::haml::is_haml(&cand.path)
                                || cgg_lang::erb::is_erb(&cand.path)
                                || cgg_lang::eex::is_eex(&cand.path)
                                || jinja,
                        );
                    let file_scope = cgg_lang::enter_file();
                    let mut f =
                        p.extract(&ctx, FileId::new(0), &cand.path, &out.tree, &bytes);
                    drop(file_scope);
                    // Before any pass below names a closure.
                    cgg_lang::closure_names::tell_apart(&mut f, &bytes);
                    if lang == "csharp"
                        && let Some(usings) = &cs_usings
                    {
                        usings.apply(&cand.path, &mut f);
                    }
                    // Where the file sits in the tree, before any pass
                    // reads its path (the bridges below key shaders by
                    // it; the settle passes look for `helpers/` and
                    // `templates/` directories).
                    f.tree_path = stable_ids::tree_path(&cand.path, &id_roots);
                    f.parse_errors = status == "error";
                    f.root_path = stable_ids::root_relative(&cand.path, &id_roots)
                        .to_string_lossy()
                        .into_owned();
                    if lang == "nix" {
                        cgg_lang::plugins::nix::name_file(&mut f);
                    }
                    // Whether the file is a minified bundle, which the
                    // side channels below skip: measured once.
                    let not_minified =
                        cgg_lang::longest_line_bytes(&bytes) <= MINIFIED_LINE_BYTES;
                    let side_channels = cgg_core::profile::span("parse::side-channels");
                    // AngularJS registrations, routes and injections
                    // (`cgg_lang::angularjs`), a side channel.
                    // Not in a minified bundle: its closures are all
                    // `handler_at_1`, so names would link noise.
                    if matches!(lang, "javascript" | "typescript")
                        && cgg_lang::angularjs::applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::angularjs::collect(&out.tree, &bytes, &mut f);
                    }
                    // Serverless CLI plugin hook maps
                    // (`cgg_lang::serverless_plugins`), a side channel.
                    if matches!(lang, "javascript" | "typescript")
                        && cgg_lang::serverless_plugins::applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::serverless_plugins::collect(&out.tree, &bytes, &mut f);
                    }
                    // InversifyJS bindings and injections
                    // (`cgg_lang::inversify`), a side channel.
                    if matches!(lang, "javascript" | "typescript")
                        && cgg_lang::inversify::applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::inversify::collect(&out.tree, &bytes, &mut f);
                    }
                    // Client calls of client ↔ server protocols
                    // (`cgg_lang::channels`), a side channel the
                    // channel linker joins to server entries.
                    {
                        let _s = cgg_core::profile::span("side::channels");
                        let clients =
                            cgg_lang::channels::clients_for(lang, &f.imports, &bytes);
                        if !clients.is_empty() && not_minified {
                            cgg_lang::channels::collect(
                                &out.tree, &bytes, &clients, &mut f,
                            );
                        }
                    }
                    // Subscription-scoped clients (ActionCable
                    // `perform`, Phoenix `channel.push`, LiveView
                    // `pushEvent`), template bindings (`phx-click`)
                    // and Phoenix socket topic routes.
                    if matches!(lang, "javascript" | "typescript")
                        && cgg_lang::channels::realtime_applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::channels::collect_realtime(&out.tree, &bytes, &mut f);
                    }
                    if lang == "elixir" {
                        if !raw_eex.is_empty() {
                            cgg_lang::channels::collect_phx_bindings(
                                &raw_eex, &bytes, &mut f,
                            );
                        } else if !cgg_lang::eex::is_eex(&cand.path)
                            && cgg_lang::channels::phx_bindings_apply(&bytes)
                        {
                            cgg_lang::channels::collect_phx_bindings(
                                &bytes, &bytes, &mut f,
                            );
                        }
                        cgg_lang::channels::collect_phoenix_topics(&bytes, &mut f);
                    }
                    // Message-queue producers and consumers
                    // (`cgg_lang::queues`), joined by the same linker.
                    {
                        let _s = cgg_core::profile::span("side::queues");
                        let apis = cgg_lang::queues::apis_for(lang, &f.imports);
                        if !apis.is_empty() && not_minified {
                            cgg_lang::queues::collect(&out.tree, &bytes, &apis, &mut f);
                        }
                    }
                    // Bridges whose keys no entry route carries (React
                    // Native, Flutter channels, GWT RPC, Wails, Workers
                    // RPC, typed SignalR hubs, CUDA/HIP kernel launches;
                    // `cgg_lang::bridges`).
                    if not_minified {
                        let _s = cgg_core::profile::span("side::bridges");
                        cgg_lang::bridges::collect(lang, &bytes, &mut f);
                    }
                    // gRPC stub calls (`cgg_lang::grpc`), joined to the
                    // tree's `.proto` rpcs by the same linker.
                    if cgg_lang::grpc::applies(lang, &f.imports, &bytes) && not_minified {
                        let _s = cgg_core::profile::span("side::grpc");
                        cgg_lang::grpc::collect(lang, &out.tree, &bytes, &mut f);
                    }
                    // tRPC routers and proxy calls (`cgg_lang::trpc`).
                    if cgg_lang::trpc::applies(lang, &bytes) && not_minified {
                        let _s = cgg_core::profile::span("side::trpc");
                        cgg_lang::trpc::collect(&out.tree, &bytes, &mut f);
                    }
                    // GraphQL operation documents and resolver maps
                    // (`cgg_lang::graphql_ops`).
                    if cgg_lang::graphql_ops::applies(lang, &bytes) && not_minified {
                        let _s = cgg_core::profile::span("side::graphql");
                        cgg_lang::graphql_ops::collect(lang, &out.tree, &bytes, &mut f);
                    }
                    // Store writers and readers (`--shared-state-edges`).
                    if opts.shared_state_edges
                        && matches!(lang, "javascript" | "typescript")
                        && cgg_lang::shared_state::applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::shared_state::collect(&out.tree, &bytes, &mut f);
                    }
                    // Unencoded HTML writes (`cgg_lang::html_sinks`).
                    if matches!(lang, "javascript" | "typescript")
                        && cgg_lang::html_sinks::applies(&bytes)
                        && not_minified
                    {
                        cgg_lang::html_sinks::mark(&out.tree, &bytes, &mut f);
                    }
                    // .NET DI registrations (`cgg_lang::csharp_di`).
                    if lang == "csharp" && cgg_lang::csharp_di::applies(&bytes) {
                        cgg_lang::csharp_di::collect(&out.tree, &bytes, &mut f);
                    }
                    // Symbols another language defines
                    // (`cgg_lang::foreign_symbols`).
                    if cgg_lang::foreign_symbols::applies(lang, &bytes) && not_minified {
                        let _s = cgg_core::profile::span("side::foreign");
                        cgg_lang::foreign_symbols::collect(&out.tree, &bytes, &mut f);
                    }
                    drop(side_channels);
                    f.view_refs.extend(jsp_tags);
                    // Partials a HAML or ERB view renders by name.
                    if lang == "ruby"
                        && (cgg_lang::haml::is_haml(&cand.path)
                            || cgg_lang::erb::is_erb(&cand.path))
                    {
                        f.view_refs.extend(cgg_lang::erb::render_refs(&bytes));
                    }
                    if lang == "elixir" && cgg_lang::eex::is_eex(&cand.path) {
                        f.view_refs.extend(cgg_lang::eex::render_refs(&bytes));
                    }
                    // Templates a Jinja template includes, and those a
                    // Python call renders by name.
                    if jinja {
                        f.view_refs
                            .extend(cgg_lang::jinja::include_refs(&raw_jinja));
                    } else if lang == "python" {
                        f.view_refs.extend(cgg_lang::jinja::render_refs(&bytes));
                    }
                    if !haml_unencoded.is_empty() {
                        let lines: Vec<String> =
                            haml_unencoded.iter().map(u32::to_string).collect();
                        let attr = format!("unencoded-output:{}", lines.join(","));
                        for d in f.definitions.iter_mut().filter(|d| {
                            d.simple_name == cgg_lang::haml::VIEW_METHOD
                                && (cgg_core::is_ruby_view_class(&d.qualified_name)
                                    || d.qualified_name
                                        .starts_with(cgg_core::EEX_CLASS_PREFIX))
                                || jinja
                                    && d.start_line == 1
                                    && d.simple_name
                                        .starts_with(cgg_core::JINJA_FUNCTION_PREFIX)
                        }) {
                            d.attributes.push(attr.clone());
                        }
                    }
                    if det.detected_via == cgg_lang::ssm::DETECTED_VIA
                        && let Some(doc) = cgg_lang::ssm::read(&raw_ssm)
                    {
                        cgg_lang::ssm::annotate(&doc, &mut f);
                    }
                    // `--externals`: process spawns and library loads,
                    // in a side channel no resolver reads.
                    if ctx.externals {
                        let _s = cgg_core::profile::span("parse::externals");
                        // What receivers hold: the pass follows a
                        // call's receiver back to the library call or
                        // type bound to it. Not in a minified bundle,
                        // whose reused short names bind everything.
                        if not_minified {
                            f.receiver_bindings = cgg_lang::receiver_bindings::collect(
                                &f.language,
                                &out.tree,
                                &bytes,
                            );
                        }
                        // No hand-offs in a minified file: every name
                        // is a letter or two, so they would name
                        // anything (value references skip them too).
                        let names = if not_minified {
                            cgg_lang::externals::HandoffNames {
                                callables: f
                                    .definitions
                                    .iter()
                                    .map(|d| d.simple_name.as_str())
                                    .collect(),
                                imported: cgg_lang::externals::import_names(&f.imports),
                                star_import: f.language == "python"
                                    && f.imports.iter().any(|i| i.alias == "*"),
                                objects: cgg_lang::externals::object_names(
                                    &f.language,
                                    &f.receiver_bindings,
                                    &f.definitions,
                                ),
                            }
                        } else {
                            Default::default()
                        };
                        let mut uses = cgg_lang::externals::extract(
                            &f.language,
                            &out.tree,
                            &bytes,
                            &names,
                        );
                        f.external_uses.append(&mut uses);
                    }
                    // `--property-edges` outside Python: getters and
                    // the member reads that run them (Python's plugin
                    // records its own).
                    if ctx.property_sites {
                        let lang = f.language.clone();
                        cgg_lang::property_reads::collect(
                            &lang, &out.tree, &bytes, &mut f,
                        );
                    }
                    // Property names a Groovy or Kotlin file touches:
                    // each may run a Java `getX()`/`isX()`/`setX()`.
                    if ctx.deadcode_signals {
                        let lang = f.language.clone();
                        cgg_lang::property_reads::bean_names(
                            &lang, &out.tree, &bytes, &mut f,
                        );
                    }
                    // Parameters and locals, from the same tree: a
                    // bare call through one is never another file's
                    // function (see `cgg_lang::locals`).
                    // Not in a minified bundle (one enormous line): its
                    // reused short names make scope evidence noise, and
                    // the file keeps the reading it always had.
                    // The plugin may already hold some: the C family's
                    // function-defining macro expansions record theirs
                    // (`c_macro::expand`), which the file's own join.
                    // Clojure's plugin records its own (WS37): the
                    // same table its value filter reads, built once.
                    if f.language != "clojure" && not_minified {
                        if matches!(f.language.as_str(), "javascript" | "typescript") {
                            f.harness_globals =
                                cgg_lang::locals::js_harness_globals(&out.tree, &bytes);
                        }
                        let own =
                            cgg_lang::locals::collect(&f.language, &out.tree, &bytes);
                        if f.locals.is_empty() {
                            f.locals = own;
                        } else if !own.is_empty() {
                            f.locals.extend(own);
                            f.locals.sort_by_key(|b| (b.start_byte, b.end_byte));
                            f.locals.dedup();
                        }
                        // `const f = obj.load; f()`: the local names the
                        // member, so the call is the member's. Read off
                        // the same tree, matched to the bindings above.
                        let mut aliases = cgg_lang::member_aliases::collect(
                            &f.language,
                            &out.tree,
                            &bytes,
                            &f.locals,
                        );
                        f.member_aliases.append(&mut aliases);
                        // `var x = this.d; x.m()`: `x` has `d`'s type.
                        if f.language != "go" {
                            f.value_copies = cgg_lang::value_copies::collect(
                                &f.language,
                                &out.tree,
                                &bytes,
                                &f.locals,
                            );
                        }
                    }
                    if f.language == "csharp" {
                        let cs = cgg_lang::cs_values::collect(&out.tree, &bytes);
                        f.csharp = Some(Box::new(cs));
                    }
                    if f.language == "python" && not_minified {
                        let py = cgg_lang::py_values::collect(&out.tree, &bytes);
                        f.py_values = Some(Box::new(py));
                    }
                    // Go: what each local holds, and the types written out.
                    if f.language == "go" {
                        let (go, copies) = cgg_lang::go_values::collect(
                            &out.tree,
                            &bytes,
                            &f.locals,
                            ctx.deadcode_signals,
                        );
                        f.go = Some(Box::new(go));
                        f.value_copies = copies;
                    }
                    // HTTP requests and route prefixes (`cgg_lang::http`),
                    // joined to route entries by `frameworks::http`. After the
                    // locals: a parameter is not the constant it hides.
                    if cgg_lang::http::applies(lang, &f.imports, &bytes) && not_minified {
                        let _s = cgg_core::profile::span("side::http");
                        cgg_lang::http::collect(lang, &out.tree, &bytes, &mut f);
                    }
                    // Route mounts and groups, joined to the routes under them.
                    if cgg_lang::longest_line_bytes(&bytes) <= MINIFIED_LINE_BYTES {
                        cgg_lang::http::collect_mounts(lang, &bytes, &mut f);
                        if matches!(lang, "javascript" | "typescript") {
                            cgg_lang::js_routers::collect(&bytes, &mut f);
                        }
                    }
                    // Calls that send SQL to a database
                    // (`cgg_lang::sql_text`): labels in the default
                    // graph. After the locals: a parameter in the
                    // text makes it `dynamic-sql:parameter`.
                    if not_minified {
                        let apis =
                            cgg_lang::sql_text::apis_for(&f.language, &f.imports, &bytes);
                        if !apis.is_empty() {
                            let _s = cgg_core::profile::span("side::sql-text");
                            cgg_lang::sql_text::collect(&out.tree, &bytes, &apis, &mut f);
                        }
                    }
                    f
                });
                // A plugin that reads the source itself has the same limit.
                if facts.as_ref().is_some_and(|f| f.too_deep) {
                    return FileOutcome::Skipped {
                        path: cand.path.clone(),
                        reason: SkipReason::TooDeep(MAX_TREE_DEPTH),
                    };
                }
                (status.to_string(), out.parse_ms, facts)
            }
            Err(_) => ("error".to_string(), 0.0, None),
        };

        FileOutcome::Analyzed(FileResult {
            path: cand.path.clone(),
            lang: lang.to_string(),
            detected_via: det.detected_via.clone(),
            hash,
            size_bytes: cand.size_bytes,
            lines: line_count,
            parse_ms,
            parse_status,
            facts,
        })
    };
    let mut results: Vec<FileOutcome> = outcome
        .candidates
        .par_iter()
        .map(|cand| process(cand, None, &[]))
        .collect();
    // C++ namespaces a macro opens (`LIB_BEGIN_NAMESPACE`): the files using
    // one the tree defines are extracted again inside them.
    let cpp_namespaces = {
        let _s = cgg_core::profile::span("parse::cpp-namespaces");
        let facts: Vec<Option<&FileFacts>> = results
            .iter()
            .map(|r| match r {
                FileOutcome::Analyzed(fr) => fr.facts.as_ref(),
                FileOutcome::Skipped { .. } => None,
            })
            .collect();
        cgg_lang::plugins::cpp_ns_macros::read(&facts)
    };
    let again: Vec<(usize, FileOutcome)> = cpp_namespaces
        .par_iter()
        .map(|(i, open)| (*i, process(&outcome.candidates[*i], None, open)))
        .collect();
    for (i, r) in again {
        results[i] = r;
    }
    // Registrar wrappers (`function addRoute(p, h) { app.get(p, h) }`):
    // the files calling one are extracted again with each call read as a
    // call of the registrar it forwards to, so a callback handed to the
    // wrapper is registered like one handed to the registrar.
    // A wrapper of a wrapper shows only in that second reading, so this
    // repeats while the calls it finds change.
    {
        let _s = cgg_core::profile::span("parse::registrar-wrappers");
        let mut read: std::collections::BTreeMap<usize, cgg_lang::WrapperCalls> =
            std::collections::BTreeMap::new();
        for _ in 0..wrappers::MAX_DEPTH {
            let facts: Vec<Option<&FileFacts>> = results
                .iter()
                .map(|r| match r {
                    FileOutcome::Analyzed(fr) => fr.facts.as_ref(),
                    FileOutcome::Skipped { .. } => None,
                })
                .collect();
            let mut redo: std::collections::BTreeMap<_, _> =
                wrappers::calls(&facts).into_iter().collect();
            drop(facts);
            for i in read.keys() {
                redo.entry(*i).or_default();
            }
            redo.retain(|i, calls| read.get(i) != Some(calls));
            if redo.is_empty() {
                break;
            }
            let again: Vec<(usize, FileOutcome)> = redo
                .par_iter()
                .map(|(i, w)| {
                    let open = cpp_namespaces.get(i).map_or(&[][..], Vec::as_slice);
                    (*i, process(&outcome.candidates[*i], Some(w), open))
                })
                .collect();
            for (i, r) in again {
                results[i] = r;
            }
            read.extend(redo);
        }
    }

    {
        let _s = cgg_core::profile::span("parse::route-constants");
        let mut all: Vec<&mut FileFacts> = results
            .iter_mut()
            .filter_map(|r| match r {
                FileOutcome::Analyzed(fr) => fr.facts.as_mut(),
                FileOutcome::Skipped { .. } => None,
            })
            .collect();
        route_constants::settle(&mut all);
        auto_imports::settle(&mut all);
        annotation_routes::settle(&mut all);
    }

    // A C-family prototype and its out-of-line body are one function.
    // Drop the prototype before ids are assigned so every later pass —
    // intra-file, cross-file, dead-code — sees only the body. Covers
    // C, C++ and Obj-C: a `.h` header parsed as C may declare a
    // prototype whose body lives in a `.c`, `.cpp` or `.m` file.
    // Unification keys off `DefRecord::has_body`, which those plugins
    // set from the grammar node.
    {
        let mut c_family_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && cgg_core::same_family(&fr.lang, "c")
                && let Some(facts) = fr.facts.as_mut()
            {
                c_family_facts.push(facts);
            }
        }
        // Function-defining macros first: what they generate is a body
        // a header prototype can be unified with.
        {
            let mut c_and_cpp: Vec<&mut FileFacts> = c_family_facts
                .iter_mut()
                .filter(|f| matches!(f.language.as_str(), "c" | "cpp" | "objc"))
                .map(|f| &mut **f)
                .collect();
            cgg_lang::plugins::c_macro::expand(&mut c_and_cpp, &extract_ctx);
        }
        cgg_lang::plugins::cpp::unify_declarations(&mut c_family_facts);
    }

    // Clojure: a qualified `x/defn`-style head is a definition only when its
    // macro is a schema library's or one the tree defines — known once
    // every file is read.
    {
        let mut clojure_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "clojure"
                && let Some(facts) = fr.facts.as_mut()
            {
                clojure_facts.push(facts);
            }
        }
        cgg_lang::plugins::clojure::settle_defn_macros(&mut clojure_facts);
        cgg_lang::plugins::clojure::settle_forms(&mut clojure_facts);
    }

    // SQL: unquoted names ignore case, so a call spelled differently from
    // the one definition it names takes that definition's spelling.
    {
        let mut sql_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "sql"
                && let Some(facts) = fr.facts.as_mut()
            {
                sql_facts.push(facts);
            }
        }
        cgg_lang::plugins::sql::settle_case(&mut sql_facts);
    }

    // HAML views see every application helper module (Rails'
    // `include_all_helpers`).
    {
        let mut ruby_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "ruby"
                && let Some(facts) = fr.facts.as_mut()
            {
                ruby_facts.push(facts);
            }
        }
        cgg_lang::haml::settle_helpers(&mut ruby_facts);
    }

    // Lombok `@Delegate` fields: the delegate type's methods, which may be
    // declared in any file, become members of the delegating class.
    {
        let mut java_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "java"
                && let Some(facts) = fr.facts.as_mut()
            {
                java_facts.push(facts);
            }
        }
        cgg_lang::plugins::settle_lombok_delegates(&mut java_facts);
    }

    // EEx/HEEx templates are compiled into the module that renders them:
    // give each that module's scope.
    {
        let mut ex_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "elixir"
                && let Some(facts) = fr.facts.as_mut()
            {
                ex_facts.push(facts);
            }
        }
        // First what each module's own `use`s bring into it.
        cgg_lang::plugins::elixir::expand_uses(&mut ex_facts);
        cgg_lang::eex::settle_views(&mut ex_facts);
    }

    // R: `tar_source()` sources every script under a directory, which
    // only the whole file list can expand into includes.
    {
        let mut r_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "r"
                && let Some(facts) = fr.facts.as_mut()
            {
                r_facts.push(facts);
            }
        }
        cgg_lang::plugins::r::expand_source_dirs(&mut r_facts);
        cgg_lang::plugins::r::settle_packages(&mut r_facts, &tree_files);
        cgg_lang::plugins::r::drop_undefined(&mut r_facts);
    }
    // Apex names are case-insensitive: each takes its declaration's
    // spelling.
    {
        let mut apex_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "apex"
                && let Some(facts) = fr.facts.as_mut()
            {
                apex_facts.push(facts);
            }
        }
        cgg_lang::plugins::apex::settle_case(&mut apex_facts);
    }
    // PowerShell names ignore case, and a module-qualified call or a typed
    // receiver is read by the modules and classes of the tree.
    {
        let mut ps_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && let Some(facts) = fr.facts.as_mut()
                && facts.language == "powershell"
            {
                ps_facts.push(facts);
            }
        }
        if !ps_facts.is_empty() {
            cgg_lang::plugins::powershell::settle(&mut ps_facts);
        }
    }
    // Julia: code of an `include`d file is named under the module that
    // includes it.
    {
        let mut julia_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "julia"
                && let Some(facts) = fr.facts.as_mut()
            {
                julia_facts.push(facts);
            }
        }
        cgg_resolve::julia_modules::settle_names(&mut julia_facts);
    }
    // The `dune` file above an OCaml file says which modules it sees.
    {
        let mut ocaml_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && fr.lang == "ocaml"
                && let Some(facts) = fr.facts.as_mut()
            {
                ocaml_facts.push(facts);
            }
        }
        cgg_lang::plugins::ocaml::settle_units(&mut ocaml_facts, &tree_files);
    }

    // Cloudflare Workers RPC: a binding names the class its worker's
    // wrangler config binds it to (`cgg_lang::bridges::workers`).
    {
        let mut js_facts: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && matches!(fr.lang.as_str(), "javascript" | "typescript")
                && let Some(facts) = fr.facts.as_mut()
                && facts.view_refs.iter().any(|v| {
                    v.kind == cgg_lang::channels::CALL_KIND
                        && v.detail.contains("protocol=workers-rpc")
                })
            {
                js_facts.push(facts);
            }
        }
        if !js_facts.is_empty() {
            let (configs, defaults) = wrangler_configs(&outcome.candidates);
            cgg_lang::bridges::workers::settle(&mut js_facts, &configs, &defaults);
        }
    }
    // GraphQL: a document used by name (`useQuery(GET_USERS)`,
    // `GetUsersQuery()`) may be declared in any file.
    {
        let mut all: Vec<&mut FileFacts> = Vec::new();
        for result in &mut results {
            if let FileOutcome::Analyzed(fr) = result
                && let Some(facts) = fr.facts.as_mut()
            {
                all.push(facts);
            }
        }
        cgg_lang::graphql_ops::settle_uses(&mut all);
    }

    // --- Sequential merge: assign IDs and build graph ---------------------
    let _phase_merge_graph_build = cgg_core::profile::span("merge::graph-build");
    for result in results {
        match result {
            FileOutcome::Skipped { path, reason } => {
                events.push(AuditEvent::FileDiscovered { path: path.clone() });
                events.push(AuditEvent::FileSkipped {
                    path,
                    reason: reason.clone(),
                });
                if matches!(reason, SkipReason::ParseError(_)) {
                    metrics.files_errored += 1;
                } else {
                    metrics.files_skipped += 1;
                }
            }
            FileOutcome::Analyzed(fr) => {
                events.push(AuditEvent::FileDiscovered {
                    path: fr.path.clone(),
                });
                metrics.bytes_processed += fr.size_bytes;

                // Relative to the analysis root, NOT the path as typed:
                // hashing the raw display path made an id depend on how
                // cgg was invoked. See `stable_ids::id_path`.
                let relative_path = stable_ids::id_path(&fr.path, &id_roots);
                let file_id = stable_ids.file(&relative_path);
                let tree_path = stable_ids::tree_path(&fr.path, &id_roots);
                let root_path = stable_ids::root_relative(&fr.path, &id_roots);

                // Classify test code once, from (path, language), and
                // record it on both the graph and the audit so the
                // reason is inspectable rather than merely asserted.
                // The path below the root: a `test/` directory the tree
                // merely sits in is not the tree's.
                let test_role = cgg_core::classify_test_file(&root_path, &fr.lang);

                graph.add_file(GraphFileRecord {
                    id: file_id,
                    path: fr.path.clone(),
                    language: fr.lang.clone(),
                    detected_via: fr.detected_via.clone(),
                    blake3: fr.hash.clone(),
                    size_bytes: fr.size_bytes,
                    lines: fr.lines,
                    parse_ms: fr.parse_ms,
                    parse_status: fr.parse_status.clone(),
                    test_role,
                    tree_path,
                    root_path: root_path.to_string_lossy().into_owned(),
                });

                let mut file_audit = AuditFileRecord {
                    file: file_id,
                    test_role,
                    path: fr.path,
                    language: fr.lang.clone(),
                    detected_via: fr.detected_via,
                    blake3: fr.hash,
                    size_bytes: fr.size_bytes,
                    lines: fr.lines,
                    parse_ms: fr.parse_ms,
                    parse_status: fr.parse_status,
                    skip_reason: None,
                    callables: Vec::new(),
                    unresolved_calls: Vec::new(),
                    stdlib_calls: Vec::new(),
                    external_calls: Vec::new(),
                    ffi: Vec::new(),
                };

                if let Some(mut facts) = fr.facts {
                    // Fix the file ID (was placeholder 0 during parallel phase).
                    facts.file = file_id;
                    // --module-scope-calls: give references outside every
                    // real definition a caller. Before the minting loop,
                    // so the module scope gets a CallableId like any
                    // definition.
                    if opts.module_scope_calls {
                        facts.inject_module_scope_def_as(&relative_path);
                    }
                    // The module scope (`--module-scope-calls`) is minted
                    // like a definition, under its reserved index; it is
                    // not one of `facts.definitions`.
                    let defs_and_scope = facts
                        .definitions
                        .iter()
                        .enumerate()
                        .map(|(i, d)| (i as u32, d))
                        .chain(
                            facts
                                .module_scope
                                .iter()
                                .map(|d| (cgg_core::MODULE_SCOPE_DEF_INDEX, d)),
                        );
                    for (idx, d) in defs_and_scope {
                        let owner = cgg_resolve::names::owner_from_qn(&d.qualified_name);
                        // The signature is part of the key: without it,
                        // overloads sharing a qualified name hash
                        // identically — 17.7% of the benchmark corpus —
                        // and their ids fall to declaration order.
                        let cid = stable_ids.callable(
                            &fr.lang,
                            &relative_path,
                            owner,
                            &d.qualified_name,
                            &d.signature_hint,
                        );
                        def_ids.insert((file_id, idx), cid);

                        graph.add_callable(CallableNode {
                            id: cid,
                            qualified_name: d.qualified_name.clone(),
                            simple_name: d.simple_name.clone(),
                            kind: variant_to_kind(d.variant),
                            language: if d.cpp_member {
                                "cpp".to_string()
                            } else {
                                fr.lang.clone()
                            },
                            file: file_id,
                            start_line: d.start_line,
                            end_line: d.end_line,
                            start_byte: d.start_byte,
                            end_byte: d.end_byte,
                            decl_start: d
                                .decl_start
                                .filter(|&(_, byte)| byte < d.start_byte)
                                .map(|(line, byte)| {
                                    Box::new(cgg_core::graph::DeclStart { line, byte })
                                }),
                            signature_hint: d.signature_hint.clone(),
                            visibility: d.visibility.clone(),
                            vis: d.vis,
                            // A definition inside a test file is test
                            // code even when the plugin found no marker
                            // on the definition itself: Go puts tests in
                            // a separate file, Rust puts them inline, and
                            // neither signal alone covers both.
                            test_role: d.test_role.or_else(|| {
                                test_role.map(|_| cgg_core::TestRole::Support)
                            }),
                            attributes: d.attributes.clone(),
                            synthetic: d.attributes.iter().any(|a| {
                                a == "synthetic"
                                    || a.starts_with("derive:")
                                    || a == cgg_core::MODULE_SCOPE_ATTR
                            }),
                            trait_impl_target: trait_impl_target_from_qn(
                                &d.qualified_name,
                            ),
                            ..Default::default()
                        });

                        file_audit.callables.push(AuditCallableRef {
                            id: cid,
                            qualified_name: d.qualified_name.clone(),
                            kind: format!("{:?}", d.variant).to_lowercase(),
                            start_line: d.start_line,
                            end_line: d.end_line,
                            start_byte: d.start_byte,
                            end_byte: d.end_byte,
                        });
                    }

                    let lang_bucket =
                        metrics.by_language.entry(fr.lang.clone()).or_default();
                    lang_bucket.callables += facts.definitions.len() as u64;
                    metrics.callables += facts.definitions.len() as u64;

                    all_facts.push(facts);
                }

                metrics.files_analyzed += 1;
                metrics.phases.parse_ms += fr.parse_ms;
                metrics.by_language.entry(fr.lang).or_default().files += 1;

                file_records.push(file_audit);
            }
        }
    }

    if let Some(note) = crate_not_read_note(&tree_files, &all_facts) {
        transcript.push(Emission::line(note));
    }

    // --- Phase 3: type propagation + intra-file link -----------------------
    let _phase_resolve_intra_file = cgg_core::profile::span("resolve::intra-file");
    // Fortran and CMake names ignore case: linking compares them
    // folded, and they are put back as written once every call is linked.
    let case_fold = cgg_resolve::case_fold::fold(&mut graph, &mut all_facts);
    // Receiver-carrying value references (Java `this::m`, C# method
    // groups) that cannot name any callable are variables, not
    // references: drop them before they read as calls. A no-op unless
    // the run records reference sites.
    if dead_mode {
        cgg_resolve::value_refs::keep_data_reads(
            &mut all_facts,
            opts.fanout_cap as usize,
        );
    }
    cgg_resolve::value_refs::prune(&mut all_facts);
    // Operator and infix uses a function of the tree could answer take
    // part in type propagation, and no other pass until they are linked.
    cgg_resolve::kotlin_operators::admit(&mut all_facts);
    // Paren-less member sites (Scala `b.size`) that no parameterless
    // callable is named by are value reads, not calls.
    {
        let _s = cgg_core::profile::span("resolve::prune-paren-less");
        cgg_resolve::value_refs::prune_paren_less(&mut all_facts);
    }
    let link_started = Instant::now();
    // Rust: a dependency renamed in `Cargo.toml` goes by its own name.
    cgg_resolve::rust_modules::settle_renamed_crates(&mut all_facts);
    // `import a.b.Foo as Bar` (Kotlin, Groovy): `Bar` is read as `a.b.Foo`.
    cgg_resolve::renames::settle_renamed_classes(&mut all_facts);
    let kotlin_aliases = {
        let _s = cgg_core::profile::span("resolve::kotlin-names");
        cgg_resolve::kotlin_scope::settle_kotlin_names(&mut all_facts)
    };
    {
        let _s = cgg_core::profile::span("resolve::kotlin-types");
        cgg_resolve::kotlin_types::settle(&mut all_facts);
    }
    cgg_resolve::swift_modules::settle_bases(&mut all_facts);
    // Dart, Scala, Swift: `let x = Db.shared()` is what `shared` returns.
    let swift_aliases = cgg_resolve::type_hints::swift_type_alias_index(&all_facts);
    cgg_resolve::member_types::settle_type_members(
        &graph,
        &mut all_facts,
        &swift_aliases,
    );
    cgg_resolve::member_types::settle_scala_applies(&mut all_facts);
    cgg_resolve::scala_values::settle_patterns(&graph, &mut all_facts);
    cgg_resolve::member_types::share_swift_globals(&mut all_facts);
    let return_types_owned: HashMap<(String, String), String> = {
        let _s = cgg_core::profile::span("resolve::type-hints");
        cgg_resolve::type_hints::build_return_type_map(&all_facts)
            .into_iter()
            .map(|((lang, name), v)| {
                ((lang.to_string(), name.to_string()), v.to_string())
            })
            .collect()
    };
    let return_types: HashMap<(&str, &str), &str> = return_types_owned
        .iter()
        .map(|((lang, name), v)| ((lang.as_str(), name.as_str()), v.as_str()))
        .collect();
    cgg_lang::plugins::elixir::settle_uses(&mut all_facts);
    // Each class's in-tree bases, for the per-method field languages:
    // what a field's type inherits, and the fields a class inherits.
    let class_bases = cgg_resolve::type_hints::class_base_index(&all_facts);
    // Indexed once for the whole run, not once per receiver. The
    // lowercasing Strategy 4 needs depends only on this map, and doing
    // it inline cost 817,607,605 iterations with two allocations each on
    // `erlang-otp`.
    let return_types = cgg_resolve::type_hints::ReturnTypeIndex::build(&return_types)
        .with_go_results(cgg_resolve::type_hints::go_result_functions(&all_facts))
        .with_go_types(cgg_resolve::go_fields::GoTypes::build(&all_facts))
        .with_kotlin_scoped(cgg_resolve::type_hints::kotlin_scoped_counts(&all_facts))
        .with_ts_classes(cgg_resolve::type_hints::ts_class_index(&all_facts))
        .with_member_owners(cgg_resolve::type_hints::member_owner_index(&all_facts))
        .with_member_bases(class_bases.clone())
        .with_extension_members(cgg_resolve::member_types::extension_members(&all_facts))
        .with_groovy_scripts(cgg_resolve::type_hints::groovy_script_functions(&all_facts))
        .with_swift_settled(cgg_resolve::swift_modules::settled_types(&all_facts))
        .with_rust_methods(cgg_resolve::type_hints::rust_method_index(&all_facts))
        .with_outside_types({
            let _s = cgg_core::profile::span("resolve::outside-types");
            cgg_resolve::heads::outside_types(&graph, &all_facts)
        });
    // A field a class inherits from an in-tree base types its calls like
    // one the class declares (`this.svc.find()` in a subclass).
    cgg_resolve::type_hints::inherit_member_fields(&mut all_facts, &class_bases);
    drop(class_bases);
    // C++: classes named in lower case and what a call returns, before the
    // field declarations are read.
    {
        let _s = cgg_core::profile::span("resolve::cpp-types");
        cgg_resolve::cpp_types::settle(&mut all_facts);
    }
    // Owned copies: the parallel rewrite borrows each file mutably and
    // cannot also borrow the field declarations out of those files.
    let field_types = cgg_resolve::type_hints::field_index(&all_facts);
    let macro_replacements = cgg_resolve::type_hints::macro_index(&all_facts);
    let macro_types =
        cgg_resolve::type_hints::resolve_macro_types(&macro_replacements, &field_types);
    let type_aliases = cgg_resolve::type_hints::type_alias_index(&all_facts);
    let no_aliases = HashMap::new();
    // Untyped closures passed to a workspace function take their
    // parameter types from its declared callback type.
    cgg_resolve::type_hints::settle_closure_args(&mut all_facts);
    // `let x = Type::f(..)` was typed `Type`; check that against `f`'s
    // declared return type now that every file's definitions are known.
    cgg_resolve::type_hints::settle_assoc_call_locals(&mut all_facts);
    // A Go package-level `var` is seen by every file of its package.
    cgg_resolve::type_hints::share_go_package_types(&mut all_facts);
    // `Span::Status(st)` / `Cmd::Run { opts }`: a workspace enum variant's
    // binding takes the payload type the variant declares.
    cgg_resolve::type_hints::settle_rust_variant_bindings(&mut all_facts);
    // JS/TS calls of a name or member written more than once, as written.
    all_facts
        .par_iter_mut()
        .for_each(cgg_resolve::js_objects::mark_rewritten);
    // `const f = obj.load; f()` is `obj.load()` (JS/TS, Go, Swift, Dart):
    // rewritten before propagation, so the receiver is typed like any other.
    all_facts
        .par_iter_mut()
        .for_each(cgg_resolve::type_hints::rewrite_member_alias_calls);
    all_facts
        .par_iter_mut()
        .for_each(cgg_resolve::swift_modules::settle_value_calls);
    {
        let _s = cgg_core::profile::span("resolve::member-values");
        cgg_resolve::member_values::settle(&mut all_facts);
    }
    // Calls through a TypeScript `namespace`, read by scope as written:
    // before propagation rewrites receivers to their types.
    {
        let _s = cgg_core::profile::span("resolve::ts-namespaces");
        cgg_resolve::ts_namespaces::settle(&mut all_facts);
    }
    // Calls through a JavaScript/TypeScript object literal (`api.load()`),
    // likewise.
    {
        let _s = cgg_core::profile::span("resolve::js-objects");
        all_facts
            .par_iter_mut()
            .for_each(cgg_resolve::js_objects::settle);
    }
    cgg_resolve::r_packages::settle(&mut all_facts, opts.fanout_cap as usize);
    cgg_resolve::julia_modules::settle(&mut all_facts);
    cgg_resolve::ocaml_modules::settle(&mut all_facts);
    // Salesforce markup (Visualforce pages, Aura bundles): entries, the
    // Aura → Apex calls and what an Aura component extends. Read only when
    // the run holds Apex or an LWC bundle.
    let sf_markup = if all_facts
        .iter()
        .any(|f| f.language == "apex" && !f.definitions.is_empty())
        || outcome.candidates.iter().any(|c| {
            cgg_lang::salesforce::is_lwc_module(&stable_ids::root_relative(
                &c.path, &id_roots,
            ))
        }) {
        salesforce_markup(&outcome.candidates, &id_roots)
    } else {
        Vec::new()
    };
    {
        let _s = cgg_core::profile::span("resolve::apex-types");
        cgg_resolve::apex_types::settle(&mut all_facts, opts.fanout_cap as usize);
        cgg_resolve::aura_helpers::settle(&mut all_facts, &sf_markup);
    }
    {
        let _s = cgg_core::profile::span("resolve::java-types");
        cgg_resolve::java_types::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::solidity-types");
        cgg_resolve::solidity_types::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::ruby-types");
        cgg_resolve::ruby_types::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::lua-tables");
        cgg_resolve::lua_tables::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::starlark-names");
        cgg_resolve::starlark_names::settle(&mut all_facts, opts.fanout_cap as usize);
    }
    {
        let _s = cgg_core::profile::span("resolve::nix-sets");
        cgg_resolve::nix_sets::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::fortran-names");
        cgg_resolve::fortran_names::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::idl-names");
        cgg_resolve::idl_names::settle(&mut all_facts);
    }
    // Swift and Scala `a.store.log.put()`: `a` is typed by the propagation,
    // the members after it by their declarations.
    let value_chains = cgg_resolve::member_types::open_value_chains(&mut all_facts);
    {
        // Per-file and independent: each call only mutates its own facts.
        let _s = cgg_core::profile::span("resolve::type-propagate");
        all_facts.par_iter_mut().for_each(|facts| {
            cgg_resolve::type_hints::propagate_types_with_fields(
                facts,
                &return_types,
                &field_types,
                &macro_types,
                match facts.language.as_str() {
                    "kotlin" => kotlin_aliases.get(&facts.file).unwrap_or(&no_aliases),
                    "swift" => &swift_aliases,
                    _ => &type_aliases,
                },
            );
        });
    }
    {
        // Once each `x.p()` receiver is its declared type.
        let _s = cgg_core::profile::span("resolve::ql-modules");
        cgg_resolve::ql_modules::settle(&mut all_facts);
    }
    cgg_resolve::scala_values::settle_aliases(&graph, &mut all_facts);
    cgg_resolve::member_types::settle_value_chains(
        &graph,
        &mut all_facts,
        &swift_aliases,
        value_chains,
    );
    {
        let _s = cgg_core::profile::span("resolve::cs-values");
        cgg_resolve::cs_values::settle(&mut all_facts);
    }
    {
        let _s = cgg_core::profile::span("resolve::ts-values");
        cgg_resolve::ts_values::settle(&graph, &mut all_facts);
    }
    cgg_resolve::type_hints::settle_implicit_receivers(&mut all_facts);
    cgg_resolve::apex_types::confirm(&mut all_facts);
    cgg_resolve::java_types::confirm(&mut all_facts);
    {
        let _s = cgg_core::profile::span("resolve::ts-namespaces");
        cgg_resolve::ts_namespaces::settle_typed(&mut all_facts);
    }
    // Python (fork.5): `x = a.b.c` locals become the member calls they
    // are, and dotted receivers type through the run-wide field table.
    // Per-file and independent, like the propagation above.
    {
        let _s = cgg_core::profile::span("resolve::py-member-refs");
        let keyed = cgg_resolve::py_objects::KeyedIndex::build(&all_facts);
        all_facts.par_iter_mut().for_each(|facts| {
            cgg_resolve::type_hints::settle_python_member_refs(facts, &field_types);
            cgg_resolve::py_objects::type_receivers(
                facts,
                &field_types,
                &keyed,
                opts.fanout_cap as usize,
            );
        });
    }
    {
        let _s = cgg_core::profile::span("resolve::py-values");
        cgg_resolve::py_values::settle(&mut all_facts, opts.fanout_cap as usize);
    }
    cgg_resolve::kotlin_operators::withdraw(&mut all_facts);
    // The names a call can be "known" by — defined somewhere in the tree,
    // so not an external call — per language family. A TypeScript
    // `@Input()` from `@angular/core` is not made in-tree by a Java record
    // named `Input`; only languages that call each other's definitions
    // directly share names (`known_family`).
    let known_names_by_family: HashMap<String, std::collections::HashSet<String>> = {
        let mut by: HashMap<String, Vec<&FileFacts>> = HashMap::new();
        for f in &all_facts {
            by.entry(known_family(&f.language)).or_default().push(f);
        }
        by.into_iter()
            .map(|(fam, fs)| (fam, build_known_names_of(&fs)))
            .collect()
    };
    let empty_known: std::collections::HashSet<String> = std::collections::HashSet::new();
    // Hoisted out of the per-file loop below. It was rebuilt for every
    // file from the same names, which is O(files x names) — on netbox that
    // is 1,273 files times ~10,000 names, rebuilt 1,273 times to produce
    // the identical set each pass.
    let known_refs_by_family: HashMap<&str, std::collections::HashSet<&str>> =
        known_names_by_family
            .iter()
            .map(|(fam, names)| {
                (fam.as_str(), names.iter().map(|s| s.as_str()).collect())
            })
            .collect();
    let empty_refs: std::collections::HashSet<&str> =
        empty_known.iter().map(|s| s.as_str()).collect();
    let known_refs_for = |lang: &str| {
        known_refs_by_family
            .get(known_family(lang).as_str())
            .unwrap_or(&empty_refs)
    };
    // A Clojure file also knows the `letfn` functions it defines outside
    // any callable (WS37): a call of one in the form's body has no caller,
    // and stays a top-level invocation (a dead-code root) instead of
    // passing for an external call. `build_known_names` leaves `letfn`
    // names out, so that a local function's name classifies no other
    // file's call.
    let known_refs_by_file: HashMap<
        cgg_core::ids::FileId,
        std::collections::HashSet<&str>,
    > = all_facts
        .iter()
        .filter(|f| f.language == "clojure")
        .filter_map(|f| {
            let toplevel: Vec<&str> = f
                .definitions
                .iter()
                .filter(|d| {
                    d.attributes
                        .iter()
                        .any(|a| a == cgg_core::CLOJURE_LETFN_ATTR)
                        && !f.definitions.iter().any(|p| {
                            p.start_byte <= d.start_byte
                                && d.end_byte <= p.end_byte
                                && (p.start_byte, p.end_byte)
                                    != (d.start_byte, d.end_byte)
                        })
                })
                .map(|d| d.simple_name.as_str())
                .collect();
            (!toplevel.is_empty()).then(|| {
                let mut k = known_refs_for(&f.language).clone();
                k.extend(toplevel);
                (f.file, k)
            })
        })
        .collect();
    // Per-file and independent: `link_file` reads only its own facts
    // plus the shared `def_ids`, and `classify_external` is pure. Run
    // them in parallel and fold the results sequentially afterwards —
    // `par_iter().collect()` preserves input order, so the graph's edge
    // order, and therefore the whole output, stays byte-identical.
    type LinkRow = (
        cgg_core::ids::FileId,
        String,
        Vec<cgg_core::graph::CallEdge>,
        cgg_core::external::ClassifyResult,
        Vec<cgg_resolve::factories::TopLevelBinding>,
    );
    let linked: Vec<LinkRow> = {
        let _s = cgg_core::profile::span("resolve::intra-file-parallel");
        let cpp_bases = cgg_resolve::cpp_scope::CppBases::build(&all_facts);
        let cpp_tables =
            cgg_resolve::cpp_scope::CppTables::build(&all_facts, &cpp_bases, |f, i| {
                def_ids.get(&(f.file, i as u32)).copied()
            });
        let cpp = cgg_resolve::cpp_scope::CppScope {
            graph: &graph,
            tables: &cpp_tables,
        };
        all_facts
            .par_iter()
            .map(|facts| {
                cgg_core::deadline::check();
                let outcome =
                    link_file_in(facts, &def_ids, opts.fanout_cap as usize, Some(cpp));
                let aliases = FileAliases::from_facts(facts);
                let mut per_file_aliases = std::collections::HashMap::new();
                per_file_aliases.insert(facts.file, aliases);
                let known = known_refs_by_file
                    .get(&facts.file)
                    .unwrap_or_else(|| known_refs_for(&facts.language));
                let local_heads =
                    cgg_resolve::local_receiver_heads(facts, &outcome.unresolved);
                let classified = cgg_core::classify_external_with_locals(
                    outcome.unresolved,
                    known,
                    &facts.language,
                    Some(&per_file_aliases),
                    &local_heads,
                );
                (
                    facts.file,
                    facts.language.clone(),
                    outcome.edges,
                    classified,
                    outcome.top_level,
                )
            })
            .collect()
    };

    // The per-file audit record was found with a linear scan inside the
    // loop, which is O(files^2). Index it once.
    let rec_idx: std::collections::HashMap<cgg_core::ids::FileId, usize> = file_records
        .iter()
        .enumerate()
        .map(|(i, r)| (r.file, i))
        .collect();

    let mut intra_top_level: Vec<cgg_resolve::factories::TopLevelBinding> = Vec::new();
    for (file, lang, edges, classified, top_level) in linked {
        intra_top_level.extend(top_level);
        // Edge counts and the confidence histogram are read off the final
        // graph (`edge_metrics`), not added up here: later passes drop,
        // demote and add edges.
        graph.edges.extend(edges);

        let lang_bucket = metrics.by_language.entry(lang).or_default();
        lang_bucket.unresolved += classified.unresolved.len() as u64;
        lang_bucket.stdlib += classified.stdlib.len() as u64;
        lang_bucket.external += classified.external.len() as u64;
        metrics.unresolved_calls += classified.unresolved.len() as u64;
        metrics.stdlib_calls += classified.stdlib.len() as u64;
        metrics.external_calls += classified.external.len() as u64;

        if let Some(&i) = rec_idx.get(&file) {
            file_records[i].unresolved_calls = classified.unresolved.clone();
            file_records[i].stdlib_calls = classified.stdlib.clone();
            file_records[i].external_calls = classified.external.clone();
        }
        graph.unresolved.extend(classified.unresolved);
    }
    let link_ms = link_started.elapsed().as_secs_f64() * 1000.0;

    // --- Phase 3b: stack-graphs resolution (removed) -----------------------
    //
    // The stack-graphs integration was dropped in the tree-sitter 0.26
    // upgrade — upstream `tree-sitter-stack-graphs` pins tree-sitter 0.24
    // (ABI 14) — and `cgg_resolve::stack_graphs_resolver` has been a no-op
    // stub ever since. The orchestration that used to live here still ran
    // on every invocation: it deep-cloned the graph, the facts, and every
    // file's source bytes into a detached thread, then blocked on a
    // 60-second timeout, all to call a function that returns nothing. It
    // also kept a full copy of the corpus (`sources`) alive for the whole
    // run. Both are gone.
    //
    // `--stack-graphs` is still accepted so existing command lines keep
    // working, but it selects between three identical behaviours, so it is
    // not on `RunOptions` at all — `From<&Cli>` discards it explicitly.

    // --- Phase 3c: cross-file import-chain resolver -----------------------
    cgg_resolve::cross_file::demote_open_prototypes(&mut graph);
    let components = cgg_resolve::components::ComponentRoots::from_paths(
        outcome.candidates.iter().map(|c| c.path.as_path()),
    );
    let mut cf_out = {
        let _s = cgg_core::profile::span("resolve::cross-file");
        cgg_resolve::cross_file::resolve(
            &graph,
            &all_facts,
            opts.fanout_cap as usize,
            opts.dynamic_dispatch,
            opts.guess_unique_names,
            &components,
        )
    };
    if !cf_out.retracted.is_empty() {
        let gone: HashSet<_> = cf_out.retracted.iter().copied().collect();
        graph
            .edges
            .retain(|e| !gone.contains(&(e.src, e.dst, e.site_byte)));
    }
    graph.edges.extend(cf_out.edges);
    if !cf_out.demoted.is_empty() {
        let demoted: std::collections::HashSet<_> =
            cf_out.demoted.iter().copied().collect();
        for e in graph.edges.iter_mut() {
            if e.confidence == cgg_core::graph::Confidence::High
                && demoted.contains(&(e.src, e.dst, e.site_byte))
            {
                e.confidence = cgg_core::graph::Confidence::Medium;
                e.uncertain = Some(cgg_core::graph::Uncertainty::GuessedType);
            }
        }
    }

    // Objective-C messages, by the receiver's class and the whole selector.
    cf_out.unresolved.extend({
        let _s = cgg_core::profile::span("resolve::objc-calls");
        cgg_resolve::objc_calls::settle(&mut graph, &all_facts, opts.fanout_cap as usize)
    });

    cgg_resolve::js_objects::demote_rewritten(
        &mut graph,
        &mut all_facts,
        &cf_out.overwritten,
        &mut [&mut intra_top_level, &mut cf_out.top_level],
    );
    // Python calls of what a dict, an attribute or a stored parameter
    // holds, where no resolver bound the call.
    intra_top_level.extend({
        let _s = cgg_core::profile::span("resolve::py-objects");
        cgg_resolve::py_objects::emit(&mut graph, &all_facts, &def_ids)
    });

    // Handler factories (`app.get("/x", makeHandler(db))`): which
    // in-tree function each such call binds to, read now, while the
    // graph holds exactly what the call-site resolvers bound, and which
    // of those return a function written inside them. Only the
    // framework pass reads the answer.
    // Calls outside every callable and what they bound: the file's own
    // reading wins. Handler factories and the dead-code pass's top-level
    // roots read them.
    let mut top_level = cgg_resolve::factories::merge_top_level(
        std::mem::take(&mut intra_top_level),
        cf_out.top_level,
    );
    let factory_targets = if opts.no_entry_nodes {
        cgg_resolve::factories::FactoryTargets::new()
    } else {
        let _s = cgg_core::profile::span("resolve::handler-factories");
        let bound = {
            let _s = cgg_core::profile::span("factories::bound");
            cgg_resolve::factories::bound_factories(&graph, &all_facts, &top_level)
        };
        let returning = factories_returning_functions(&graph, &pool, &bound);
        cgg_resolve::factories::factory_targets(&bound, &returning)
    };

    // --- Phase 3c-bis: property edges --------------------------------------
    // Attribute reads that run code (`x.shape` on a `@property`), minted
    // here rather than inside `cross_file` because they need the call
    // edges that already exist: a variable assigned from a call is typed
    // through that call's edge and the callee's declared return type.
    // Free when the run recorded no reads (`--property-edges` off).
    cgg_resolve::property_edges::emit(&mut graph, &all_facts);

    // A call the cross-file pass refused because it is written through
    // a dependency (`UnresolvedReason::ExternalModule`) is external, not
    // a resolver gap. Intra-file already filed the site in one of the
    // three buckets with a generic reason; the refusal replaces that
    // record in the external bucket (a stdlib reading stands), so the
    // site is explained once, by its import, and never counted twice.
    let (cf_external, cf_unresolved): (Vec<_>, Vec<_>) =
        cf_out.unresolved.into_iter().partition(|u| {
            matches!(
                u.reason,
                cgg_core::audit::UnresolvedReason::ExternalModule { .. }
            )
        });
    {
        // Per file, in the records' order: one pass over each bucket
        // rather than a scan of the file's buckets per record (the latter
        // is quadratic in a file's site count).
        let mut moved_out_of_unresolved: HashSet<(FileId, u32, String)> = HashSet::new();
        let mut by_file: Vec<(usize, Vec<cgg_core::audit::AuditUnresolvedCall>)> =
            Vec::new();
        let mut slot_of: HashMap<usize, usize> = HashMap::new();
        for u in cf_external {
            let Some(&i) = rec_idx.get(&u.file) else {
                continue;
            };
            let slot = *slot_of.entry(i).or_insert_with(|| {
                by_file.push((i, Vec::new()));
                by_file.len() - 1
            });
            by_file[slot].1.push(u);
        }
        for (i, us) in by_file {
            let rec = &mut file_records[i];
            let lang = graph
                .files
                .get(&rec.file)
                .map(|f| f.language.clone())
                .unwrap_or_default();
            let in_stdlib: HashSet<(u32, &str)> = rec
                .stdlib_calls
                .iter()
                .map(|c| (c.site_byte, c.name.as_str()))
                .collect();
            let us: Vec<_> = us
                .into_iter()
                .filter(|u| !in_stdlib.contains(&(u.site_byte, u.name.as_str())))
                .collect();
            let keys: HashSet<(u32, String)> =
                us.iter().map(|u| (u.site_byte, u.name.clone())).collect();
            // How many unresolved records each moving key removes; the
            // first record of a key takes them all, as the per-record
            // `retain` did.
            let mut removed: HashMap<(u32, String), u64> = HashMap::new();
            rec.unresolved_calls.retain(|c| {
                let k = (c.site_byte, c.name.clone());
                if keys.contains(&k) {
                    *removed.entry(k).or_default() += 1;
                    false
                } else {
                    true
                }
            });
            let mut ext_at: HashMap<(u32, String), usize> = HashMap::new();
            for (j, c) in rec.external_calls.iter().enumerate() {
                ext_at.entry((c.site_byte, c.name.clone())).or_insert(j);
            }
            for u in us {
                let k = (u.site_byte, u.name.clone());
                let moved = removed.remove(&k).unwrap_or(0);
                if moved > 0 {
                    metrics.unresolved_calls =
                        metrics.unresolved_calls.saturating_sub(moved);
                    if let Some(b) = metrics.by_language.get_mut(&lang) {
                        b.unresolved = b.unresolved.saturating_sub(moved);
                    }
                    moved_out_of_unresolved.insert((u.file, u.site_byte, u.name.clone()));
                }
                if let Some(&j) = ext_at.get(&k) {
                    rec.external_calls[j].reason = u.reason.clone();
                } else {
                    ext_at.insert(k, rec.external_calls.len());
                    rec.external_calls.push(u);
                    metrics.external_calls += 1;
                    if let Some(b) = metrics.by_language.get_mut(&lang) {
                        b.external += 1;
                    }
                }
            }
        }
        if !moved_out_of_unresolved.is_empty() {
            graph.unresolved.retain(|c| {
                !moved_out_of_unresolved.contains(&(c.file, c.site_byte, c.name.clone()))
            });
        }
    }

    // A name read outside every definition that no callable of the run has
    // is a variable, not a call cgg could not place.
    let cf_unresolved = without_plain_values(&graph, cf_unresolved);

    // Module-scope value references the cross-file pass could not turn
    // into an edge. They are folded into the same bucket intra-file
    // fills so the dead-code name correlation sees them, and into the
    // per-file audit records so `--metrics` still explains every site.
    for u in &cf_unresolved {
        if let Some(rec) = rec_idx.get(&u.file).map(|&i| &mut file_records[i]) {
            rec.unresolved_calls.push(u.clone());
        }
        if let Some(lang) = graph.files.get(&u.file).map(|f| f.language.clone())
            && let Some(b) = metrics.by_language.get_mut(&lang)
        {
            b.unresolved += 1;
        }
    }
    metrics.unresolved_calls += cf_unresolved.len() as u64;
    graph.unresolved.extend(cf_unresolved);
    case_fold.restore(
        &mut graph,
        &mut all_facts,
        &mut file_records,
        &mut top_level,
    );

    // --- Phase 3d: FFI linker (cross-language edges) ----------------------
    // A property a Visualforce or Aura expression names has a use.
    if let Some(f) = all_facts
        .iter_mut()
        .find(|f| f.language == "apex" && !f.property_uses.accessors.is_empty())
    {
        for d in &sf_markup {
            f.property_uses.read.extend_from_slice(&d.markup.names);
            f.property_uses.written.extend_from_slice(&d.markup.names);
        }
    }
    // AngularJS templates (`ng-click`, …): read only when some JavaScript
    // registers with an `angular.module`.
    let ng_templates = if all_facts
        .iter()
        .any(|f| f.view_refs.iter().any(|v| v.kind == "ng-register"))
    {
        angular_templates(&outcome.candidates, &id_roots)
    } else {
        Vec::new()
    };
    let mut ffi_out = {
        let _s = cgg_core::profile::span("resolve::ffi");
        cgg_resolve::ffi::link_ffi(&graph, &all_facts, opts.fanout_cap as usize)
    };
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::salesforce::aura_edges(
            &graph, &sf_markup,
        ));
    // Calls between Java, Kotlin, Groovy and Scala classes.
    ffi_out
        .edges
        .extend(cgg_resolve::jvm_calls::edges(&graph, &all_facts));
    // Spring and `web.xml` configuration: read when the run holds Java,
    // for view and error dispatch and for the classes the XML declares.
    let spring_cfg = if all_facts.iter().any(|f| f.language == "java") {
        spring_config(&outcome.candidates)
    } else {
        cgg_lang::spring::SpringConfig::default()
    };
    // Spring MVC view and error dispatch, when a controller returned a view
    // name or threw.
    if all_facts
        .iter()
        .any(|f| f.language == "java" && !f.view_refs.is_empty())
    {
        let cfg = &spring_cfg;
        ffi_out
            .edges
            .extend(cgg_resolve::frameworks::spring::dispatch_edges(
                &graph, &all_facts, cfg,
            ));
    }
    // .NET DI: a service's members to the registered implementation's.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::csharp_di::di_edges(
            &graph, &all_facts,
        ));
    // A Lombok `@Delegate` member forwards to the method it copies.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::lombok::delegate_edges(&graph));
    // JSP custom tags to the handler classes their descriptors name.
    if all_facts.iter().any(|f| {
        f.view_refs
            .iter()
            .any(|v| v.kind == cgg_lang::jsp::TAG_KIND)
    }) {
        let libs = tag_libraries(&outcome.candidates, &id_roots);
        ffi_out
            .edges
            .extend(cgg_resolve::frameworks::jsp_tags::tag_edges(
                &graph, &all_facts, &libs,
            ));
    }
    // AngularJS dependency injection, by service name.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::angularjs::di_edges(
            &graph, &all_facts,
        ));
    // Rails views: `render 'x'` to the partial `_x` it names.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::haml::partial_edges(
            &graph, &all_facts,
        ));
    // Jinja/Django templates rendered or included by name.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::jinja::edges(&graph, &all_facts));
    // Serverless CLI plugins: a constructor to the methods its hook map
    // names.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::serverless_plugins::hook_edges(
            &graph, &all_facts,
        ));
    // InversifyJS: calls through injected members to the bound classes.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::inversify::di_edges(
            &graph, &all_facts,
        ));
    // Cypress custom commands: `cy.login()` to the function registered
    // as `login`.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::cypress::command_edges(
            &graph, &all_facts,
        ));
    // ASP.NET MVC `View()` to its Razor view.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::aspnet::view_edges(
            &graph, &all_facts,
        ));
    // Unity's `Invoke("M", t)` and `SendMessage("M")` to the methods named.
    ffi_out
        .edges
        .extend(cgg_resolve::frameworks::dotnet::unity_message_edges(
            &graph, &all_facts,
        ));
    graph.edges.extend(ffi_out.edges);
    // Into the per-file records too, as the cross-file pass's are: the
    // run's counts are read off both, and must agree.
    for u in &ffi_out.unresolved {
        if let Some(rec) = rec_idx.get(&u.file).map(|&i| &mut file_records[i]) {
            rec.unresolved_calls.push(u.clone());
        }
    }
    top_level.append(&mut ffi_out.top_level);
    metrics.unresolved_calls += ffi_out.unresolved.len() as u64;
    graph.unresolved.extend(ffi_out.unresolved);

    // Descriptor → implementation, after FFI because it asks the same
    // kind of question one level up and wants the whole graph present.
    let desc_edges = {
        let _s = cgg_core::profile::span("resolve::descriptor");
        cgg_resolve::descriptor::link_descriptors(&graph, &all_facts)
    };
    graph.edges.extend(desc_edges);

    // Reference edges (function-as-value, Issue 4) are captured during
    // extraction but only surfaced under `--reference-edges`. Dropped
    // after *every* resolver has run and before reconciliation/metrics
    // see them — `cross_file` also emits them now (it is what binds
    // `app.get('/x', handler)` to a handler in another module), so
    // filtering earlier let those escape the flag that gates them.
    // A method reference or method group resolved like a call is still
    // only a reference: its edges are tagged so the gate below applies.
    cgg_resolve::value_refs::tag_reference_edges(&mut graph, &all_facts);
    if !opts.reference_edges {
        graph.edges.retain(|e| !matches!(e.via, Via::Reference));
    }
    // Same belt for property edges: the pass above only mints when the
    // run recorded reads, but the graph's shape must not depend on that
    // being the only gate.
    if !opts.property_edges {
        graph.edges.retain(|e| !matches!(e.via, Via::Property));
    }
    // Writer → reader through a store: reference edges the flag asked for,
    // so added after the reference gate.
    if opts.shared_state_edges {
        let mut added = cgg_resolve::frameworks::shared_state::edges(&graph, &all_facts);
        graph.edges.append(&mut added);
    }

    // --- Phase 3e: audit reconciliation -----------------------------------
    let _phase_post_reconcile = cgg_core::profile::span("post::reconcile");
    // intra_file is the first resolver and gets first crack at every
    // call site. Calls it can't bind go into per-file `unresolved_calls`
    // / `external_calls` audit buckets. Later resolvers (stack_graphs,
    // cross_file, ffi) often resolve those calls and emit edges into
    // `graph.edges`, but they never reach back to prune the audit
    // buckets. Without this pass the audit log reads like "I couldn't
    // resolve N calls" when in fact most of them got resolved later —
    // misleading anyone trying to diagnose real gaps.
    //
    // Reconciliation: collect every (src_file, site_byte) pair that
    // ended up with a resolved edge, then strip those pairs from the
    // per-file unresolved/external lists, the run-level rollups, and
    // the by-language metrics. After this, "X unresolved, Y external"
    // means what it sounds like.
    // Keyed by the *called name* as well as the site. Chained calls share
    // a start byte — `runners.GetUITaskRunner()->PostTask(...)` begins at
    // `runners` for both calls — so a site-only key let the inner call's
    // edge erase the outer call's unresolved record, and a call dropped
    // at the fan-out cap vanished without a trace. An edge clears a
    // record only when it lands on a callable of that name, or on the
    // constructor of the class that name constructs (`Widget(3)` binds
    // `Widget.__init__`).
    let mut resolved_names: HashMap<(FileId, u32), HashSet<String>> = HashMap::new();
    // A function a module returns under another key (Lua `return { check =
    // check_phase }`) is called by that key.
    let returned_as: HashMap<FileId, &[(String, String)]> = all_facts
        .iter()
        .filter(|f| !f.module_returns.is_empty())
        .map(|f| (f.file, f.module_returns.as_slice()))
        .collect();
    for e in &graph.edges {
        let (Some(src), Some(dst)) =
            (graph.callables.get(&e.src), graph.callables.get(&e.dst))
        else {
            continue;
        };
        let slot = resolved_names.entry((src.file, e.site_byte)).or_default();
        slot.insert(
            cgg_resolve::case_fold::key(&dst.language, &dst.simple_name).into_owned(),
        );
        if let Some(rets) = returned_as.get(&dst.file) {
            for (key, local) in rets.iter() {
                if *local == dst.qualified_name {
                    slot.insert(key.clone());
                }
            }
        }
        let segs: Vec<&str> = dst
            .qualified_name
            .split(['.', ':'])
            .filter(|x| !x.is_empty())
            .collect();
        if segs.len() >= 2 {
            slot.insert(segs[segs.len() - 2].to_string());
        }
    }
    // A paren-less site (Scala `b.size`, a Ruby bare `helper`) that bound
    // nothing is a value read, not a call: it leaves no audit record.
    let paren_less_sites: HashSet<(FileId, u32, &str)> = all_facts
        .iter()
        .flat_map(|f| {
            f.references
                .iter()
                .filter(|r| r.paren_less)
                .map(move |r| (f.file, r.site_byte, r.name.as_str()))
        })
        .collect();
    fn leaf_of(name: &str) -> &str {
        name.rsplit(['.', ':']).next().unwrap_or(name)
    }
    // A call written through an import alias (`from m import f as g`,
    // `use m::f as g`, Julia `using A: f as g`) binds a callable whose
    // name is not the one written. Where the file records exactly one
    // call at the site, a direct call edge from it is that call's,
    // whatever name it bound; chained calls, which share a start byte,
    // keep the name check above.
    let mut refs_at: HashMap<(FileId, u32), u32> = HashMap::new();
    for f in &all_facts {
        for r in &f.references {
            *refs_at.entry((f.file, r.site_byte)).or_default() += 1;
        }
    }
    // A symbol a macro looks up (`sym!(lib, "f")`) is recorded where the
    // macro is called: that call's edge does not answer for the symbol.
    let looked_up: HashSet<(FileId, u32, &str)> = all_facts
        .iter()
        .flat_map(|f| {
            let lookups = f.symbol_lookups.iter();
            lookups.map(move |l| (f.file, l.site_byte, l.name.as_str()))
        })
        .collect();
    let direct_sites: HashSet<(FileId, u32)> = graph
        .edges
        .iter()
        .filter(|e| matches!(e.via, Via::Direct))
        .filter_map(|e| {
            let src = graph.callables.get(&e.src)?;
            graph
                .callables
                .contains_key(&e.dst)
                .then_some((src.file, e.site_byte))
        })
        .collect();
    let languages: HashMap<FileId, String> = graph
        .files
        .values()
        .map(|f| (f.id, f.language.clone()))
        .collect();
    let resolved_at = |file: FileId, byte: u32, name: &str| -> bool {
        resolved_names.get(&(file, byte)).is_some_and(|names| {
            let lang = languages.get(&file).map_or("", String::as_str);
            let key = cgg_resolve::case_fold::key(lang, name);
            names.contains(leaf_of(&key)) || names.contains(key.as_ref())
        }) || paren_less_sites.contains(&(file, byte, name))
            || (refs_at.get(&(file, byte)) == Some(&1)
                && direct_sites.contains(&(file, byte))
                && !looked_up.contains(&(file, byte, name)))
    };

    let mut removed_per_lang_unresolved: HashMap<String, u64> = HashMap::new();
    let mut removed_per_lang_stdlib: HashMap<String, u64> = HashMap::new();
    let mut removed_per_lang_external: HashMap<String, u64> = HashMap::new();
    let mut total_removed_unresolved: u64 = 0;
    let mut total_removed_stdlib: u64 = 0;
    let mut total_removed_external: u64 = 0;
    for rec in &mut file_records {
        let lang = graph
            .files
            .get(&rec.file)
            .map(|f| f.language.clone())
            .unwrap_or_default();

        let before_u = rec.unresolved_calls.len();
        rec.unresolved_calls
            .retain(|c| !resolved_at(c.file, c.site_byte, &c.name));
        let dropped_u = (before_u - rec.unresolved_calls.len()) as u64;
        if dropped_u > 0 {
            *removed_per_lang_unresolved.entry(lang.clone()).or_default() += dropped_u;
        }
        total_removed_unresolved += dropped_u;

        let before_s = rec.stdlib_calls.len();
        rec.stdlib_calls
            .retain(|c| !resolved_at(c.file, c.site_byte, &c.name));
        let dropped_s = (before_s - rec.stdlib_calls.len()) as u64;
        if dropped_s > 0 {
            *removed_per_lang_stdlib.entry(lang.clone()).or_default() += dropped_s;
        }
        total_removed_stdlib += dropped_s;

        let before_e = rec.external_calls.len();
        rec.external_calls
            .retain(|c| !resolved_at(c.file, c.site_byte, &c.name));
        let dropped_e = (before_e - rec.external_calls.len()) as u64;
        if dropped_e > 0 {
            *removed_per_lang_external.entry(lang).or_default() += dropped_e;
        }
        total_removed_external += dropped_e;
    }

    metrics.unresolved_calls = metrics
        .unresolved_calls
        .saturating_sub(total_removed_unresolved);
    metrics.stdlib_calls = metrics.stdlib_calls.saturating_sub(total_removed_stdlib);
    metrics.external_calls = metrics
        .external_calls
        .saturating_sub(total_removed_external);
    for (lang, n) in removed_per_lang_unresolved {
        if let Some(b) = metrics.by_language.get_mut(&lang) {
            b.unresolved = b.unresolved.saturating_sub(n);
        }
    }
    for (lang, n) in removed_per_lang_stdlib {
        if let Some(b) = metrics.by_language.get_mut(&lang) {
            b.stdlib = b.stdlib.saturating_sub(n);
        }
    }
    for (lang, n) in removed_per_lang_external {
        if let Some(b) = metrics.by_language.get_mut(&lang) {
            b.external = b.external.saturating_sub(n);
        }
    }

    // graph.unresolved is the cross-file rollup. Same prune.
    graph
        .unresolved
        .retain(|c| !resolved_at(c.file, c.site_byte, &c.name));

    // Two passes can record the same site — the intra-file linker with
    // the generic "no candidate in this file", a later pass with the
    // actual cause. Keep one record per call, preferring the specific
    // reason: the whole point of the reason field is to say *why*, and
    // `no-candidate-in-file` on a name cgg has parsed and indexed reads
    // as "this name does not exist", which is the opposite of the truth.
    // The per-file audit buckets get the same treatment, and the run
    // counters are taken from the result: they counted every record, so
    // `-t json` listed fewer unresolved calls than its own `metrics` (and
    // the stderr summary) claimed.
    keep_one_record_per_call(&mut graph.unresolved);
    for rec in &mut file_records {
        keep_one_record_per_call(&mut rec.unresolved_calls);
    }
    metrics.unresolved_calls = graph.unresolved.len() as u64;
    for b in metrics.by_language.values_mut() {
        b.unresolved = 0;
    }
    for u in &graph.unresolved {
        if let Some(f) = graph.files.get(&u.file) {
            metrics
                .by_language
                .entry(f.language.clone())
                .or_default()
                .unresolved += 1;
        }
    }

    // A HAML view's call of an application helper binds through Rails'
    // convention, not the source: `low`.
    {
        cgg_resolve::frameworks::haml::cap_helper_edges(&mut graph);
        // An EEx template's calls bind through a scope Phoenix's
        // conventions imply: never `high`.
        cgg_resolve::frameworks::haml::cap_template_edges(&mut graph);
    }

    // A call after `return`/`throw` never runs: its edge is not
    // structurally certain. Regions exist only under `--dead-code`.
    {
        cgg_resolve::unreachable::cap_unreachable_edges(&mut graph, &all_facts);
    }

    // `--externals`: attribute every call that left the tree, from the
    // post-reconciliation buckets — the same population the exit nodes
    // read. Reads the buckets, the facts and the graph; writes none of
    // them.
    let mut externals_inventory = opts.externals.as_ref().map(|spec| {
        // Which in-tree callable each hand-off argument names, by the
        // resolver's own reading; adds nothing to the graph.
        let handoffs = cgg_resolve::handoffs::bind(
            &graph,
            &mut all_facts,
            &def_ids,
            opts.fanout_cap as usize,
            &components,
        );
        let _s = cgg_core::profile::span("post::externals::attribute");
        cgg_resolve::externals::inventory(
            &graph,
            &all_facts,
            &file_records,
            spec,
            &handoffs,
        )
    });

    // Synthesize external/stdlib exit nodes from the *post-reconciliation*
    // buckets, so calls that a later resolver bound are not surfaced.
    if opts.include_external || opts.include_stdlib {
        let _s = cgg_core::profile::span("post::exit-nodes");
        synthesize_exit_nodes(
            &mut graph,
            &file_records,
            &mut stable_ids,
            opts.include_external,
            opts.include_stdlib,
        );
    }

    // --- Phase 3f: framework entry nodes -----------------------------------
    //
    // The mirror of the exit nodes above, and deliberately asymmetric
    // with them: exit nodes are opt-in, entry nodes are on by default.
    // An exit node tells you nothing you did not already know — you saw
    // the call. An entry node tells you something the source cannot: a
    // handler with in-degree zero is not merely incomplete, it is a
    // false claim that nothing calls it.
    //
    // Runs even in dead-code mode, where node-only additions are
    // switched off, because an entry node is not node-only: it adds an
    // inbound edge to a real callable, which can only ever mark
    // something live.
    let mut framework_out = if opts.no_entry_nodes {
        cgg_resolve::frameworks::FrameworkOutcome::default()
    } else {
        let templates = deploy_templates(&outcome.candidates);
        let sls_manifests = serverless_plugin_manifests(&outcome.candidates);
        // `META-INF/services` and Ktor's `application.conf`.
        let jvm_config: Vec<_> = if all_facts.iter().any(|f| {
            matches!(f.language.as_str(), "java" | "kotlin" | "groovy" | "scala")
        }) {
            outcome
                .candidates
                .par_iter()
                .filter_map(|c| cgg_lang::jvm_config::read(&tree_files, &c.path))
                .collect()
        } else {
            Vec::new()
        };
        // Walked files with no facts: where a framework's configuration
        // file may sit (`.mocharc.json`).
        let parsed: HashSet<&Path> = all_facts.iter().map(|f| f.path.as_path()).collect();
        let unparsed: Vec<String> = outcome
            .candidates
            .iter()
            .filter(|c| !parsed.contains(c.path.as_path()))
            .map(|c| {
                stable_ids::root_relative(&c.path, &id_roots)
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        cgg_resolve::frameworks::detect_with_templates(
            &graph,
            &all_facts,
            &config.frameworks,
            &templates,
            &sf_markup,
            &ng_templates,
            &spring_cfg,
            &sls_manifests,
            &factory_targets,
            &unparsed,
            &jvm_config,
        )
    };
    // `--no-test-entries`: a harness case keeps its test-root mark but
    // mints no node, so the graph loses one `entry` arrow per case.
    if opts.no_test_entries {
        for e in &mut framework_out.entries {
            if e.kind == cgg_core::frameworks::TrustKind::Test {
                e.node = false;
            }
        }
    }
    // Only the entries that mint no node. A node-bearing entry already
    // says "the framework calls this" *in the graph*, and proving
    // liveness through it is strictly more informative — `--why-live`
    // prints the route rather than asserting the handler is its own
    // root. Bucket D (§8) has no node to prove anything through, so
    // marking the target directly is the only way to express it.
    let framework_roots: Vec<(String, CallableId)> = framework_out
        .entries
        .iter()
        .filter(|e| !e.node)
        .map(|e| {
            let test = if e.kind == cgg_core::frameworks::TrustKind::Test {
                cgg_core::frameworks::TEST_ROOT_LABEL_PREFIX
            } else {
                ""
            };
            (
                format!("{test}{}:{}", e.framework, e.shape.slug()),
                e.target,
            )
        })
        .chain(framework_out.declaration_roots.iter().cloned())
        .collect();
    if !framework_out.entries.is_empty() {
        let _s = cgg_core::profile::span("post::entry-nodes");
        let full_routes = cgg_resolve::frameworks::http::full_routes(
            &all_facts,
            &framework_out.entries,
        );
        synthesize_entry_nodes(
            &mut graph,
            &framework_out.entries,
            &full_routes,
            &mut stable_ids,
        );
    }
    // Client ↔ server links (`frameworks::channels`): a client call of a
    // protocol reaches the server handler serving the same key, across
    // libraries and languages. Needs the entries, so it lives here
    // (message-queue consumers name their own handlers, so it runs even
    // when no entry was found).
    if !opts.no_entry_nodes {
        let _s = cgg_core::profile::span("post::channels");
        for e in cgg_resolve::frameworks::channels::edges(
            &graph,
            &all_facts,
            &framework_out.entries,
        ) {
            graph.add_edge(e);
        }
    }
    // HTTP requests reach the route handlers serving their method and
    // path (`frameworks::http`).
    if !framework_out.entries.is_empty() {
        let _s = cgg_core::profile::span("post::http-links");
        for e in cgg_resolve::frameworks::http::edges(
            &graph,
            &all_facts,
            &framework_out.entries,
        ) {
            graph.add_edge(e);
        }
    }
    let mut framework_coverage = framework_out.coverage;
    // `--externals` only: a third-party library's decorators on callables
    // no framework rule entered are libraries cgg saw and has no rules
    // for. Read from the inventory the pass already built.
    if let Some(inv) = externals_inventory.as_ref()
        && !inv.decorated.is_empty()
    {
        let entered: HashSet<CallableId> =
            framework_out.entries.iter().map(|e| e.target).collect();
        let seen = &mut framework_coverage.seen_no_rules;
        for row in
            cgg_resolve::externals::unrecognised_decorators(&inv.decorated, &entered)
        {
            if !seen
                .iter()
                .any(|s| s.id == row.id && s.language == row.language)
            {
                seen.push(row);
            }
        }
    }

    // Interface/trait dynamic-dispatch fan-out (Issue 3). Over-approximated
    // declaration → implementation edges, tagged `Via::Dynamic`; opt-in.
    if opts.dynamic_dispatch {
        let _s = cgg_core::profile::span("resolve::dispatch");
        add_dispatch_fanout(&mut graph, &all_facts, dead_mode);
    }

    // Account any synthesized nodes/edges (exit nodes, dispatch fan-out)
    // in the run metrics so the audit and summary stay consistent with
    // the emitted graph. A no-op when no synthesis ran.
    // Deduplicate edges (same src+dst+site_byte, keep highest
    // confidence) before the counts are taken, so they describe the
    // edges the artifact carries.
    {
        let _s = cgg_core::profile::span("post::dedup-edges");
        dedup_edges(&mut graph);
    }
    edge_metrics(&mut metrics, &graph);
    // Inter-file edges of the full graph — computed here (pre-query) so
    // the summary's `cross-file` count is consistent with `edges` even
    // for a `--filter`'d run. (`--filter`/`-n` later narrows what's
    // *emitted*, but the summary reports the whole-analysis totals.)
    let cross_file = graph
        .edges
        .iter()
        .filter(|e| {
            graph.callables.get(&e.src).map(|s| s.file)
                != graph.callables.get(&e.dst).map(|d| d.file)
        })
        .count() as u64;

    // The analysis needs the per-file audit records (for the external
    // call buckets), but the loop below consumes them into events. Clone
    // only in dead-code mode so the ordinary path pays nothing.
    let dead_file_records: Vec<AuditFileRecord> = if dead_mode {
        file_records.clone()
    } else {
        Vec::new()
    };

    // A module-level call that bound has no caller to draw an edge from, and
    // is no gap: the run counts it apart (`module_level_calls`). The graph's
    // own records go once dead code, which roots their targets, has run.
    let bound_at_module_level = module_level_bindings(&graph, &top_level);
    for rec in &mut file_records {
        rec.unresolved_calls
            .retain(|u| !bound_at_module_level.contains(u));
    }
    for u in &graph.unresolved {
        if !bound_at_module_level.contains(u) {
            continue;
        }
        metrics.module_level_calls += 1;
        metrics.unresolved_calls -= 1;
        if let Some(b) = graph
            .files
            .get(&u.file)
            .and_then(|f| metrics.by_language.get_mut(&f.language))
        {
            b.unresolved -= 1;
        }
    }

    // Bucket the unresolved population by the dependency it belongs to,
    // before the records are moved into the event stream.
    let unresolved_modules = group_unresolved_by_module(&file_records, &all_facts);
    let (unresolved_sites, external_sites) =
        file_records.iter().fold((0usize, 0usize), |(u, e), r| {
            (u + r.unresolved_calls.len(), e + r.external_calls.len())
        });

    // Push every per-file audit record as a FileAnalyzed event.
    for rec in file_records {
        events.push(AuditEvent::FileAnalyzed(rec));
    }

    for skip in &outcome.skips {
        let slug = format!("skip:{}", skip.reason.slug());
        let bucket = metrics.by_language.entry(slug).or_default();
        bucket.files += 1;

        events.push(AuditEvent::FileSkipped {
            path: skip.path.clone(),
            reason: skip.reason.clone(),
        });
        metrics.files_skipped += 1;
    }

    metrics.phases.walk_ms = walk_ms;
    let parse_wall = parse_started.elapsed().as_secs_f64() * 1000.0;
    metrics.phases.extract_ms = (parse_wall - metrics.phases.parse_ms).max(0.0);
    metrics.phases.link_ms = link_ms;
    metrics.wall_ms = started.elapsed().as_secs_f64() * 1000.0;
    // The profile table is rendered by `main` from `metrics.wall_ms` after
    // this returns: several phase spans deliberately live to the end of this
    // function, so rendering here would report them as zero.
    // The coverage disclosure goes into the audit log unconditionally,
    // so a machine consumer sees the gap list even when nobody read
    // stderr. The engine copies the disclaimer in; no writer here can
    // drop it.
    if !opts.no_entry_nodes {
        events.push(AuditEvent::FrameworkCoverage {
            coverage: framework_coverage.clone(),
        });
    }
    if !unresolved_modules.is_empty() {
        events.push(AuditEvent::UnresolvedByModule {
            modules: unresolved_modules.clone(),
        });
        // Top few on stderr, full list in the audit. "What can I not see
        // from here, and how much of it is there" is often the actual
        // question in audit work, and the tally quantifies the evidence
        // gap for free — but only if it is in front of the reader.
        // The tally reads both buckets (see `group_unresolved_by_module`):
        // a call screened as external is as invisible as one no resolver
        // placed. Say so — "N unresolved" counted the external ones too.
        let total: u32 = unresolved_modules.iter().map(|m| m.count).sum();
        let mut line = format!(
            "cgg: {total} call(s) outside the graph ({unresolved_sites} unresolved, \
             {external_sites} external) across {} module(s) — largest:",
            unresolved_modules.len()
        );
        for m in unresolved_modules.iter().take(3) {
            line.push_str(&format!(" {} ({})", m.module, m.count));
        }
        if unresolved_modules.len() > 3 {
            line.push_str(" …");
        }
        line.push_str(" [full list in the audit log]\n");
        transcript.push(Emission::line(line));
    }

    events.push(AuditEvent::RunFinished {
        metrics: metrics.clone(),
    });

    // The graph carries its own copy, which is what `-t json` serializes.
    // Nothing assigned it, so every `-t json` run reported zeros — and
    // `confidence_histogram` and `unresolved_calls` are exactly what a
    // programmatic consumer reads to decide how far to trust the graph.
    // Reading zeros suggests a clean, fully-resolved result, which is
    // the opposite of what an all-zero histogram means.
    graph.metrics = metrics.clone();

    // --- Phase 4: emit ----------------------------------------------------
    let _phase_post_emit = cgg_core::profile::span("post::emit");

    // `--since` augments `--filter` with the qualified names of every
    // callable whose body overlaps a changed line range from the diff.
    let mut effective_filters = opts.filter.clone();
    let mut since_diff: Option<since::SinceDiff> = None;
    let mut since_seeds_found: Option<usize> = None;
    if let Some(revspec) = opts.since.as_deref() {
        // Anchor the revspec on the tree being analyzed, not on wherever
        // the shell happens to be. Resolving against the process cwd meant
        // `cgg /path/to/project --since HEAD~1..HEAD` diffed whatever
        // repository the *caller* was standing in and seeded the graph
        // from unrelated changes — a wrong answer with no error. `--help`
        // has always said the analysis path is what must be in a repo,
        // and config discovery already anchors this way.
        let anchor = match opts.paths.first() {
            Some(p) if p.is_dir() => p.clone(),
            Some(p) => p
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(".")),
            None => std::env::current_dir().context("getting current dir for --since")?,
        };
        let diff = since::resolve_since(revspec, &anchor)
            .with_context(|| format!("resolving --since {revspec}"))?;
        let ranges = &diff.changed;
        let (seeds, unmatched) = since_seeds(&graph, ranges);
        events.push(AuditEvent::SinceResolved {
            revspec: revspec.to_string(),
            files_changed: ranges.len() as u64,
            matched_seeds: seeds.clone(),
            unmatched_files: unmatched.clone(),
            // Filled in once the base revision has been read, below.
            deleted_callables: Vec::new(),
            deleted_unavailable: None,
        });
        // `always`: never gated on `--quiet`, verified against 0.5.0.
        transcript.push(Emission::always(format!(
            "cgg: --since {revspec}: {} file(s) changed, {} callable seed(s), {} unmatched file(s)\n",
            ranges.len(),
            seeds.len(),
            unmatched.len()
        )));
        for name in &seeds {
            // Anchor with `^…$` so each seed selects exactly that one
            // qualified name, not anything containing it.
            effective_filters.push(format!("^{}$", regex::escape(name)));
        }
        since_seeds_found = Some(seeds.len());
        since_diff = Some(diff);
    }

    // --- Dead-code analysis (pre-query) ------------------------------------
    let _phase_post_deadcode = cgg_core::profile::span("post::deadcode");
    //
    // This must run on the *unpruned* graph. `query::prune` drops
    // callables outright, so a filtered subgraph would report every
    // remaining callable's callers as absent. `--filter` and the
    // `--exclude-*` flags therefore scope the finding list, never the
    // graph the analysis sees.
    // `--dead-code` annotates the graph rather than replacing it. The
    // graph is what cgg is for, and "unreferenced" is a property of a
    // node in it — so the finding rides on the node and every existing
    // formatter renders it. The detailed report goes to a sidecar,
    // following the same convention the audit already uses.
    let mut graph = graph;
    graph.settle_synthetic_kinds();
    debug_check_graph(&graph, "after the resolvers");
    if !dead_mode {
        graph
            .unresolved
            .retain(|u| !bound_at_module_level.contains(u));
    }
    // `--report-unreferenced` replaces the graph, like `--why-live`.
    // Deliberately *not* part of the dead-code pipeline: it asks a
    // strictly weaker question — "does anything point at this?" — and
    // that weakness is the feature. Dead-code reachability cascades, so
    // one unrooted framework handler drags its whole subtree into the
    // report; this cannot, because it never looks past one edge.
    if opts.report_unreferenced {
        let mut referenced: std::collections::HashSet<CallableId> =
            std::collections::HashSet::new();
        for e in &graph.edges {
            referenced.insert(e.dst);
        }
        // An implementation reached only through the interface or trait
        // member it implements is referenced, `--dynamic-dispatch` or
        // not. Counted on a copy: the graph the run emits is unchanged.
        if !opts.dynamic_dispatch {
            let mut dispatched = graph.clone();
            add_dispatch_fanout(&mut dispatched, &all_facts, dead_mode);
            for e in &dispatched.edges {
                referenced.insert(e.dst);
            }
        }
        let roots: HashMap<CallableId, String> = framework_roots
            .iter()
            .map(|(rule, id)| (*id, rule.clone()))
            .collect();
        let mut findings: Vec<crate::outcome::UnreferencedFinding> = graph
            .callables
            .values()
            .filter(|c| !c.synthetic && !referenced.contains(&c.id))
            .map(|c| crate::outcome::UnreferencedFinding {
                qualified_name: c.qualified_name.clone(),
                path: graph
                    .files
                    .get(&c.file)
                    .map(|f| f.path.display().to_string())
                    .unwrap_or_default(),
                start_line: c.start_line,
                root: roots.get(&c.id).cloned(),
            })
            .collect();
        findings.sort_by(|a, b| {
            a.qualified_name
                .cmp(&b.qualified_name)
                .then_with(|| a.start_line.cmp(&b.start_line))
        });
        transcript.push(Emission::Unreferenced(findings));
        transcript.push(Emission::Audit);
        return Ok(RunOutcome {
            graph,
            transcript,
            events,
            metrics,
            framework_coverage,
            dead_code: None,
            externals: None,
            dead_code_marked: 0,
            dead_code_threshold: opts.dead_code_confidence,
            cross_file_edges: cross_file,
            since_seeds: since_seeds_found,
            jobs,
        });
    }

    let mut dead_code: Option<cgg_core::deadcode::DeadCodeReport> = None;
    let mut dead_code_marked = 0usize;

    if dead_mode {
        // OCaml: a value read by its name is used; no call says so.
        let (edges, read_at_top) =
            cgg_resolve::ocaml_modules::read_edges(&graph, &all_facts);
        graph.edges.extend(edges);
        top_level.extend(read_at_top);
        // `--why-live` replaces the output: its answer is a proof, not a
        // graph. The early return is load-bearing — the query, run
        // summary, coverage table and `--lang` hints below never ran for
        // it before the analyze/emit split either.
        if !opts.why_live.is_empty() {
            let proofs = why_live_proofs(
                opts,
                &graph,
                &all_facts,
                &config,
                &framework_roots,
                &top_level,
                &mut transcript,
            )?;
            // Proof, then audit — the order the pre-split path wrote them.
            transcript.push(Emission::WhyLive(proofs));
            transcript.push(Emission::Audit);
            graph
                .unresolved
                .retain(|u| !bound_at_module_level.contains(u));
            return Ok(RunOutcome {
                graph,
                transcript,
                events,
                metrics,
                framework_coverage,
                dead_code: None,
                externals: None,
                dead_code_marked: 0,
                dead_code_threshold: opts.dead_code_confidence,
                cross_file_edges: cross_file,
                since_seeds: since_seeds_found,
                jobs,
            });
        }
        let mut dc = dead_code_analysis(
            opts,
            &mut graph,
            &dead_file_records,
            &all_facts,
            // No filter at all, and not one that `--since` left empty.
            (opts.since.is_none() || !effective_filters.is_empty())
                .then_some(&effective_filters[..]),
            &config,
            config_path.as_deref(),
            &framework_roots,
            &top_level,
            &framework_markers(&framework_coverage),
            &mut transcript,
        )
        .context("running dead-code analysis")?;
        dead_code_marked = dc.marked;
        graph
            .unresolved
            .retain(|u| !bound_at_module_level.contains(u));
        dc.report.summary.unresolved_call_sites = graph.unresolved.len() as u32;
        if let Some(toml) = dc.roots_baseline {
            // Written where `process::exit(0)` used to be: after the
            // `--ignore-attributes` note, before anything else. No
            // `Emission::Audit` — that is the whole reason no audit is
            // written, rather than a special case in the emitter.
            transcript.push(Emission::RootsBaseline(toml));
            // A config file, not a graph, and no report or audit: the
            // pre-split code exited before either could run. The report
            // data still rides along for library callers.
            return Ok(RunOutcome {
                graph,
                transcript,
                events,
                metrics,
                framework_coverage,
                dead_code: Some(dc.report),
                externals: None,
                dead_code_marked,
                dead_code_threshold: opts.dead_code_confidence,
                cross_file_edges: cross_file,
                since_seeds: since_seeds_found,
                jobs,
            });
        }
        // The marker was pushed inside `dead_code_analysis`, between the
        // note and the summary; doing it here would land after both.
        dead_code = Some(dc.report);
    }

    // `--externals`: example branches from the full graph, then one leaf
    // per library symbol added to it. The graph keeps every callable and
    // edge of the run. After dead code, which must see the graph without
    // the leaves; before the query, which slices the result.
    let mut externals_report: Option<cgg_core::ExternalsReport> = None;
    if let Some(inv) = externals_inventory.take() {
        let _s = cgg_core::profile::span("post::externals::branches");
        let mut report = inv.report;
        cgg_resolve::externals::fill_branches(&mut report, &graph);
        add_external_leaves(&mut graph, &inv.leaves, &mut stable_ids, &id_roots);
        graph.settle_synthetic_kinds();
        externals_report = Some(report);
        // The leaves are part of the graph the run emits.
        let mut m = std::mem::take(&mut graph.metrics);
        edge_metrics(&mut m, &graph);
        graph.metrics = m;
    }

    // What `--since` deleted, from the base revision. After dead code and
    // `--externals`, which report on the analyzed tree alone; before the
    // query, whose seeds the deleted callables join.
    if let (Some(revspec), Some(diff), false) =
        (opts.since.as_deref(), &since_diff, opts.no_deleted)
    {
        let _s = cgg_core::profile::span("post::since::deleted");
        let found = deleted::find(
            opts,
            config_path.as_deref(),
            revspec,
            diff,
            &graph,
            &mut stable_ids,
        );
        let (names, unavailable) = match found {
            Ok(gone) => {
                let names = gone.names();
                gone.add_to(&mut graph);
                (names, None)
            }
            // The rest of the answer stands, so it is given; what it lacks
            // is said, `-q` or not.
            Err(e) => {
                let why = format!("{e:#}");
                transcript.push(Emission::always(format!(
                    "cgg: --since {revspec}: deleted functions are NOT shown: {why}\n"
                )));
                (Vec::new(), Some(why))
            }
        };
        if !names.is_empty() {
            transcript.push(Emission::always(format!(
                "cgg: --since {revspec}: {} deleted callable(s), marked in the graph \
                 (--no-deleted leaves them out)\n",
                names.len()
            )));
        }
        since_seeds_found = since_seeds_found.map(|n| n + names.len());
        for name in &names {
            effective_filters.push(format!("^{}$", regex::escape(name)));
        }
        for ev in &mut events {
            if let AuditEvent::SinceResolved {
                deleted_callables,
                deleted_unavailable,
                ..
            } = ev
            {
                deleted_callables.clone_from(&names);
                deleted_unavailable.clone_from(&unavailable);
            }
        }
    }

    let total_callables = graph.callables.len();
    let (graph, query_stats, path_stats) = {
        let _s = cgg_core::profile::span("post::query");
        if opts.path_query() {
            // Exclusions first, so the witness routes around what the
            // caller excluded instead of being cut in two afterwards.
            let g = query::apply_exclusions(
                &graph,
                &opts.exclude_partial,
                &opts.exclude_glob,
                &opts.exclude_regex,
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            let (g, mut ps) = query::apply_path_query(
                &g,
                opts.path_from.as_deref(),
                opts.path_to.as_deref(),
            )
            .map_err(|e| anyhow::anyhow!(e))?;
            // No path: would one run through interface or trait dispatch?
            // Asked of a copy, so the answer stays "no path" and only the
            // note names the flag that would add those edges.
            if !ps.found && !opts.dynamic_dispatch {
                let mut dispatched = graph.clone();
                add_dispatch_fanout(&mut dispatched, &all_facts, dead_mode);
                let dispatched = query::apply_exclusions(
                    &dispatched,
                    &opts.exclude_partial,
                    &opts.exclude_glob,
                    &opts.exclude_regex,
                )
                .map_err(|e| anyhow::anyhow!(e))?;
                let (_, through) = query::apply_path_query(
                    &dispatched,
                    opts.path_from.as_deref(),
                    opts.path_to.as_deref(),
                )
                .map_err(|e| anyhow::anyhow!(e))?;
                ps.dispatch_hops = through.found.then_some(through.hops);
            }
            (g, query::QueryStats::default(), Some(ps))
        } else if opts.since.is_some() && effective_filters.is_empty() {
            // The diff changed no callable. An empty filter list means "no
            // query", which would answer with the whole graph.
            (Graph::new(), query::QueryStats::default(), None)
        } else {
            let (g, qs) =
                query::apply_query(&graph, &effective_filters, opts.hops, opts.max_paths)
                    .map_err(|e| anyhow::anyhow!(e))?;
            (g, qs, None)
        }
    };
    if let Some(ps) = path_stats {
        let note = query::path_note(
            &ps,
            opts.path_from.as_deref().unwrap_or(""),
            opts.path_to.as_deref().unwrap_or(""),
        );
        // "No path" survives `-q`: without it an empty graph is
        // indistinguishable from a query that matched nothing at all.
        transcript.push(if ps.found {
            Emission::line(note)
        } else {
            Emission::always(note)
        });
    }
    // A capped `-n 0` looks exactly like a complete one in the output,
    // so the cap has to announce itself in both places a caller might
    // look: the audit trail after the fact, and stderr right now.
    if query_stats.paths_truncated {
        events.push(AuditEvent::PathsTruncated {
            max_paths: opts.max_paths,
            paths_emitted: query_stats.paths_emitted,
        });
        transcript.push(Emission::line(format!(
            "cgg: -n 0 stopped at --max-paths {} ({} path(s) kept) — the graph \
             omits paths that exist; raise --max-paths or narrow --filter\n",
            opts.max_paths, query_stats.paths_emitted,
        )));
    }
    let selected = graph.callables.len();
    let mut graph = query::apply_exclusions(
        &graph,
        &opts.exclude_partial,
        &opts.exclude_glob,
        &opts.exclude_regex,
    )
    .map_err(|e| anyhow::anyhow!(e))?;
    // Kept under `-q`, as a path query's "no path" is: an empty graph reads
    // like a tree that holds nothing.
    if !opts.path_query()
        && let Some(note) = query::nothing_selected_note(
            opts,
            (total_callables, selected, graph.callables.len()),
        )
    {
        transcript.push(Emission::always(note));
    }
    query_metrics(&mut graph);

    // Last transform on the graph, and deliberately last: it composes
    // with `--filter`, `-n` and `--exclude-*` rather than competing with
    // them, and it must not run before dead-code marking or the
    // `unreferenced` marks it aggregates would not exist yet.
    let graph = apply_rollup(graph, opts, &id_roots, &mut transcript, &mut events)?;
    debug_check_graph(&graph, "after the query and rollup");

    // Here, before the run summary: without `-o` the graph goes to stdout
    // and the summary to stderr, so the position is visible to anyone piping
    // both. See `Emission`.
    if externals_report.is_some() {
        transcript.push(Emission::ExternalsReport);
    }
    transcript.push(Emission::Graph);
    transcript.push(Emission::Audit);

    // Break "X skipped" down by reason so users don't see e.g. "22
    // skipped" and assume cgg missed 22 Rust files when it's actually
    // 22 Cargo.toml/yaml/.comp files (unknown-extension). We tally
    // from the audit events list rather than outcome.skips because
    // files can also be skipped *during* processing (e.g., language
    // detector returned nothing) and those don't appear in
    // outcome.skips. Sorted by count, descending; ties broken
    // alphabetically.
    //
    // Also tally per-language for the LanguageFilter variant so we
    // can emit an actionable hint ("note: 5 file(s) detected as
    // 'python' were excluded by --lang ...").
    let mut skip_counts: HashMap<&'static str, u64> = HashMap::new();
    let mut lang_filter_counts: HashMap<String, u64> = HashMap::new();
    for ev in &events {
        if let AuditEvent::FileSkipped { reason, .. } = ev {
            *skip_counts.entry(reason.slug()).or_default() += 1;
            if let SkipReason::LanguageFilter(lang) = reason {
                *lang_filter_counts.entry(lang.clone()).or_default() += 1;
            }
        }
    }
    let skip_breakdown = if skip_counts.is_empty() {
        String::new()
    } else {
        let mut pairs: Vec<_> = skip_counts.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
        let inner = pairs
            .iter()
            .map(|(slug, n)| format!("{n} {slug}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(" ({inner})")
    };

    // Parsed by `scripts/update-readme-stats.py` on every commit —
    // reflowing it breaks the README patcher silently.
    transcript.push(Emission::line(format!(
        "cgg: {disc} files, {an} analyzed, {sk} skipped{breakdown}; \
         {ca} callables, {ed} edges ({cf} cross-file), \
         {ur} unresolved, {sl} stdlib, {ext} external ({ms:.1} ms)\n",
        disc = metrics.files_discovered,
        an = metrics.files_analyzed,
        sk = metrics.files_skipped,
        breakdown = skip_breakdown,
        ca = metrics.callables,
        ed = metrics.edges,
        cf = cross_file,
        ur = metrics.unresolved_calls,
        sl = metrics.stdlib_calls,
        ext = metrics.external_calls,
        ms = metrics.wall_ms
    )));

    // Framework coverage. Recorded whenever anything was recognised — or
    // whenever a framework was seen and could not be enumerated, which
    // is the case that most needs saying. A user who never sees the gap
    // list has no way to learn which frameworks cgg missed, and a
    // partial list that reads as complete is worse than no list.
    if !opts.no_entry_nodes {
        let worth_printing = opts.framework_coverage
            || !framework_coverage.recognised.is_empty()
            || !framework_coverage.seen_no_rules.is_empty();
        if worth_printing {
            // `render` already ends with one newline, so a leading blank
            // line reproduces the previous `eprintln!(); eprint!(table)`.
            transcript.push(Emission::line(format!(
                "\n{}",
                framework_coverage.render(opts.framework_coverage)
            )));
        }
        if framework_coverage.nodes_minted > 0 || framework_coverage.root_marks_only > 0 {
            transcript.push(Emission::line(format!(
                "cgg: framework entries: {} node(s) minted, {} root-marked only \
                 — INFERRED, not observed\n",
                framework_coverage.nodes_minted, framework_coverage.root_marks_only
            )));
        }
    }

    // Actionable hint when --lang excluded files whose language IS
    // supported by a plugin. Listing each excluded language with its
    // count and the suggested `--lang` value tells the user exactly
    // what to add.
    if !lang_filter_counts.is_empty() {
        let mut pairs: Vec<_> = lang_filter_counts.into_iter().collect();
        pairs.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let user_langs = if opts.lang.is_empty() {
            String::new()
        } else {
            opts.lang.join(",")
        };
        for (lang, n) in pairs {
            let suggestion = if user_langs.is_empty() {
                format!("--lang {lang}")
            } else {
                format!("--lang {user_langs},{lang}")
            };
            // `always`, not `line`: verified against 0.5.0, this hint has
            // never been gated on `--quiet`.
            transcript.push(Emission::always(format!(
                "note: {n} file(s) detected as '{lang}' were excluded by --lang; \
                 pass `{suggestion}` to include them\n"
            )));
        }
    }

    Ok(RunOutcome {
        graph,
        transcript,
        events,
        metrics,
        framework_coverage,
        dead_code,
        externals: externals_report,
        dead_code_marked,
        dead_code_threshold: opts.dead_code_confidence,
        cross_file_edges: cross_file,
        since_seeds: since_seeds_found,
        jobs,
    })
}

/// Fold the graph to a coarser granularity, if this run asked for one.
///
/// A no-op — not even a render — unless `--rollup` or `--rollup-by` is
/// set, so the default graph and its cost are untouched.
///
/// Shared with `crate::replay`, which is why it takes a transcript and an
/// event list rather than returning diagnostics: both callers have to
/// interleave these into their own stream in their own order.
pub(crate) fn apply_rollup(
    graph: Graph,
    opts: &RunOptions,
    id_roots: &[stable_ids::IdRoot],
    transcript: &mut Vec<Emission>,
    events: &mut Vec<AuditEvent>,
) -> Result<Graph> {
    if opts.rollup.is_none() && opts.rollup_by.is_none() {
        return Ok(graph);
    }
    let _s = cgg_core::profile::span("post::rollup");

    let format = opts.rollup_format;
    // The scheme the artifact will actually be rendered with, not the
    // format's default: `--node-ids hash` makes a mermaid document about
    // a third larger, and a budget measured against the numbered form
    // would let the emitted one sail past it.
    let ids = cgg_format::NodeIds::resolve(opts.node_ids, format);
    // `--locations` enlarges mermaid, DOT and GraphML. JSON already
    // carries the call site, and its formatter ignores the flag, so
    // measuring a JSON budget with it on changes nothing.
    let locations = opts.locations;
    let render = move |g: &Graph| emit::graph_to_string_with(g, format, ids, locations);
    // A fresh allocator, not the pipeline's: `replay` has no pipeline and
    // must take the identical path, and group ids draw from their own
    // hash domain either way.
    let mut ids = StableIds::new();
    let before = (graph.callables.len() as u64, graph.edges.len() as u64);

    let fitted = rollup::fit(
        &graph,
        &render,
        opts.rollup,
        opts.rollup_by,
        &mut ids,
        id_roots,
    );

    if !fitted.level.is_rollup() {
        if let Some(budget) = opts.rollup {
            if fitted.over_budget {
                // The budget was needed and could not be met, and every
                // grouping cgg tried came out *larger* than doing nothing
                // — so the un-rolled graph is what got emitted. Saying
                // "not needed" here would be the exact opposite of true.
                transcript.push(Emission::always(format!(
                    "warning: --rollup {budget} could not be met. No grouping \
                     cgg has renders smaller than the un-rolled graph here, so \
                     the output is the full graph at about {} token(s) — OVER \
                     the budget. Narrow it with --filter or --exclude-*.\n",
                    fitted.chosen().tokens
                )));
            } else {
                // Under budget already. Say so — a caller who leaves
                // `--rollup` in a wrapper script wants to know whether it
                // engaged, and silence is ambiguous between "fit" and
                // "ignored".
                transcript.push(Emission::line(format!(
                    "cgg: --rollup {budget} not needed — the graph renders to \
                     about {} token(s)\n",
                    fitted.chosen().tokens
                )));
            }
        }
        return Ok(fitted.graph);
    }

    let chosen = fitted.chosen().clone();
    events.push(AuditEvent::RolledUp {
        level: chosen.level.as_str(),
        budget: opts.rollup,
        estimated_tokens: chosen.tokens,
        nodes_before: before.0,
        edges_before: before.1,
        nodes_after: chosen.nodes as u64,
        edges_after: chosen.edges as u64,
        attempts: fitted
            .attempts
            .iter()
            .map(|a| cgg_core::audit::RollupAttempt {
                level: a.level.as_str(),
                nodes: a.nodes as u64,
                edges: a.edges as u64,
                estimated_tokens: a.tokens,
            })
            .collect(),
        over_budget: fitted.over_budget,
        package_fallback_files: chosen.package_fallback_files as u64,
    });

    // `always`, not `line`. Every other advisory here is suppressible
    // because the artifact still says what it is; this one is the only
    // thing distinguishing a graph of your code from a graph of your
    // directory layout, and `-q` must not be able to hide that.
    transcript.push(Emission::always(format!(
        "cgg: ROLLED UP to `{}` — {} callable(s) -> {} group node(s), \
         {} edge(s) -> {} ({} est. tokens{})\n",
        chosen.level,
        before.0,
        chosen.nodes,
        before.1,
        chosen.edges,
        chosen.tokens,
        match opts.rollup {
            Some(b) => format!(", budget {b}"),
            None => String::new(),
        },
    )));
    if chosen.package_fallback_files > 0 {
        // The level named on the command line is not the shape of every
        // group: say which files were grouped by something else.
        transcript.push(Emission::always(format!(
            "note: --rollup `package`: {} file(s) have no package manifest \
             (Cargo.toml, package.json, go.mod, Package.swift, …) between \
             them and the analysis root, and are grouped by their top-level \
             directory instead\n",
            chosen.package_fallback_files
        )));
    }
    if fitted.over_budget {
        transcript.push(Emission::always(format!(
            "warning: --rollup {} could not be met. `{}` is the smallest \
             grouping cgg could produce and it still renders to about {} token(s); the \
             output is OVER the budget you asked for. Narrow it with --filter \
             or --exclude-* — no further rollup is available.\n",
            opts.rollup.unwrap_or(0),
            chosen.level,
            chosen.tokens,
        )));
    }

    Ok(fitted.graph)
}

/// What the dead-code pass produced.
///
/// No exit code here: `--fail-on-dead` is a CLI policy decision, so the
/// caller derives it from [`Self::marked`]. A library consumer that reads
/// this struct is not obliged to have an exit status at all.
#[derive(Debug)]
struct DeadCodeOutcome {
    /// The findings, every band.
    report: cgg_core::deadcode::DeadCodeReport,
    /// Findings at or above the confidence threshold, and therefore
    /// marked `unreferenced` on the graph. Distinct from
    /// `report.findings.len()`, which counts every band.
    marked: usize,
    /// `--write-roots` baseline, rendered. `Some` means the run's primary
    /// artifact is this config file rather than the graph, and that the
    /// graph was *not* annotated — the pre-split code exited before it
    /// could be.
    roots_baseline: Option<String>,
}

/// The import prefixes of every framework the run detected, as
/// `(language, prefix, framework id)`: each `detect` prefix of the
/// built-in rule behind a recognised or seen-without-rules coverage row.
/// The dead-code pass caps a finding carrying an annotation imported from
/// under one (`Evidence::UnrecognisedFrameworkAnnotation`).
fn framework_markers(
    coverage: &cgg_core::FrameworkCoverage,
) -> Vec<(String, String, String)> {
    let detected: HashSet<(&str, &str)> = coverage
        .recognised
        .iter()
        .map(|r| (r.id.as_str(), r.language.as_str()))
        .chain(
            coverage
                .seen_no_rules
                .iter()
                .map(|s| (s.id.as_str(), s.language.as_str())),
        )
        .collect();
    if detected.is_empty() {
        return Vec::new();
    }
    let mut out: Vec<(String, String, String)> = cgg_core::frameworks::rules::builtin()
        .into_iter()
        .filter(|r| detected.contains(&(r.id.as_str(), r.language.as_str())))
        .flat_map(|r| {
            r.detect
                .iter()
                .map(|p| (r.language.clone(), p.clone(), r.id.clone()))
                .collect::<Vec<_>>()
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Run the dead-code analysis and annotate the graph.
///
/// Pushes its diagnostics onto `notices` in the order the pre-split code
/// printed them: the `--ignore-attributes` note, then a
/// [`Notice::DeadCodeReport`] marker standing in for the detailed report,
/// then the summary line. Writes nothing.
fn dead_code_analysis(
    opts: &RunOptions,
    graph: &mut Graph,
    file_records: &[AuditFileRecord],
    all_facts: &[FileFacts],
    // `None` reports nothing; an empty list reports everything.
    filters: Option<&[String]>,
    cfg: &deadcode::config::DeadCodeConfigFile,
    cfg_path: Option<&std::path::Path>,
    framework_roots: &[(String, CallableId)],
    top_level: &[cgg_resolve::factories::TopLevelBinding],
    framework_markers: &[(String, String, String)],
    transcript: &mut Vec<Emission>,
) -> Result<DeadCodeOutcome> {
    // Aliased: `analyze` is this crate's own entry point, and an
    // unqualified shadow of it inside one function is a trap for the next
    // reader.
    use cgg_resolve::deadcode::{DeadCodeOptions, analyze as analyze_dead_code};

    let threshold: Confidence = opts.dead_code_confidence;
    let cfg_path = cfg_path.map(|p| p.to_path_buf());

    // Declared roots confer liveness, so they are resolved against the
    // graph before the analysis runs.
    let user_roots = resolve_user_roots(graph, cfg)?;

    // A suppression file rots silently unless someone says so.
    let matched: std::collections::HashSet<&String> =
        user_roots.iter().map(|(p, _)| p).collect();
    let mut stale: Vec<String> = cfg
        .roots
        .iter()
        .filter(|p| !matched.contains(p))
        .cloned()
        .collect();

    // What each plugin declares it can extract. This is the authority
    // for confidence capping — see caps::measure.
    let registry = PluginRegistry::with_v1_plugins();
    let language_signals: std::collections::BTreeMap<String, cgg_core::LanguageSignals> =
        registry
            .all()
            .iter()
            .map(|p| {
                let s = p.signals();
                (
                    p.id().to_string(),
                    cgg_core::LanguageSignals {
                        visibility: s.visibility,
                        attributes: s.attributes,
                        exports: s.exports,
                        test_defs: s.test_defs,
                        value_refs: s.value_refs,
                        dyn_uses: s.dyn_uses,
                        unreachable: s.unreachable,
                        impls: s.impls,
                    },
                )
            })
            .collect();

    // `dc_opts`, not `opts`: shadowing the parameter would redirect every
    // `opts.` read below to a struct without those fields.
    let dc_opts = DeadCodeOptions {
        user_roots,
        language_signals,
        include_tests: opts.include_tests,
        reference_edges: opts.reference_edges,
        dynamic_dispatch: opts.dynamic_dispatch,
        confidence_threshold: format!("{threshold:?}").to_lowercase(),
        roots_file: cfg_path.clone(),
        // Bucket-D entries mint no node (§8), so nothing in the graph
        // says the framework invokes them. Passing them here is what
        // stops `Encoder.forward` and every private helper it calls from
        // being reported — the cascade the design measured.
        framework_roots: framework_roots.to_vec(),
        top_level_calls: bound_top_level(top_level),
        framework_markers: framework_markers.to_vec(),
        ..Default::default()
    };

    let mut report = analyze_dead_code(graph, file_records, all_facts, &dc_opts);

    // Scope the *findings*, never the graph. Excluding a caller from the
    // graph would delete its outgoing edges and manufacture findings for
    // its callees — the failure mode of file-level exclusion in
    // name-matching tools.
    let allow_pats: Vec<String> = cfg.allow.iter().map(|a| a.name.clone()).collect();
    {
        let keep = query::compile_patterns(filters.unwrap_or_default())
            .map_err(|e| anyhow::anyhow!(e))?;
        let mut drop_pats = opts.ignore_names.clone();
        drop_pats.extend(allow_pats.iter().cloned());
        let drop = query::compile_patterns(&drop_pats).map_err(|e| anyhow::anyhow!(e))?;
        let attr_pats = query::compile_patterns(&opts.ignore_attributes)
            .map_err(|e| anyhow::anyhow!(e))?;

        let mut used_allow: std::collections::HashSet<usize> = Default::default();
        report.findings.retain(|f| {
            let included = filters.is_some()
                && (keep.is_empty() || keep.iter().any(|p| p.matches(&f.qualified_name)));
            let ignored = drop.iter().enumerate().any(|(i, p)| {
                let hit = p.matches(&f.qualified_name);
                if hit && i >= opts.ignore_names.len() {
                    used_allow.insert(i - opts.ignore_names.len());
                }
                hit
            });
            let attr_ignored = !attr_pats.is_empty()
                && graph.callables.get(&f.id).is_some_and(|c| {
                    c.attributes
                        .iter()
                        .any(|a| attr_pats.iter().any(|p| p.matches(a)))
                });
            included && !ignored && !attr_ignored
        });
        for (i, a) in cfg.allow.iter().enumerate() {
            if !used_allow.contains(&i) {
                stale.push(a.name.clone());
            }
        }
        report.summary.reported = report.findings.len() as u32;
        report.summary.stale_suppressions = stale;
    }

    if !opts.ignore_attributes.is_empty()
        && graph.callables.values().all(|c| c.attributes.is_empty())
    {
        // Naming the languages is the actionable half of this note, so
        // the list is read off the plugins rather than typed here. The
        // hardcoded version said "python, rust" long after seven more
        // plugins had learned to capture attributes.
        // `always`: verified against 0.5.0, this note has never been gated
        // on `--quiet`. It reports that a flag the user passed did nothing,
        // which is the one class of advisory worth keeping under `-q`.
        transcript.push(Emission::always(format!(
            "note: --ignore-attributes matched nothing — no callable in this run \
             carries attributes (attribute capture: {})\n",
            languages_capturing_attributes().join(", ")
        )));
    }

    if opts.write_roots {
        // A baseline is a config file, not a graph, so it takes the
        // primary sink and nothing else is emitted.
        //
        // This was `std::process::exit(0)`, which would have killed a
        // host interpreter mid-call. Returning the TOML preserves the old
        // side-effect set exactly — no graph, no report, no audit — since
        // the exit preceded all three. See `emit::all`.
        return Ok(DeadCodeOutcome {
            roots_baseline: Some(deadcode::config::render_baseline(&report)),
            report,
            marked: 0,
        });
    }

    // Annotate the graph: the finding rides on the node so mermaid,
    // dot, graphml and json all render it with no second output path.
    // Only findings at or above the threshold are marked — a mark in a
    // diagram travels without its evidence, so a low-confidence one
    // would mislead.
    let band = |c: Confidence| match c {
        Confidence::High => 0u8,
        Confidence::Medium => 1,
        Confidence::Low => 2,
    };
    let mut shown = 0usize;
    for f in &report.findings {
        if band(f.confidence) > band(threshold) {
            continue;
        }
        shown += 1;
        if let Some(node) = graph.callables.get_mut(&f.id) {
            node.unreferenced = Some(f.confidence);
        }
    }

    // The report is a document, not a diagnostic: `emit` decides where it
    // lands. Only its *position* is recorded — after the note above,
    // before the summary below, which is the order a terminal sees.
    transcript.push(Emission::DeadCodeReport);

    transcript.push(Emission::line(format!(
        "cgg: dead-code: {shown} callable(s) marked unreferenced at {} confidence, \
         {} withheld — BEST EFFORT, every finding is a hypothesis\n",
        format!("{threshold:?}").to_lowercase(),
        report.findings.len().saturating_sub(shown),
    )));

    Ok(DeadCodeOutcome {
        report,
        marked: shown,
        roots_baseline: None,
    })
}

/// Plugin ids that declare they capture attributes/decorators, sorted.
///
/// Measured from the registry, never listed by hand: this set has grown
/// from two plugins to nine, and every hand-maintained copy of it in the
/// tree was wrong by the time anyone checked.
fn languages_capturing_attributes() -> Vec<&'static str> {
    let registry = PluginRegistry::with_v1_plugins();
    let mut ids: Vec<&'static str> = registry
        .all()
        .iter()
        .filter(|p| p.signals().attributes)
        .map(|p| p.id())
        .collect();
    ids.sort_unstable();
    ids
}

/// Resolve the roots declared in `cgg-deadcode.toml` (`roots` patterns
/// and `root_attributes`) against the graph.
///
/// Shared by `--dead-code` and `--why-live` so the two can never
/// disagree about what a root is. They did: `--why-live` used to build
/// its options with `..Default::default()`, which left `user_roots`
/// empty, so a callable the report had just proven live through a
/// declared root came back "NOT REACHED — no path from any known root"
/// when you asked why. That is the one question whose whole purpose is
/// to agree with the report.
fn resolve_user_roots(
    graph: &Graph,
    cfg: &deadcode::config::DeadCodeConfigFile,
) -> Result<Vec<(String, cgg_core::ids::CallableId)>> {
    let mut v = Vec::new();
    for pat in &cfg.roots {
        for id in query::match_callables(graph, std::slice::from_ref(pat))
            .map_err(|e| anyhow::anyhow!(e))?
        {
            v.push((pat.clone(), id));
        }
    }
    // Attribute-declared roots.
    if !cfg.root_attributes.is_empty() {
        let pats = query::compile_patterns(&cfg.root_attributes)
            .map_err(|e| anyhow::anyhow!(e))?;
        for c in graph.callables.values() {
            if c.attributes
                .iter()
                .any(|a| pats.iter().any(|p| p.matches(a)))
            {
                v.push(("root_attributes".to_string(), c.id));
            }
        }
    }
    Ok(v)
}

/// Add the interface/trait dispatch fan-out `--dynamic-dispatch` asks for
/// (declaration → implementation, `Via::Dynamic`) to `graph`. Also run on
/// copies, for `--report-unreferenced` and a path query's "no path" note.
fn add_dispatch_fanout(graph: &mut Graph, all_facts: &[FileFacts], dead_mode: bool) {
    for e in cgg_resolve::dispatch::fanout(graph) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::dispatch::inheritance_fanout(graph, all_facts) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::deadcode::sibling_override_edges(graph, all_facts) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::verilog::override_fanout(graph, all_facts) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::go_iface::go_interface_fanout(graph, all_facts) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::py_values::protocol_fanout(graph, all_facts) {
        graph.add_edge(e);
    }
    for e in cgg_resolve::dispatch::kotlin_expect_actual(graph) {
        graph.add_edge(e);
    }
    if dead_mode {
        for e in cgg_resolve::go_iface::go_interface_site_edges(graph, all_facts) {
            graph.add_edge(e);
        }
    }
}

/// The line naming the crate directory to scan, when Rust files are named
/// `crate::…` because the `Cargo.toml` above the scanned root is not read
/// outside a repository (`cgg src` in an exported tree).
fn crate_not_read_note(
    tree_files: &cgg_lang::TreeFiles,
    all_facts: &[FileFacts],
) -> Option<String> {
    let mut seen: HashSet<&Path> = HashSet::new();
    let dirs: std::collections::BTreeSet<PathBuf> = all_facts
        .iter()
        .filter(|f| f.language == "rust")
        .filter(|f| f.path.parent().is_none_or(|d| seen.insert(d)))
        .filter_map(|f| tree_files.crate_not_read(&f.path))
        .collect();
    let first = cgg_walk::portable_path(dirs.first()?);
    let first = first.display();
    let others = match dirs.len() - 1 {
        0 => String::new(),
        n => format!(" (and {n} more like it)"),
    };
    Some(format!(
        "note: {first}/Cargo.toml is not read, as no git repository holds it, so \
         functions are named `crate::…`; scan {first}{others} for the crate's name\n"
    ))
}

/// `records` without the values named outside every callable
/// (`value-ref-no-enclosing`) whose name no callable of the run has. The
/// others stay: dead code keeps the callables they may name alive.
fn without_plain_values(
    graph: &Graph,
    mut records: Vec<cgg_core::AuditUnresolvedCall>,
) -> Vec<cgg_core::AuditUnresolvedCall> {
    let is_value = |u: &cgg_core::AuditUnresolvedCall| {
        matches!(u.reason, cgg_core::UnresolvedReason::ValueRefNoEnclosing)
    };
    if !records.iter().any(is_value) {
        return records;
    }
    // Any language, any case: a language that ignores case, or links to
    // another's functions, may still mean the callable.
    let names: HashSet<String> = graph
        .callables
        .values()
        .map(|c| c.simple_name.to_lowercase())
        .collect();
    records.retain(|u| !is_value(u) || names.contains(&u.name.to_lowercase()));
    records
}

/// The calls outside every callable that a resolver bound, by file, site and
/// name.
struct ModuleLevelBindings(HashSet<(FileId, u32, String)>);

impl ModuleLevelBindings {
    /// Whether `u` records one of them. A value named at module level is no
    /// call.
    fn contains(&self, u: &cgg_core::AuditUnresolvedCall) -> bool {
        u.src.is_none()
            && !matches!(u.reason, cgg_core::UnresolvedReason::ValueRefNoEnclosing)
            && !self.0.is_empty()
            && self
                .0
                .contains(&(u.file, u.site_byte, u.name.to_ascii_lowercase()))
    }
}

fn module_level_bindings(
    graph: &Graph,
    top_level: &[cgg_resolve::factories::TopLevelBinding],
) -> ModuleLevelBindings {
    ModuleLevelBindings(
        top_level
            .iter()
            .filter(|b| {
                b.bound && b.targets.iter().any(|t| graph.callables.contains_key(t))
            })
            // One case for all: a language that ignores it links by the
            // lower-case name and records the written one.
            .map(|b| (b.file, b.site_byte, b.name.to_ascii_lowercase()))
            .collect(),
    )
}

/// The top-level calls a resolver narrowed to their targets (see
/// [`cgg_resolve::factories::TopLevelBinding::bound`]).
fn bound_top_level(
    top_level: &[cgg_resolve::factories::TopLevelBinding],
) -> Vec<cgg_resolve::factories::TopLevelBinding> {
    top_level.iter().filter(|b| b.bound).cloned().collect()
}

/// `--why-live`: the shortest path from a root proving a callable is
/// live. A query, not a graph, so its answer replaces the output.
fn why_live_proofs(
    opts: &RunOptions,
    graph: &Graph,
    all_facts: &[FileFacts],
    cfg: &deadcode::config::DeadCodeConfigFile,
    framework_roots: &[(String, CallableId)],
    top_level: &[cgg_resolve::factories::TopLevelBinding],
    transcript: &mut Vec<Emission>,
) -> Result<Vec<cgg_core::deadcode::LivenessProof>> {
    use cgg_resolve::deadcode::{DeadCodeOptions, why_live};
    // The same roots `--dead-code` uses. Without them `--why-live` said
    // "NOT REACHED" for exactly the callables the report considers live,
    // which defeats the point of asking the question in the opposite
    // direction.
    //
    // `dc_opts`, not `opts`: see `dead_code_analysis`.
    let dc_opts = DeadCodeOptions {
        user_roots: resolve_user_roots(graph, cfg)?,
        include_tests: opts.include_tests,
        reference_edges: opts.reference_edges,
        dynamic_dispatch: opts.dynamic_dispatch,
        framework_roots: framework_roots.to_vec(),
        top_level_calls: bound_top_level(top_level),
        ..Default::default()
    };
    let targets =
        query::match_callables(graph, &opts.why_live).map_err(|e| anyhow::anyhow!(e))?;
    if targets.is_empty() {
        // `always`: verified against 0.5.0. `--why-live` produces no other
        // output when nothing matched, so gating this on `-q` would make the
        // run print nothing at all and exit 0.
        transcript.push(Emission::always("cgg: --why-live matched no callables\n"));
    }
    Ok(why_live(graph, all_facts, &dc_opts, &targets))
}

/// Walk the graph's files, intersect each file's callable spans against
/// the diff ranges, and return (matched qualified names,
/// changed-but-unmatched file paths). Both vectors are sorted &
/// deduped for stable audit output and idempotent runs.
fn since_seeds(
    graph: &Graph,
    ranges: &since::ChangedRanges,
) -> (Vec<String>, Vec<PathBuf>) {
    use std::collections::BTreeSet;

    // Index callables by file for O(F + C) instead of O(F·C).
    let mut by_file: HashMap<FileId, Vec<&CallableNode>> = HashMap::new();
    for c in graph.callables.values() {
        by_file.entry(c.file).or_default().push(c);
    }

    // Build a path → FileId lookup. Try canonicalised first, fall back
    // to the raw stored path so non-existent / sandboxed paths still
    // match on string equality.
    let mut path_to_file: HashMap<PathBuf, FileId> = HashMap::new();
    for f in graph.files.values() {
        let key = f.path.canonicalize().unwrap_or_else(|_| f.path.clone());
        path_to_file.insert(key, f.id);
    }

    let mut seeds: BTreeSet<String> = BTreeSet::new();
    let mut unmatched: BTreeSet<PathBuf> = BTreeSet::new();

    for (path, hunks) in ranges {
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        let Some(&fid) = path_to_file.get(&key) else {
            // Not a file cgg analyzed (could be a doc, a binary, an
            // ignored path, or a non-source language).
            unmatched.insert(path.clone());
            continue;
        };
        let Some(callables) = by_file.get(&fid) else {
            unmatched.insert(path.clone());
            continue;
        };
        let before = seeds.len();
        for c in callables {
            if since::overlaps_any(c.start_line, c.end_line, hunks) {
                seeds.insert(c.qualified_name.clone());
            }
        }
        if seeds.len() == before {
            // File was analyzed but no callable's body overlapped the
            // hunks — pure-comment edits, whitespace, deleted bodies,
            // or hunks landing in module-level prelude.
            unmatched.insert(path.clone());
        }
    }

    (seeds.into_iter().collect(), unmatched.into_iter().collect())
}

fn count_lines(bytes: &[u8]) -> u32 {
    let mut n = bytes.iter().filter(|&&b| b == b'\n').count() as u32;
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        n += 1;
    }
    n
}

/// The deployment templates (SAM, CloudFormation, `serverless.yml`)
/// among the walked files, in walk order, with the Lambda handlers each
/// names. A file is read only when its name or extension could be one,
/// and then only its first 8 KiB until that head names a Lambda function.
/// The tree's wrangler configs, and each worker's default-export class
/// by worker name (read from its `main` module).
fn wrangler_configs(
    candidates: &[cgg_walk::FileCandidate],
) -> (
    Vec<cgg_lang::bridges::workers::WranglerConfig>,
    std::collections::BTreeMap<String, String>,
) {
    use cgg_lang::bridges::workers;
    let mut configs = Vec::new();
    for cand in candidates {
        let Some(name) = cand.path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !workers::is_config(name) {
            continue;
        }
        let Ok(bytes) = read_file(&cand.path) else {
            continue;
        };
        let dir = cand
            .path
            .parent()
            .map(|d| d.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        if let Some(c) =
            workers::read_config(&dir, name, &String::from_utf8_lossy(&bytes))
        {
            configs.push(c);
        }
    }
    let mut defaults = std::collections::BTreeMap::new();
    for c in &configs {
        if c.name.is_empty() || c.main.is_empty() {
            continue;
        }
        let main = std::path::Path::new(&c.dir).join(c.main.trim_start_matches("./"));
        if let Ok(bytes) = read_file(&main)
            && let Some(class) =
                workers::default_export_class(&String::from_utf8_lossy(&bytes))
        {
            defaults.insert(c.name.clone(), class);
        }
    }
    (configs, defaults)
}

fn deploy_templates(
    candidates: &[cgg_walk::FileCandidate],
) -> Vec<cgg_resolve::frameworks::deploy::DeployTemplate> {
    use std::io::Read;
    let _s = cgg_core::profile::span("frameworks::deploy-templates");
    candidates
        .par_iter()
        .filter_map(|cand| {
            let path = &cand.path;
            let name = path.file_name()?.to_str()?;
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !name.starts_with("serverless.")
                && !matches!(ext, "yml" | "yaml" | "json" | "template")
            {
                return None;
            }
            let mut head = Vec::new();
            std::fs::File::open(path)
                .ok()?
                .take(64 << 10)
                .read_to_end(&mut head)
                .ok()?;
            let ssm = ext != "template" && cgg_lang::ssm::may_be_document(&head);
            head.truncate(8 << 10);
            if !ssm && !cgg_lang::deploy::is_candidate(path, &head) {
                return None;
            }
            let bytes = read_file(path).ok()?;
            let mut handlers = cgg_lang::deploy::read(path, &bytes);
            if ssm {
                handlers.extend(cgg_lang::ssm::handlers(&bytes));
            }
            (!handlers.is_empty()).then(|| {
                cgg_resolve::frameworks::deploy::DeployTemplate {
                    path: path.to_string_lossy().replace('\\', "/"),
                    handlers,
                }
            })
        })
        .collect()
}

/// Serverless CLI plugin manifests among the walked files
/// (`cgg_lang::serverless_plugins`): `Plugins.json` and `serverless.yml`.
fn serverless_plugin_manifests(
    candidates: &[cgg_walk::FileCandidate],
) -> Vec<cgg_resolve::frameworks::serverless_plugins::Manifest> {
    let _s = cgg_core::profile::span("frameworks::serverless-plugin-manifests");
    candidates
        .iter()
        .filter_map(|cand| {
            let path = cand.path.to_string_lossy().replace('\\', "/");
            if !cgg_lang::serverless_plugins::is_manifest(&path) {
                return None;
            }
            let bytes = read_file(&cand.path).ok()?;
            let modules = cgg_lang::serverless_plugins::manifest_modules(&path, &bytes);
            (!modules.is_empty()).then_some(
                cgg_resolve::frameworks::serverless_plugins::Manifest { path, modules },
            )
        })
        .collect()
}

/// The languages that call each other's definitions by plain name and so
/// share "known" names for external classification: JS/TS, the C family
/// with assembly, the JVM languages, .NET and Python with Kivy. Every other language is
/// its own family.
fn known_family(lang: &str) -> String {
    match lang {
        "javascript" | "typescript" => "js",
        // Assembly is glued to C: its calls and `.word` tables name C
        // functions directly.
        "c" | "cpp" | "objc" | "asm" => "c",
        "java" | "kotlin" | "scala" | "groovy" => "jvm",
        "csharp" | "fsharp" => "dotnet",
        "python" | "kivy" => "python",
        other => other,
    }
    .to_string()
}

/// [`build_known_names`] over a subset of the files.
fn build_known_names_of(facts: &[&FileFacts]) -> std::collections::HashSet<String> {
    let mut names = std::collections::HashSet::new();
    for f in facts {
        names.extend(build_known_names(std::slice::from_ref(*f)));
    }
    names
}

/// The walked HTML files holding AngularJS bindings, in walk order.
fn angular_templates(
    candidates: &[cgg_walk::FileCandidate],
    id_roots: &[stable_ids::IdRoot],
) -> Vec<cgg_lang::angularjs::Template> {
    let _s = cgg_core::profile::span("frameworks::angular-templates");
    candidates
        .par_iter()
        .filter(|c| {
            matches!(
                c.path.extension().and_then(|e| e.to_str()),
                Some("html" | "htm" | "pug" | "jade")
            )
        })
        .filter_map(|cand| {
            let bytes = read_file(&cand.path).ok()?;
            if !cgg_lang::angularjs::is_template_candidate(&bytes) {
                return None;
            }
            // Matched against `templateUrl`s by suffix: inside the tree, so
            // a directory the tree sits in never completes a URL and the
            // root's own name does under every spelling.
            let mut t = cgg_lang::angularjs::read_template(
                &stable_ids::tree_path(&cand.path, id_roots),
                &bytes,
            )?;
            t.label = stable_ids::id_path(&cand.path, id_roots);
            Some(t)
        })
        .collect()
}

/// The Visualforce pages and Aura bundles among the walked files, in walk
/// order; an Aura bundle carries its JavaScript's `c.method` sites.
/// Bundles are recognised by their directories below the root (`lwc/<c>/`).
fn salesforce_markup(
    candidates: &[cgg_walk::FileCandidate],
    id_roots: &[stable_ids::IdRoot],
) -> Vec<cgg_resolve::frameworks::salesforce::MarkupDoc> {
    let _s = cgg_core::profile::span("frameworks::salesforce-markup");
    let markup: Vec<&cgg_walk::FileCandidate> = candidates
        .par_iter()
        .filter(|c| {
            cgg_lang::salesforce::is_markup(&stable_ids::root_relative(&c.path, id_roots))
        })
        .collect();
    if markup.is_empty() {
        return Vec::new();
    }
    // The templates and scripts of each bundle: the walked files beside
    // its main module, by directory, sorted. The directory itself is never
    // listed, so an ignored file or a symlink is not read.
    let mut bundles: HashMap<&Path, Vec<&Path>> = markup
        .iter()
        .filter_map(|c| Some((c.path.parent()?, Vec::new())))
        .collect();
    for c in candidates {
        if c.path.extension().is_some_and(|e| e == "html" || e == "js")
            && let Some(files) = c.path.parent().and_then(|d| bundles.get_mut(d))
        {
            files.push(&c.path);
        }
    }
    for files in bundles.values_mut() {
        files.sort_unstable();
        files.dedup();
    }
    let beside = |path: &Path, ext: &str| -> Vec<&Path> {
        path.parent()
            .and_then(|d| bundles.get(d))
            .into_iter()
            .flatten()
            .copied()
            .filter(|p| p.extension().is_some_and(|e| e == ext))
            .collect()
    };
    markup
        .par_iter()
        .filter_map(|cand| {
            let bytes = read_file(&cand.path).ok()?;
            if cgg_lang::salesforce::is_lwc_module(&stable_ids::root_relative(
                &cand.path, id_roots,
            )) {
                // The bundle's templates sit beside its main module.
                let templates: Vec<Vec<u8>> = beside(&cand.path, "html")
                    .into_iter()
                    .filter_map(|p| read_file(p).ok())
                    .collect();
                return Some(cgg_resolve::frameworks::salesforce::MarkupDoc {
                    path: cand.path.to_string_lossy().replace('\\', "/"),
                    markup: cgg_lang::salesforce::read_lwc(&bytes, &templates),
                });
            }
            let mut markup = cgg_lang::salesforce::read(&cand.path, &bytes)?;
            if markup.kind == "aura" {
                for p in beside(&cand.path, "js") {
                    if let Ok(src) = read_file(p) {
                        for (byte, m) in cgg_lang::salesforce::aura_apex_calls(&src) {
                            markup.apex_calls.push((p.to_path_buf(), byte, m));
                        }
                    }
                }
            }
            Some(cgg_resolve::frameworks::salesforce::MarkupDoc {
                path: cand.path.to_string_lossy().replace('\\', "/"),
                markup,
            })
        })
        .collect()
}

/// Every walked tag library descriptor (`.tld`) and `web.xml` `<taglib>`
/// mapping.
fn tag_libraries(
    candidates: &[cgg_walk::FileCandidate],
    id_roots: &[stable_ids::IdRoot],
) -> cgg_lang::jsp::TagLibraries {
    let mut out = cgg_lang::jsp::TagLibraries::default();
    for c in candidates {
        let is_tld = c.path.extension().is_some_and(|e| e == "tld");
        let is_web_xml = c.path.file_name().is_some_and(|n| n == "web.xml");
        if !is_tld && !is_web_xml {
            continue;
        }
        let Ok(bytes) = read_file(&c.path) else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        if is_tld {
            // Matched against taglib locations by suffix: inside the tree,
            // as the AngularJS templates above.
            out.libs.push((
                stable_ids::tree_path(&c.path, id_roots),
                cgg_lang::jsp::read_tld(&text),
            ));
        } else {
            out.locations.extend(cgg_lang::jsp::web_xml_taglibs(&text));
        }
    }
    out
}

/// The project-wide `using`s of the walked C# sources and project files,
/// `None` when the walk holds no C# source.
fn cs_project_usings(
    candidates: &[cgg_walk::FileCandidate],
    tree_files: &cgg_lang::TreeFiles,
) -> Option<cgg_lang::cs_project::ProjectUsings> {
    use cgg_lang::cs_project as cs;
    let _s = cgg_core::profile::span("parse::cs-project-usings");
    let sources: Vec<&std::path::Path> = candidates
        .iter()
        .map(|c| c.path.as_path())
        .filter(|p| cs::is_source(p))
        .collect();
    if sources.is_empty() {
        return None;
    }
    let globals: Vec<(&std::path::Path, Vec<cs::Using>)> = sources
        .par_iter()
        .map(|p| (*p, cs::global_usings_of(p)))
        .filter(|(_, u)| !u.is_empty())
        .collect();
    Some(cs::ProjectUsings::build(
        candidates.iter().map(|c| c.path.as_path()),
        &globals,
        tree_files,
    ))
}

/// Every walked `lombok.config`, parsed, by its directory.
fn lombok_configs(
    candidates: &[cgg_walk::FileCandidate],
) -> HashMap<PathBuf, cgg_lang::lombok::ConfigFile> {
    candidates
        .iter()
        .filter(|c| c.path.file_name().is_some_and(|n| n == "lombok.config"))
        .filter_map(|c| {
            let bytes = read_file(&c.path).ok()?;
            Some((
                c.path.parent()?.to_path_buf(),
                cgg_lang::lombok::parse(&String::from_utf8_lossy(&bytes)),
            ))
        })
        .collect()
}

/// The `lombok.config` settings in force for `path`: every config from its
/// directory up, stopping after one that sets `config.stopBubbling`.
fn lombok_for(
    files: &HashMap<PathBuf, cgg_lang::lombok::ConfigFile>,
    path: &std::path::Path,
) -> cgg_lang::lombok::LombokConfig {
    let mut chain: Vec<&cgg_lang::lombok::ConfigFile> = Vec::new();
    let mut dir = path.parent();
    while let Some(d) = dir {
        if let Some(f) = files.get(d) {
            chain.push(f);
            if f.stop_bubbling {
                break;
            }
        }
        dir = d.parent();
    }
    chain.reverse();
    cgg_lang::lombok::resolve(&chain)
}

/// The Spring dispatch configuration of the walked XML and properties
/// files, merged in walk order. A file is read whole only when its first
/// 8 KiB mention Spring or a `web-app`.
fn spring_config(
    candidates: &[cgg_walk::FileCandidate],
) -> cgg_lang::spring::SpringConfig {
    use std::io::Read;
    let _s = cgg_core::profile::span("frameworks::spring-config");
    let parts: Vec<cgg_lang::spring::SpringConfig> = candidates
        .par_iter()
        .filter(|c| cgg_lang::spring::is_candidate(&c.path))
        .filter_map(|cand| {
            let mut head = vec![0u8; 8 << 10];
            let n = std::fs::File::open(&cand.path).ok()?.read(&mut head).ok()?;
            let head = String::from_utf8_lossy(&head[..n]);
            if !(head.contains("springframework")
                || head.contains("<web-app")
                || head.contains("spring.mvc."))
            {
                return None;
            }
            let bytes = read_file(&cand.path).ok()?;
            let cfg = cgg_lang::spring::read(&cand.path, &bytes);
            (!cfg.is_empty()).then_some(cfg)
        })
        .collect();
    let mut cfg = cgg_lang::spring::SpringConfig::default();
    for p in parts {
        cfg.merge(p);
    }
    cfg
}

fn read_file(path: &std::path::Path) -> Result<Vec<u8>> {
    let mut f =
        File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut v = Vec::new();
    f.read_to_end(&mut v)
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(v)
}

fn variant_to_kind(v: DefVariant) -> CallableKind {
    v.to_callable_kind()
}

/// A synthetic `FileRecord` standing in for the external / stdlib
/// "module" that exit nodes belong to.
fn sentinel_file(id: FileId, path: &str, lang: &str) -> GraphFileRecord {
    GraphFileRecord {
        id,
        path: PathBuf::from(path),
        language: lang.to_string(),
        detected_via: "synthesized".to_string(),
        blake3: "0".repeat(64),
        size_bytes: 0,
        lines: 0,
        parse_ms: 0.0,
        parse_status: cgg_core::SENTINEL_PARSE_STATUS.to_string(),
        test_role: None,
        ..Default::default()
    }
}

/// Synthesize deduplicated leaf "exit nodes" for calls into external /
/// stdlib code (`--include-external` / `--include-stdlib`). One node per
/// `(language, receiver, name)` symbol; every call site becomes a Low /
/// `Via::External|Stdlib` edge onto it, so the formatters' parallel-edge
/// collapse surfaces the call multiplicity. Nodes are minted in
/// first-encounter order over the already-deterministic file walk, so
/// ids are stable across runs. Consumes the *post-reconciliation*
/// per-file buckets, so resolved calls are not surfaced.
fn synthesize_exit_nodes(
    graph: &mut Graph,
    file_records: &[AuditFileRecord],
    stable_ids: &mut StableIds,
    include_external: bool,
    include_stdlib: bool,
) {
    use cgg_core::external::{leaf_name, leaf_receiver};
    let resolver = ResolverId::new("exit-node");
    // (language, receiver, name, is_external) -> exit node id.
    let mut node_ids: HashMap<(String, String, String, bool), CallableId> =
        HashMap::new();
    let mut external_file: Option<FileId> = None;
    let mut stdlib_file: Option<FileId> = None;
    let mut edges: Vec<CallEdge> = Vec::new();

    for rec in file_records {
        let lang = graph
            .files
            .get(&rec.file)
            .map(|f| f.language.clone())
            .unwrap_or_default();
        for is_external in [true, false] {
            let calls = if is_external {
                if !include_external {
                    continue;
                }
                &rec.external_calls
            } else {
                if !include_stdlib {
                    continue;
                }
                &rec.stdlib_calls
            };
            let (kind_label, via) = if is_external {
                ("external", Via::External)
            } else {
                ("stdlib", Via::Stdlib)
            };
            for call in calls {
                // An exit node needs a caller to point from.
                let Some(src) = call.src else { continue };
                // The receiver as a path, its argument lists elided: a
                // leaf names the library symbol, never the expression a
                // call site wrote (`File::open(path)::with_context` is
                // `File::open(…)::with_context`).
                let receiver = leaf_receiver(&call.receiver_hint);
                let name = leaf_name(&call.name);
                let key = (lang.clone(), receiver.clone(), name.clone(), is_external);
                let node_id = if let Some(&id) = node_ids.get(&key) {
                    id
                } else {
                    let sentinel_path = if is_external {
                        "<external>"
                    } else {
                        "<stdlib>"
                    };
                    let file_id = if is_external {
                        *external_file.get_or_insert_with(|| {
                            let fid = stable_ids.file(sentinel_path);
                            graph.add_file(sentinel_file(fid, "<external>", "external"))
                        })
                    } else {
                        *stdlib_file.get_or_insert_with(|| {
                            let fid = stable_ids.file(sentinel_path);
                            graph.add_file(sentinel_file(fid, "<stdlib>", "stdlib"))
                        })
                    };
                    let qn = if receiver.is_empty() {
                        format!("<{kind_label}>::{name}")
                    } else {
                        format!("<{kind_label}>::{receiver}::{name}")
                    };
                    // Synthetic: `node_ids` already dedupes these by key, so no
                    // two reach here with the same qualified name and a
                    // constant byte offset is unambiguous.
                    let id = stable_ids.callable(&lang, sentinel_path, None, &qn, "");
                    graph.add_callable(CallableNode {
                        id,
                        qualified_name: qn,
                        simple_name: name.clone(),
                        kind: CallableKind::Function,
                        language: lang.clone(),
                        file: file_id,
                        start_line: 0,
                        end_line: 0,
                        start_byte: 0,
                        end_byte: 0,
                        signature_hint: String::new(),
                        visibility: String::new(),
                        attributes: vec![kind_label.to_string()],
                        synthetic: true,
                        trait_impl_target: None,
                        ..Default::default()
                    });
                    node_ids.insert(key, id);
                    id
                };
                edges.push(CallEdge {
                    src,
                    dst: node_id,
                    site_line: call.site_line,
                    site_byte: call.site_byte,
                    confidence: Confidence::Low,
                    via: via.clone(),
                    resolver: resolver.clone(),
                    weight: 1,
                    uncertain: None,
                    removed: false,
                });
            }
        }
    }
    for e in edges {
        graph.add_edge(e);
    }
}

/// `--externals`: mint one leaf per `(kind, library, symbol)` and hang
/// every shown site on it. Nothing of the run's graph is removed.
///
/// Sites outside any callable (a script's top level) hang off one
/// synthetic `<toplevel>::<path>` node per file, kept in that file so
/// rollup by file or directory still places it. Leaves live in one
/// sentinel file per kind; their qualified name is
/// `<kind>::<library>::<symbol>`, which is what rollup groups by.
fn add_external_leaves(
    graph: &mut Graph,
    leaves: &[cgg_resolve::externals::LeafSite],
    stable_ids: &mut StableIds,
    id_roots: &[stable_ids::IdRoot],
) {
    use cgg_core::ExternalKind;
    let resolver = ResolverId::new("externals");
    let mut sentinels: HashMap<ExternalKind, FileId> = HashMap::new();
    let mut leaf_ids: HashMap<(ExternalKind, String, String), CallableId> =
        HashMap::new();
    let mut toplevel: HashMap<FileId, CallableId> = HashMap::new();
    let mut edges: Vec<CallEdge> = Vec::new();
    for leaf in leaves {
        let (lang, path) = graph
            .files
            .get(&leaf.file)
            .map(|f| (f.language.clone(), f.path.display().to_string()))
            .unwrap_or_default();
        let src = match leaf.caller {
            Some(id) if graph.callables.contains_key(&id) => id,
            _ => *toplevel.entry(leaf.file).or_insert_with(|| {
                let qn = format!("<toplevel>::{path}");
                // The id from the path inside the tree, as every file's:
                // the displayed path carries the root as typed.
                let rel = graph
                    .files
                    .get(&leaf.file)
                    .map(|f| stable_ids::id_path(&f.path, id_roots))
                    .unwrap_or_default();
                let id = stable_ids.callable(
                    &lang,
                    &rel,
                    None,
                    &format!("<toplevel>::{rel}"),
                    "",
                );
                graph.add_callable(CallableNode {
                    id,
                    qualified_name: qn,
                    simple_name: "<toplevel>".to_string(),
                    kind: CallableKind::Function,
                    language: lang.clone(),
                    file: leaf.file,
                    attributes: vec![cgg_core::TOPLEVEL_ATTR.to_string()],
                    synthetic: true,
                    ..Default::default()
                });
                id
            }),
        };
        let key = (leaf.kind, leaf.library.clone(), leaf.symbol.clone());
        let dst = if let Some(&id) = leaf_ids.get(&key) {
            id
        } else {
            let sentinel = leaf.kind.sentinel();
            let fid = *sentinels.entry(leaf.kind).or_insert_with(|| {
                let fid = stable_ids.file(sentinel);
                graph.add_file(sentinel_file(fid, sentinel, leaf.kind.slug()))
            });
            let qn = if leaf.symbol.is_empty() {
                format!("{sentinel}::{}", leaf.library)
            } else {
                format!("{sentinel}::{}::{}", leaf.library, leaf.symbol)
            };
            let id = stable_ids.callable(&lang, sentinel, None, &qn, "");
            graph.add_callable(CallableNode {
                id,
                qualified_name: qn,
                simple_name: if leaf.symbol.is_empty() {
                    leaf.library.clone()
                } else {
                    leaf.symbol.clone()
                },
                kind: CallableKind::Function,
                language: lang.clone(),
                file: fid,
                attributes: vec![
                    "external".to_string(),
                    format!("ext-kind:{}", leaf.kind.slug()),
                    format!("library:{}", leaf.library),
                ],
                synthetic: true,
                ..Default::default()
            });
            leaf_ids.insert(key, id);
            id
        };
        edges.push(CallEdge {
            src,
            dst,
            site_line: leaf.line,
            site_byte: leaf.byte,
            confidence: leaf.confidence,
            via: if leaf.kind == ExternalKind::Stdlib {
                Via::Stdlib
            } else {
                Via::External
            },
            resolver: resolver.clone(),
            weight: 1,
            uncertain: None,
            removed: false,
        });
    }
    for e in edges {
        graph.add_edge(e);
    }
}

/// How many calls deep a factory returning another's call is followed
/// (`HandleX()` returning `actionHandlerFactory(…)`).
const FACTORY_DELEGATE_DEPTH: u8 = 3;

/// The handler factories' targets whose bodies return a function
/// written inside them (`cgg_lang::factories`), or the call of an
/// in-tree function that does, read off a fresh parse of each target's
/// file; each mapped to the callables the route runs (the factory, then
/// any nested callable it returns by name). Only files whose bytes are
/// what was extracted are read: a template or notebook was rewritten
/// before extraction, and its spans name the rewrite (none registers
/// handlers anyway).
fn factories_returning_functions(
    graph: &Graph,
    pool: &ParserPool<'_>,
    bound: &[cgg_resolve::factories::BoundFactory],
) -> HashMap<CallableId, Vec<CallableId>> {
    use cgg_lang::factories::Served;
    let mut read: HashMap<CallableId, Option<Vec<Served>>> = HashMap::new();
    // A returned call: the one in-tree function it binds to, if any.
    let mut delegates: HashMap<(CallableId, u32), Option<CallableId>> = HashMap::new();
    let mut pending: Vec<CallableId> = Vec::new();
    let mut queued: HashSet<CallableId> = HashSet::new();
    for b in bound {
        if queued.insert(b.target) {
            pending.push(b.target);
        }
    }
    for _ in 0..=FACTORY_DELEGATE_DEPTH {
        if pending.is_empty() {
            break;
        }
        {
            let _s = cgg_core::profile::span("factories::read-bodies");
            read_factory_bodies(graph, pool, &pending, &mut read);
        }
        let _s = cgg_core::profile::span("factories::delegates");
        // The calls those bodies return, bound as the resolvers bound
        // them: one direct `high` edge from the factory at the call to a
        // callable of the name written, or the one a bare call reaches.
        let mut wanted: HashMap<CallableId, Vec<(String, u32, u32, bool)>> =
            HashMap::new();
        for id in &pending {
            for s in read.get(id).into_iter().flatten().flatten() {
                if let Served::Delegate {
                    name,
                    start,
                    end,
                    bare,
                } = s
                {
                    wanted.entry(*id).or_default().push((
                        name.clone(),
                        *start,
                        *end,
                        *bare,
                    ));
                }
            }
        }
        // Per returned call: each bound edge's site, callee and whether
        // it is `high`.
        type Hits = Vec<(u32, CallableId, bool)>;
        let mut found: HashMap<(CallableId, u32), Hits> = HashMap::new();
        if !wanted.is_empty() {
            for e in &graph.edges {
                let Some(calls) = wanted.get(&e.src) else {
                    continue;
                };
                if !matches!(e.via, cgg_core::graph::Via::Direct) {
                    continue;
                }
                let Some(dst) = graph.callables.get(&e.dst) else {
                    continue;
                };
                for (name, start, end, bare) in calls {
                    // `const make = require('./x')` calls what `x`
                    // exports, whatever its own name.
                    let named =
                        dst.simple_name == *name || *bare && e.site_byte == *start;
                    if named && (*start..*end).contains(&e.site_byte) {
                        found.entry((e.src, *start)).or_default().push((
                            e.site_byte,
                            e.dst,
                            e.confidence == cgg_core::graph::Confidence::High,
                        ));
                    }
                }
            }
        }
        let mut next: Vec<CallableId> = Vec::new();
        let mut next_set: HashSet<CallableId> = HashSet::new();
        for (id, calls) in &wanted {
            for (_, start, ..) in calls {
                let hits = found.get(&(*id, *start)).map(Vec::as_slice).unwrap_or(&[]);
                // The call's own site: the first byte any hit sits at.
                let first = hits.iter().map(|h| h.0).min();
                let mut at: Vec<(CallableId, bool)> = hits
                    .iter()
                    .filter(|h| Some(h.0) == first)
                    .map(|h| (h.1, h.2))
                    .collect();
                at.sort();
                at.dedup();
                let target = match at.as_slice() {
                    [(t, true)]
                        if !graph.callables.get(t).is_some_and(|n| n.synthetic) =>
                    {
                        Some(*t)
                    }
                    _ => None,
                };
                if let Some(t) = target
                    && !read.contains_key(&t)
                    && next_set.insert(t)
                {
                    next.push(t);
                }
                delegates.insert((*id, *start), target);
            }
        }
        pending = next;
    }
    // The callables of the files read, for a function returned by name.
    let files: HashSet<FileId> = read
        .keys()
        .filter_map(|id| graph.callables.get(id).map(|n| n.file))
        .collect();
    let mut in_file: HashMap<FileId, Vec<&CallableNode>> = HashMap::new();
    for node in graph.callables.values() {
        if files.contains(&node.file) && !node.synthetic {
            in_file.entry(node.file).or_default().push(node);
        }
    }
    // A method of the factory's own receiver returned as a value: the
    // one method of that name its owner declares beside it.
    let mut members: HashMap<(CallableId, String), CallableId> = HashMap::new();
    let wanted_members: HashSet<&str> = read
        .values()
        .flatten()
        .flatten()
        .filter_map(|s| match s {
            Served::OwnMember(name) => Some(name.as_str()),
            _ => None,
        })
        .collect();
    if !wanted_members.is_empty() {
        let mut by_name: HashMap<&str, Vec<&CallableNode>> = HashMap::new();
        for node in graph.callables.values() {
            if !node.synthetic && wanted_members.contains(node.simple_name.as_str()) {
                by_name
                    .entry(node.simple_name.as_str())
                    .or_default()
                    .push(node);
            }
        }
        for (id, served) in &read {
            let Some(factory) = graph.callables.get(id) else {
                continue;
            };
            for s in served.iter().flatten() {
                if let Served::OwnMember(name) = s
                    && let Some(t) =
                        own_member(graph, factory, by_name.get(name.as_str()))
                {
                    members.insert((*id, name.clone()), t);
                }
            }
        }
    }
    let mut out = HashMap::new();
    for b in bound {
        if out.contains_key(&b.target)
            || !factory_returns_function(
                b.target,
                &read,
                &delegates,
                &members,
                &mut Vec::new(),
            )
        {
            continue;
        }
        let Some(node) = graph.callables.get(&b.target) else {
            continue;
        };
        let siblings = in_file.get(&node.file).map(Vec::as_slice).unwrap_or(&[]);
        // The factory, whose call the route names and whose code an
        // inline closure is, then each nested callable it returns by
        // name, whose code is its own.
        let mut targets: Vec<CallableId> = vec![b.target];
        for s in read.get(&b.target).into_iter().flatten().flatten() {
            if let Served::Named(name) = s
                && let Some(t) = nested_callable(node, siblings, name)
                && !targets.contains(&t)
            {
                targets.push(t);
            }
            if let Served::OwnMember(name) = s
                && let Some(t) = members.get(&(b.target, name.clone()))
                && !targets.contains(t)
            {
                targets.push(*t);
            }
        }
        out.insert(b.target, targets);
    }
    out
}

/// Whether every value `id`'s body returns is a function: written in
/// it, or the result of a call bound to a function that returns one.
fn factory_returns_function(
    id: CallableId,
    read: &HashMap<CallableId, Option<Vec<cgg_lang::factories::Served>>>,
    delegates: &HashMap<(CallableId, u32), Option<CallableId>>,
    members: &HashMap<(CallableId, String), CallableId>,
    visiting: &mut Vec<CallableId>,
) -> bool {
    use cgg_lang::factories::Served;
    let Some(Some(served)) = read.get(&id) else {
        return false;
    };
    if visiting.contains(&id) || visiting.len() > FACTORY_DELEGATE_DEPTH as usize {
        return false;
    }
    visiting.push(id);
    let ok = served.iter().all(|s| match s {
        Served::Inline | Served::Named(_) => true,
        Served::Delegate { start, .. } => match delegates.get(&(id, *start)) {
            Some(Some(t)) => {
                factory_returns_function(*t, read, delegates, members, visiting)
            }
            _ => false,
        },
        Served::OwnMember(name) => members.contains_key(&(id, name.clone())),
    });
    visiting.pop();
    ok
}

/// The one method named `name` a factory's own receiver or type
/// declares: same language, same owner, in the factory's file (in Go,
/// its package directory, where a type's methods may sit in any file).
/// `None` for none or several, or a factory with no owner.
fn own_member(
    graph: &Graph,
    factory: &CallableNode,
    candidates: Option<&Vec<&CallableNode>>,
) -> Option<CallableId> {
    let owner = cgg_resolve::names::owner_from_qn(&factory.qualified_name)?;
    let dir = |file: FileId| {
        graph.files.get(&file).map(|f| {
            let p = f.path.to_string_lossy().replace('\\', "/");
            p.rsplit_once('/')
                .map_or(String::new(), |(d, _)| d.to_string())
        })
    };
    let near = |n: &CallableNode| {
        n.file == factory.file
            || factory.language == "go"
                && dir(n.file).is_some()
                && dir(n.file) == dir(factory.file)
    };
    let mut found = candidates?.iter().filter(|n| {
        n.id != factory.id
            && n.language == factory.language
            && cgg_resolve::names::owner_from_qn(&n.qualified_name) == Some(owner)
            && near(n)
    });
    let first = found.next()?;
    found.next().is_none().then_some(first.id)
}

/// Read what each of `ids` returns into `read` (`None` for a body this
/// cannot read), parsing each file once, the files in parallel.
///
/// A minified or bundled file (a line over [`MINIFIED_LINE_BYTES`]) is
/// not read: its factories stay undecided and keep their by-name
/// reading, as every other side channel skips such a file, and
/// re-parsing a multi-megabyte bundle cost more than the rest of a run.
fn read_factory_bodies(
    graph: &Graph,
    pool: &ParserPool<'_>,
    ids: &[CallableId],
    read: &mut HashMap<CallableId, Option<Vec<cgg_lang::factories::Served>>>,
) {
    type Bodies = Vec<(CallableId, Option<Vec<cgg_lang::factories::Served>>)>;
    let mut by_file: HashMap<FileId, Vec<CallableId>> = HashMap::new();
    for &id in ids {
        read.insert(id, None);
        let Some(node) = graph.callables.get(&id) else {
            continue;
        };
        if cgg_lang::factories::FACTORY_LANGS.contains(&node.language.as_str()) {
            by_file.entry(node.file).or_default().push(id);
        }
    }
    // The answer is a map, so the order files are read in does not show;
    // they are sorted anyway, so the work split is the same every run.
    let mut by_file: Vec<(FileId, Vec<CallableId>)> = by_file.into_iter().collect();
    by_file.sort_unstable_by_key(|(file, _)| *file);
    cgg_core::profile::count("factories::files-read", by_file.len() as u64);
    cgg_core::profile::count("factories::bodies-read", ids.len() as u64);
    let bodies: Vec<Bodies> = by_file
        .par_iter()
        .map(|(file, ids)| {
            let Some(rec) = graph.files.get(file) else {
                return Vec::new();
            };
            let Ok(bytes) = std::fs::read(&rec.path) else {
                return Vec::new();
            };
            if cgg_lang::longest_line_bytes(&bytes) > MINIFIED_LINE_BYTES {
                return Vec::new();
            }
            // A rewritten source (a template, a notebook) hashes otherwise:
            // its spans are not the file's bytes.
            if blake3::hash(&bytes).to_hex().as_str() != rec.blake3 {
                return Vec::new();
            }
            let Some(plugin) = pool.plugin(&rec.language) else {
                return Vec::new();
            };
            let rewritten = plugin.parse_source(&rec.path, &bytes);
            let Ok(parsed) = pool.parse_file(
                plugin.id(),
                Some(&rec.path),
                rewritten.as_deref().unwrap_or(&bytes),
            ) else {
                return Vec::new();
            };
            if cgg_lang::exceeds_depth(&parsed.tree, MAX_TREE_DEPTH) {
                return Vec::new();
            }
            ids.iter()
                .filter_map(|id| {
                    let node = graph.callables.get(id)?;
                    Some((
                        *id,
                        cgg_lang::factories::returned_functions(
                            &node.language,
                            parsed.tree.root_node(),
                            &bytes,
                            node.start_byte,
                            node.end_byte,
                        ),
                    ))
                })
                .collect()
        })
        .collect();
    read.extend(bodies.into_iter().flatten());
}

/// The one callable named `name` written inside `outer` and inside no
/// other callable there: the function a factory returns by name. `None`
/// when there is none (its code is then `outer`'s) or several.
fn nested_callable(
    outer: &CallableNode,
    siblings: &[&CallableNode],
    name: &str,
) -> Option<CallableId> {
    let inside = |n: &CallableNode, o: &CallableNode| {
        n.id != o.id && n.start_byte >= o.start_byte && n.end_byte <= o.end_byte
    };
    let nested: Vec<&CallableNode> = siblings
        .iter()
        .copied()
        .filter(|n| inside(n, outer))
        .collect();
    let mut found = nested.iter().filter(|n| {
        n.simple_name == name && !nested.iter().any(|m| inside(n, m) && !inside(m, n))
    });
    let first = found.next()?;
    found.next().is_none().then_some(first.id)
}

/// Synthesize `<framework-entry>` nodes — the mirror of
/// [`synthesize_exit_nodes`].
///
/// One node per distinct entry identity, with a `Via::FrameworkEntry`
/// edge onto the handler. Entries flagged `node: false` by their rule
/// contribute no node at all: per §8 of the design, a single
/// `torch:Module.forward` node fanning out to every model in the
/// repository is visually useless, so those only mark a root.
///
/// Edges carry `Confidence::Low`, as exit-node edges do — and for a
/// stronger reason. An exit node is minted from a call site cgg *saw*;
/// an entry node asserts a caller that appears nowhere in the tree.
fn synthesize_entry_nodes(
    graph: &mut Graph,
    entries: &[cgg_core::frameworks::FrameworkEntry],
    full_routes: &[Vec<String>],
    stable_ids: &mut StableIds,
) {
    use cgg_core::frameworks::FRAMEWORK_ENTRY_SENTINEL;

    let resolver = ResolverId::new("framework-entry");
    // An entry through a handler factory says so on its edge: the route
    // runs the closure the target returns, not the target's own body.
    let factory_resolver = ResolverId::new("framework-entry:handler-factory");
    let mut node_ids: HashMap<String, CallableId> = HashMap::new();
    let mut sentinel: Option<FileId> = None;
    let mut edges: Vec<CallEdge> = Vec::new();

    for (i, entry) in entries.iter().enumerate() {
        if !entry.node {
            continue;
        }
        // Named by the whole path where the tree states it, once for each
        // place a router is mounted (`frameworks::http::full_routes`).
        let names: Vec<String> = match full_routes.get(i) {
            Some(routes) if !routes.is_empty() => routes
                .iter()
                .map(|route| {
                    cgg_core::frameworks::FrameworkEntry {
                        route: route.clone(),
                        ..entry.clone()
                    }
                    .node_name()
                })
                .collect(),
            _ => vec![entry.node_name()],
        };
        for qn in names {
            let node_id = if let Some(&id) = node_ids.get(&qn) {
                id
            } else {
                let file_id = *sentinel.get_or_insert_with(|| {
                    let fid = stable_ids.file(FRAMEWORK_ENTRY_SENTINEL);
                    graph.add_file(sentinel_file(
                        fid,
                        FRAMEWORK_ENTRY_SENTINEL,
                        "framework-entry",
                    ))
                });
                let language = graph
                    .callables
                    .get(&entry.target)
                    .map(|c| c.language.clone())
                    .unwrap_or_default();
                // Synthetic and deduped by qualified name just above.
                let id = stable_ids.callable(
                    &language,
                    FRAMEWORK_ENTRY_SENTINEL,
                    None,
                    &qn,
                    "",
                );
                let simple = qn.rsplit("::").next().unwrap_or(&qn).to_string();
                graph.add_callable(CallableNode {
                    id,
                    qualified_name: qn.clone(),
                    simple_name: simple,
                    kind: CallableKind::Function,
                    language,
                    file: file_id,
                    start_line: 0,
                    end_line: 0,
                    start_byte: 0,
                    end_byte: 0,
                    signature_hint: String::new(),
                    visibility: String::new(),
                    // The evidence rides on the node so a reader who has only
                    // the graph can still see which marker produced it.
                    attributes: vec![
                        "framework-entry".to_string(),
                        entry.evidence.clone(),
                    ],
                    synthetic: true,
                    trait_impl_target: None,
                    framework_entry: Some(entry.kind),
                    ..Default::default()
                });
                node_ids.insert(qn, id);
                id
            };
            edges.push(CallEdge {
                src: node_id,
                dst: entry.target,
                site_line: entry.site_line,
                site_byte: 0,
                confidence: Confidence::Low,
                via: Via::FrameworkEntry(entry.framework.clone()),
                resolver: if entry.shape
                    == cgg_core::frameworks::EntryShape::HandlerFactory
                {
                    factory_resolver.clone()
                } else {
                    resolver.clone()
                },
                weight: 1,
                uncertain: None,
                removed: false,
            });
        }
    }
    for e in edges {
        graph.add_edge(e);
    }
}

/// Extract the implemented trait from a Rust trait-impl qualified name
/// (Issue 3): `<DiskStorage as Storage>::put` → `Some("Storage")`,
/// possibly nested under a module path. Returns `None` for non-impl
/// names. The bare trait name (last path segment) is returned so it
/// matches a trait declaration's owner.
fn trait_impl_target_from_qn(qn: &str) -> Option<String> {
    // The wrapper opens a segment (`m::<A as T>::f`, or the qn's start)
    // and is matched by depth: the implementing type can carry its own
    // angle brackets (`<Printer<'_> as Output>`, `<Option<Scheme> as
    // Detector>`), and taking the first `>` stopped inside them — those
    // impls got no target, and `--dynamic-dispatch` never reached them.
    let start = if qn.starts_with('<') {
        0
    } else {
        qn.find("::<")? + 2
    };
    let wrapper = &qn[start..];
    let (mut depth, mut as_pos) = (0usize, None);
    let mut end = None;
    for (i, c) in wrapper.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth = depth.checked_sub(1)?;
                if depth == 0 {
                    end = Some(i);
                    break;
                }
            }
            ' ' if depth == 1 && as_pos.is_none() && wrapper[i..].starts_with(" as ") => {
                as_pos = Some(i);
            }
            _ => {}
        }
    }
    let trait_part = wrapper[as_pos? + 4..end?].trim();
    // `From<Cpuid>` -> `From`; `std::fmt::Display` -> `Display`.
    let trait_path = trait_part.split('<').next().unwrap_or(trait_part).trim();
    let name = trait_path.rsplit("::").next().unwrap_or(trait_path);
    (!name.is_empty()).then(|| name.to_string())
}

/// In a debug build, panic if `graph` breaks a structural invariant
/// ([`Graph::invariant_violations`]). Every test that analyzes a fixture
/// runs it; a release build compiles it away.
fn debug_check_graph(graph: &Graph, stage: &str) {
    if !cfg!(debug_assertions) {
        return;
    }
    let violations = graph.invariant_violations();
    if !violations.is_empty() {
        panic!(
            "graph invariants broken {stage} ({} violation(s)):\n  {}",
            violations.len(),
            violations
                .iter()
                .take(20)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n  ")
        );
    }
}

/// Set the run counters that describe the graph itself — callables,
/// edges, the confidence histogram and the per-language callable and
/// edge counts — from `graph` as it stands.
///
/// They used to be added up as each resolver returned its edges, which
/// counted edges a later pass removed (reference edges outside
/// `--reference-edges`, facade narrowing, duplicate sites) and missed
/// the ones minted after (framework-entry and dispatch edges, all `low`):
/// on one TypeScript tree the histogram read 3,503 high where the graph
/// held 2,528, and no low edge at all beside 1,050. A per-language edge
/// is counted under its caller's language, so the buckets sum to the
/// total. Also what a rolled-up graph's metrics are re-read with.
pub(crate) fn edge_metrics(metrics: &mut cgg_core::audit::RunMetrics, graph: &Graph) {
    use cgg_core::graph::Confidence;
    metrics.callables = graph.callables.len() as u64;
    metrics.edges = graph.edges.len() as u64;
    let mut hist = cgg_core::audit::ConfidenceHistogram::default();
    for b in metrics.by_language.values_mut() {
        b.callables = 0;
        b.edges = 0;
    }
    for c in graph.callables.values() {
        metrics
            .by_language
            .entry(c.language.clone())
            .or_default()
            .callables += 1;
    }
    for e in &graph.edges {
        match e.confidence {
            Confidence::High => hist.high += 1,
            Confidence::Medium => hist.medium += 1,
            Confidence::Low => hist.low += 1,
        }
        if let Some(src) = graph.callables.get(&e.src) {
            metrics
                .by_language
                .entry(src.language.clone())
                .or_default()
                .edges += 1;
        }
    }
    metrics.confidence_histogram = hist;
}

/// Make `graph.metrics` describe the graph a query left: when its counts
/// are not the graph's own, re-read them ([`edge_metrics`]) and keep the
/// whole run's under `before_query`. A graph already narrowed by an earlier
/// run (`--from-graph`) keeps the first run's.
pub(crate) fn query_metrics(graph: &mut Graph) {
    if graph.metrics.callables == graph.callables.len() as u64
        && graph.metrics.edges == graph.edges.len() as u64
    {
        return;
    }
    let mut metrics = std::mem::take(&mut graph.metrics);
    if metrics.before_query.is_none() {
        metrics.before_query = Some(Box::new(metrics.clone()));
    }
    edge_metrics(&mut metrics, graph);
    graph.metrics = metrics;
}

/// Keep one unresolved record per call — `(file, site byte, called
/// name's last segment)`, since a chained call's two calls share a site —
/// preferring a record whose reason is specific over the generic
/// `no-candidate-in-file`/`other`. Order is kept.
fn keep_one_record_per_call(records: &mut Vec<cgg_core::audit::AuditUnresolvedCall>) {
    use cgg_core::audit::UnresolvedReason as UR;
    fn leaf(name: &str) -> &str {
        name.rsplit(['.', ':']).next().unwrap_or(name)
    }
    let specific = |r: &UR| !matches!(r, UR::NoCandidateInFile | UR::Other(_));
    // Keyed by borrowed leaf names: no allocation per record.
    let keep: Vec<bool> = {
        let mut best: HashMap<(FileId, u32, &str), usize> = HashMap::new();
        for (i, c) in records.iter().enumerate() {
            let key = (c.file, c.site_byte, leaf(&c.name));
            match best.get(&key) {
                Some(&j) if specific(&records[j].reason) || !specific(&c.reason) => {}
                _ => {
                    best.insert(key, i);
                }
            }
        }
        let mut keep = vec![false; records.len()];
        for i in best.into_values() {
            keep[i] = true;
        }
        keep
    };
    let mut i = 0;
    records.retain(|_| {
        let k = keep[i];
        i += 1;
        k
    });
}

/// Deduplicate edges: keep only one edge per (src, dst, site_byte)
/// triple, preferring the highest confidence.
fn dedup_edges(graph: &mut Graph) {
    use cgg_core::graph::Confidence;
    use cgg_core::ids::CallableId;
    use std::collections::HashMap;
    let mut best: HashMap<(CallableId, CallableId, u32), usize> = HashMap::new();
    let conf_rank = |c: Confidence| match c {
        Confidence::High => 2,
        Confidence::Medium => 1,
        Confidence::Low => 0,
    };
    for (i, e) in graph.edges.iter().enumerate() {
        let key = (e.src, e.dst, e.site_byte);
        let entry = best.entry(key).or_insert(i);
        if conf_rank(e.confidence) > conf_rank(graph.edges[*entry].confidence) {
            *entry = i;
        }
    }
    let keep: std::collections::HashSet<usize> = best.into_values().collect();
    let mut idx = 0;
    graph.edges.retain(|_| {
        let k = keep.contains(&idx);
        idx += 1;
        k
    });
}

/// Attribute each unresolved call to the dependency it most likely
/// belongs to, and count them.
///
/// Attribution is by the calling file's own import table, which is the
/// only evidence available: a name cgg could not resolve is by
/// definition not in the graph, so nothing downstream can say where it
/// lives. Three signals, in order of strength — the receiver's first
/// segment matching an import alias or module, then the bare name
/// appearing in a `from X import name` list, then nothing.
fn group_unresolved_by_module(
    file_records: &[cgg_core::audit::AuditFileRecord],
    facts: &[cgg_core::FileFacts],
) -> Vec<cgg_core::audit::UnresolvedModuleBucket> {
    use std::collections::{BTreeMap, BTreeSet};

    // Per-file lookup tables, built once. Scanning a file's import list
    // per unresolved call is O(calls x imports), which on a JavaScript
    // tree with a quarter-million unresolved calls was ~4% of the run.
    #[derive(Default)]
    struct FileIndex {
        by_head: HashMap<String, String>,
        by_name: HashMap<String, String>,
        /// Imports written in a function or block
        /// (`ImportRecord::scope`): each scope's own index, innermost
        /// first, consulted only for a call inside the span.
        scoped: Vec<((u32, u32), FileIndex)>,
    }
    impl FileIndex {
        fn add(&mut self, imp: &cgg_core::ImportRecord) {
            let last = imp.path.rsplit(['.', '/', ':']).next().unwrap_or(&imp.path);
            for key in [imp.alias.as_str(), imp.path.as_str(), last] {
                if !key.is_empty() {
                    self.by_head
                        .entry(key.to_string())
                        .or_insert_with(|| imp.path.clone());
                }
            }
            if imp.kind == "from-import" {
                for n in imp.alias.split(',') {
                    let n = n.split_whitespace().next_back().unwrap_or("").trim();
                    if !n.is_empty() {
                        self.by_name
                            .entry(n.to_string())
                            .or_insert_with(|| imp.path.clone());
                    }
                }
            }
        }
        /// The module `head` (else the bare `name`) is imported from at
        /// byte `site`: the innermost scoped import around the site
        /// first, then the module-level ones.
        fn module_at(&self, head: &str, name: &str, site: u32) -> Option<&str> {
            self.scoped
                .iter()
                .filter(|((start, end), _)| *start <= site && site < *end)
                .map(|(_, t)| t)
                .chain(std::iter::once(self))
                .find_map(|t| t.by_head.get(head).or_else(|| t.by_name.get(name)))
                .map(String::as_str)
        }
    }
    let index: HashMap<FileId, FileIndex> = facts
        .iter()
        .map(|f| {
            let mut idx = FileIndex::default();
            let mut scoped: BTreeMap<(u32, u32), FileIndex> = BTreeMap::new();
            for imp in &f.imports {
                match imp.scope {
                    None => idx.add(imp),
                    Some(span) => scoped.entry(span).or_default().add(imp),
                }
            }
            idx.scoped = scoped.into_iter().collect();
            idx.scoped
                .sort_by_key(|((start, end), _)| end.saturating_sub(*start));
            (f.file, idx)
        })
        .collect();

    // Borrowed keys: the index owns every module string, so the hot loop
    // allocates nothing. Cloning one `String` per unresolved call cost
    // real time on a tree with a quarter-million of them.
    let mut buckets: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut counts: BTreeMap<&str, u32> = BTreeMap::new();

    // Read the per-file audit buckets, not `graph.unresolved`: the
    // latter is the cross-file rollup and a call screened as external
    // never reaches it — which is exactly the population an auditor
    // asking "what can't I see?" cares about.
    for rec in file_records {
        let idx = index.get(&rec.file);
        for u in rec.unresolved_calls.iter().chain(rec.external_calls.iter()) {
            let module: &str = idx
                .and_then(|idx| {
                    let head = u
                        .receiver_hint
                        .split(['.', ':'])
                        .find(|s| !s.is_empty())
                        .unwrap_or("");
                    idx.module_at(head, &u.name, u.site_byte)
                })
                .unwrap_or("(unattributed)");
            *counts.entry(module).or_default() += 1;
            let names = buckets.entry(module).or_default();
            if names.len() < 8 {
                names.insert(u.name.as_str());
            }
        }
    }

    let mut out: Vec<cgg_core::audit::UnresolvedModuleBucket> = counts
        .into_iter()
        .map(|(module, count)| cgg_core::audit::UnresolvedModuleBucket {
            sample: buckets
                .remove(module)
                .unwrap_or_default()
                .into_iter()
                .map(str::to_string)
                .collect(),
            module: module.to_string(),
            count,
        })
        .collect();
    // Largest gap first — the whole point is to see how much is missing.
    // Ties break on the module name so the order is stable.
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.module.cmp(&b.module)));
    out
}

#[cfg(test)]
mod tests {
    use super::trait_impl_target_from_qn as target;

    #[test]
    fn exit_leaves_name_the_receiver_path_not_its_arguments() {
        use cgg_core::external::leaf_receiver as leaf;
        assert_eq!(leaf("File::open(path)"), "File::open(…)");
        assert_eq!(leaf("std.ArrayList(u8)"), "std.ArrayList(…)");
        assert_eq!(leaf("C::make()"), "C::make(…)");
        assert_eq!(leaf("xs[i].get(\")\")"), "xs[…].get(…)");
        assert_eq!(leaf("a.b( x,\n y )"), "a.b(…)");
        // A path is kept as written.
        assert_eq!(leaf("std.debug"), "std.debug");
        assert_eq!(leaf("Vec<u32>"), "Vec<u32>");
        assert_eq!(leaf(""), "");
    }

    #[test]
    fn trait_impl_target_survives_angle_brackets_in_the_implementing_type() {
        assert_eq!(
            target("m::<Disk as Storage>::put").as_deref(),
            Some("Storage")
        );
        // The first `>` closes the implementing type's own generics, not
        // the wrapper: these impls used to get no target at all, so
        // `--dynamic-dispatch` never reached them.
        assert_eq!(
            target("bat::printer::<SimplePrinter<'_> as Printer>::print_header")
                .as_deref(),
            Some("Printer")
        );
        assert_eq!(
            target("bat::theme::<Option<ColorScheme> as ColorSchemeDetector>::detect")
                .as_deref(),
            Some("ColorSchemeDetector")
        );
        // A generic trait is named bare, matching its declaration's owner.
        assert_eq!(
            target("vmm::<E as std::convert::From<kvm::Error>>::from").as_deref(),
            Some("From")
        );
        assert_eq!(
            target("<A as b::Handler<T>>::call").as_deref(),
            Some("Handler")
        );
        assert_eq!(target("crate::Store<T>::get"), None);
        assert_eq!(target("crate::free_fn"), None);
    }
}
