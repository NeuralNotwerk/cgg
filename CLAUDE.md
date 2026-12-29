<!-- markdownlint-disable MD013 -->
<!-- CLAUDE.md is agent-facing prose: long unwrapped paragraphs on
     purpose, because an agent reads the file whole and rewrapping
     would churn it on every edit. Every other rule still applies. -->

# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

`scripts/docs-check.py` reads this file (check 7). If you change the
self-analysis `--filter` below, change it in `.githooks/pre-commit`,
`scripts/update-readme-stats.sh`, `scripts/patch-readme-stats.py` and
`README.md` too, or the next commit fails.

## What this is

`cgg` is a CLI that generates call graphs from source trees: mermaid by
default, also json, dot and graphml. It is offline, deterministic and a
single binary, with no language servers and no build artifacts. The same
pipeline is a Rust library (`cgg::analyze`), a Python extension module
(`import cgg`, `crates/cgg-py`), a C ABI (`crates/cgg-ffi`) and a
Node/N-API module (`crates/cgg-node`). The CLI stays a single static
binary with no Python or Node linkage, and none of the four front ends may
fork the resolver ordering.

It supports 50 languages through tree-sitter plugins, including the
Smithy, Protobuf, GraphQL, OpenAPI/Swagger and AsyncAPI interface
languages, plus Jupyter notebooks, view templates (JSP, Razor, HAML, ERB,
EEx/HEEx, Jinja) rewritten into their host language, and AWS Systems
Manager documents. The primary consumer is a coding agent reading mermaid
in its context window.

**The detailed reference is [dev_docs/architecture.md](dev_docs/architecture.md)**:
every plugin's special cases, each resolver phase's rules, the framework
and channel matchers, the externals pass and the taint tracer. Read the
section for the code you are changing, and update it when you change
behaviour it describes.

## Commands

```bash
# Build the CLI (workspace member `cgg`)
cargo build --release -p cgg

# Fast optimized build for iteration and focused A/Bs: release settings
# without LTO, parallel + incremental codegen (~3 s rebuild after a
# one-file change vs ~65 s for --release; same graph, ~4% slower run).
# Binary in target/iter/; --version says `~iter`. Time iter against iter.
# sccache (~/.config/sccache, on /scratch) caches crates for both; the
# release build in scripts/release.sh is always fresh, without sccache.
cargo build --profile iter -p cgg

# Run the full test suite — this is what the pre-commit hook gates on
cargo test --workspace

# Run a single crate's tests
cargo test -p cgg-resolve

# Run a single test by name
cargo test -p cgg-lang python_shebang_beats_extension

# cgg's (and cgg-taint-trace's) integration tests are ONE binary:
# tests/integration.rs names every tests/*.rs file as a module
# (autotests = false), so a new test file needs a `pub mod NAME;` line
# there. Run one file's tests by module path:
cargo test -p cgg --test integration resolve::

# Run cgg against itself (sanity check) — this is also the README showcase
# graph. `analyze_in_pool` is the pipeline body; `cgg::run` is a private
# shim in main.rs and matches several test helpers of the same name.
./target/release/cgg ./crates -t mermaid --filter 'cgg::analyze_in_pool$' -n 1

# Doc/README consistency gate (also step 6 of the pre-commit hook).
# Needs target/release/cgg to exist — it shells out to `cgg --help`.
python3 scripts/docs-check.py

# Build + test the Python extension module (needs `uv`; network on first
# run). The pytest suite under crates/cgg-py/tests/ runs from HERE, not
# from `cargo test` — cgg-py sets `test = false`. Neither `cargo build`
# nor `cargo test` needs an interpreter.
./scripts/build-python.sh
./scripts/build-python.sh --wheel      # release wheel into dist/

# Build + test the Node module (needs node + npx; downloads @napi-rs/cli)
cd crates/cgg-node && npx --yes --package=@napi-rs/cli@3.8.5 -- napi build --platform --release
cd crates/cgg-node && node --test tests/*.test.js

# Graph + dead-code A/B between two binaries over the named repos (diffs
# edges, confidence and dead findings). Every corpus script refuses to scan
# the whole corpus without --full-corpus-release-scan, which only
# scripts/release.sh passes (see "Full-corpus scans are release-only").
# Results are cached in target/ab-cache by build identity (`cgg --version`:
# `cgg-X.Y.Z` official, `cgg-X.Y.Z-g<commit>+d<diff>` dev; sha256 only when
# unreadable) + repo git state, so no copy or rebuild of one build is ever
# rerun on an unchanged repo (GRAPH_AB_NO_CACHE=1 bypasses it; nothing sets
# it). A released version is never run: pass its version or binary and only
# its cached graphs are read. compare-release.py takes the old VERSION, reads
# its timings from target/ab-cache/compare and times only the new build
# (COMPARE_NO_CACHE=1 times the new one again). release.sh passes --release-as X.Y.Z so the new (dev) build's
# records are also filed under cgg-X.Y.Z for the next release's baseline.
python3 scripts/graph-ab.py OLD_BIN NEW_BIN OUTDIR --repos a,b

# This build's latency against a released version's CACHED timings, as a
# table for the CHANGELOG's Performance block. Never builds or runs the old
# version. release.sh runs it over the corpus.
CGG_PERF_REPOS=a,b scripts/perf-compare.sh [0.23.4]

# What one opt-in flag costs: the same (current) binary with and without it,
# per language (REPOS rows) and over the corpus. Bounded like every corpus
# script; not a release gate (the flag is off by default).
python3 scripts/flag-cost.py --flags="--externals=all" --repos a,b [--runs 5]

# Per-language --externals attribution coverage over the named repos
python3 scripts/externals-coverage.py --repos a,b

# Reproduce the README benchmark table (clones repos into $CGG_BENCH_DIR,
# default /storage/cgg-test_repos): one language, or every row at release
./scripts/benchmark.sh --lang LANG
./scripts/benchmark.sh --full-corpus-release-scan

# Every gate this repo has, in order, before tagging a release.
# Never commits, tags or pushes — it prints the commands and stops.
./scripts/release.sh --purpose "what this release is for"

# Windows parity (release.sh runs it in every mode; --skip-windows opts
# out): the same commit on Linux and the Windows VM over corpus repos that
# cover every language must give identical output, timings aside. Starts
# and stops the VM (/storage/windows_vm). Exit 2 = VM or corpus missing.
./scripts/windows-parity.sh [--ref REF] [--keep-running]

# After every release (once the tag is pushed): upgrade every local cgg —
# PATH copies, binaries listed in ~/.config/cgg/local-installs (copies other
# projects stage), the in-repo Python venv and Node module — and verify each
# reports the new version. release.sh prints this as its last step.
./scripts/upgrade-local.sh

# Delete compiled versions of cgg older than the checked-out commit from
# target/ (and the main checkout's target/). Keeps target/ab-cache, reports
# and compiled dependencies. release.sh and upgrade-local.sh run it.
python3 scripts/clean-old-builds.py [--dry-run]

# Install the project pre-commit hook (test + release build + README regen)
./scripts/install-hooks.sh

# Bypass the pre-commit hook for a docs-only commit
CGG_SKIP_PRECOMMIT=1 git commit ...    # or: git commit --no-verify
```

### Release gates

The only lint that runs on commit is markdownlint (pre-commit step 7).
`scripts/release.sh` gates on much more, so code that passes the hook can
still block a release:

- `cargo clippy --workspace --all-targets -- -D warnings` and
  `cargo fmt --all --check`; `ruff check`/`ruff format --check` over
  `scripts/` and the pytest suite when `ruff` is installed.
- **Outstanding work** (`scripts/unmerged-inventory.sh`): open PRs,
  unmerged branches, and every contributor fork's branches ahead of main
  (0.9.0 missed a finished Lean 4 plugin on a fork). Deliberate exclusions
  go in `scripts/unmerged-acknowledged.txt` with a reason, or pass
  `--allow-unmerged`.
- **Packaging exactly as each registry receives it**: a verified
  `cargo package --workspace` (every publishable crate rebuilt in
  isolation against crates.io, which catches a `[patch]` or git dependency
  that would break `cargo install`), `npm pack` of the root and five
  platform packages, and a Python sdist with `twine check`. It clears
  `target/package` first, because a re-run at the same version otherwise
  fails on the stale tmp-registry ("no hash listed for …"). The release
  workflow runs the same crate verification as a job that PyPI and npm
  publishing wait on.
- The Python and Node modules are built and tested (`scripts/build-python.sh`;
  `napi build` + `node --test`), then `scripts/smoke/python_smoke.py` and
  `scripts/smoke/node_smoke.js` run. The release workflow runs those same
  smoke tests on every wheel and `.node`, so edit those files, never an
  inline copy in `release.yml`.
- `cargo deny check` (configured by `deny.toml`) when `cargo-deny` is
  installed, with a warning when it is not. `scripts/security-check.sh`
  runs it too; the pre-commit hook and CI do not.

## Architecture

Ten workspace crates. The core is a strict pipeline: data flows one
direction. Every other pipeline crate depends on `cgg-core`, `cgg-resolve` also on
`cgg-lang`, and `cgg` drives the rest; no pipeline crate depends on `cgg`. The four
front ends are translation layers over one entry point, and
`cgg-taint-trace` is a separate tool on top of the graph.

```text
cgg-walk  →  cgg-lang  →  cgg-resolve  →  cgg (query)  →  cgg-format
                                              ↑
                                          cgg-core (Graph, IDs, audit — shared types)

front ends (all four call cgg::analyze — one copy of the resolver ordering):
    cgg (bin)  →  cgg::analyze  →  cgg::emit   [the CLI]
    cgg-py     →  cgg::analyze               [the PyO3 module,  import cgg]
    cgg-ffi    →  cgg::analyze               [the C ABI,        libcgg.so]
    cgg-node   →  cgg::analyze               [the N-API module, require()]

a separate tool over the graph (library + binary; cgg-py and cgg-node expose it):
    cgg-taint-trace  →  cgg_taint_trace::trace   [Python/JS/TS taint tracing over a graph]
```

| Crate | Role |
| --- | --- |
| `cgg-core` | Shared types: `Graph`, callable/edge ids, audit records, facts, framework rules (`frameworks/rules.rs`), test-file classification, stdlib tables, `cpu::default_jobs`. Depends on nothing internal. |
| `cgg-walk` | File discovery: `.gitignore` plus a built-in deny list, binary detection, symlink guards. Every path it hands out is `/`-separated on every platform. |
| `cgg-lang` | Language detection, the parser pool and the 50 plugins (`plugins::register_all` in `crates/cgg-lang/src/plugins.rs`). Each plugin's `extract` turns a tree-sitter AST into callables and raw call sites. Template rewrites, SQL text labelling, locals tables and the `--externals` side channel live here too. |
| `cgg-resolve` | Links call sites to definitions, in the phase order below. |
| `cgg` | The library and the binary. `lib.rs` holds `analyze` and `analyze_in_pool` (the pipeline), `options.rs` `RunOptions`, `outcome.rs` `RunOutcome`/`Emission`, `emit.rs` all I/O, `query.rs` the `--filter`/`-n`/path queries, `since.rs` `--since`. |
| `cgg-format` | Emitters: `mermaid.rs` (default), `json.rs`, `dot.rs`, `graphml.rs`; node naming (`node_ids.rs`), label disambiguation (`labels.rs`), caveats (`notices.rs`). |
| `cgg-ffi`, `cgg-py`, `cgg-node` | The C ABI, the PyO3 module and the N-API module. Translation layers with **no analysis logic**; graph logic belongs in `cgg`. |
| `cgg-taint-trace` | Source-to-sink taint tracing over a graph cgg wrote (Python, JS/TS), as a library and a binary. |

### Resolver order

The order in `analyze_in_pool` (`crates/cgg/src/lib.rs`, phase comments
`Phase 3` … `Phase 3f`) is load-bearing:

1. `type_hints`: infer receiver and variable types from parameters,
   locals, constructors and declared return types.
2. `intra_file::link_file`: scope and containment within one file.
3. `cross_file::resolve`: imports, includes, re-exports, typed-receiver
   lookups, inheritance, and the duck-typed fan-out bounded by
   `--fanout-cap`.
4. `ffi::link_ffi`: cross-language edges (PyO3, wasm-bindgen, napi, JNI,
   P/Invoke, `extern "C"`, asm).
5. `descriptor::link_descriptors`: Smithy/Protobuf/GraphQL/OpenAPI
   declaration → implementation edges.
6. `frameworks::detect`: entry points (`<framework-entry>` nodes; off with
   `--no-entry-nodes`), then client→server channel edges (HTTP, gRPC,
   queues, events, …).
7. `dispatch::fanout`: interface → implementation edges (opt-in,
   `--dynamic-dispatch`; `--dead-code` turns it on).
8. `externals::inventory`: attributes every unresolved external/stdlib
   site to a library and kind (opt-in, `--externals`). It runs before 6
   and 7, right after the audit reconciliation (`Phase 3e`). It writes
   nothing back, so it cannot change an in-tree edge.

### Invariants

- **Determinism.** The parallel phases (rayon) must produce output in
  input order. The graph is identical at any `--jobs` value
  (`crates/cgg/tests/determinism.rs`,
  `lib_api.rs::output_does_not_depend_on_worker_count`).
- **`analyze` does no I/O** beyond reading source: no writes, no
  stdout/stderr, no `process::exit` (`lib_api.rs::analyze_writes_nothing`).
  `emit.rs` is the only place the library touches a file descriptor
  (`main.rs` also prints the `--profile` table to stderr).
- **One rayon pool per call**, never a global pool. Analysis threads get a
  128 MiB stack, and files deeper than `MAX_TREE_DEPTH` are skipped as
  `TooDeep`, because a stack overflow cannot be caught.
- **Opt-in flags never change the default graph**: `--include-external`,
  `--include-stdlib`, `--dynamic-dispatch`, `--reference-edges`,
  `--guess-unique-names`, `--shared-state-edges`, `--externals`.
- **A new graph-changing flag goes into `RunOptions`.** `From<&Cli>`
  destructures with no `..` rest, so an unrouted flag fails to compile.
  `docs-check.py` checks 8 and 15 then require a `cgg-py` keyword and a
  `cgg-node` option key. The C ABI takes
  options as JSON, so never add an FFI function for a new option.
- **Confidence means something.** `high` is structurally certain: one
  candidate, reached through an exact or import-anchored path or a
  declared type. Guesses, by-name matches and fan-out are `medium` or
  lower, and may carry an `uncertain` cause. Mermaid prefixes a label with
  `?` when the arrow has no `high` site.
- **Ids are content hashes, never qualified names**, because names are
  not unique. Mermaid renumbers nodes (`N0`, `N1`, …) to save tokens.
  `-t json` keeps the hashes, because `--from-graph` reads them back.
- **`--stack-graphs` is a no-op.** `stack_graphs_resolver.rs` is a stub.
  Do not add code paths that assume it resolves anything.
- **Extraction switches are threaded through `ExtractCtx`**, never
  process globals, so that two analyses in one process stay independent.
- **The build identity is stamped by `crates/cgg/build.rs`.** An official
  build prints bare `X.Y.Z`; any other build prints `X.Y.Z (dev g<commit>)`.

## Adding a new language

1. Add the `tree-sitter-<lang>` crate to `[workspace.dependencies]` in `Cargo.toml`. If no crate is compatible with the workspace `tree-sitter` version (e.g. it pins an ancient `tree-sitter` and the deprecated `language()` API, as `tree-sitter-smithy` does), or none exists (Kivy KV), vendor the generated `parser.c` under `crates/cgg-lang/vendor/<lang>/`, compile it in `crates/cgg-lang/build.rs` (include `scanner.c` when the grammar has externals), and bind the raw `tree_sitter_<lang>()` C symbol via `tree_sitter_language::LanguageFn` (see `plugins/smithy.rs` and `plugins/kivy.rs`).
2. Add a plugin module under `crates/cgg-lang/src/plugins/` implementing `LanguagePlugin` (id, extensions, ts_language, extract; optionally shebangs, filenames, signals, `parse_source`, `ts_language_for`). After `&self`, `extract` takes `&ExtractCtx<'_>` — the per-run extraction switches (dead-code signals, user-supplied registrar verbs). These were process-globals through 0.5.0; they are threaded now so two analyses in one process cannot write each other's state. Do not reintroduce a global for them.
3. Register it with a `reg.register(Box::new(…))` line in `plugins::register_all` (`crates/cgg-lang/src/plugins.rs`). That function is what `PluginRegistry::with_v1_plugins` calls, and counting `register(` in that file is how `scripts/docs-check.py` derives the language count that README, the skills and `scripts/benchmark.sh` are checked against.
4. If the language has cross-file semantics, extend `cgg-resolve::cross_file` to handle its import form.
5. Add a benchmark entry in `scripts/benchmark.sh` and a matching row in `scripts/update-readme-stats.sh` `ENTRIES` — docs-check fails if the two disagree — then rerun to update README stats.
6. Bump the `assert_eq!(reg.all().len(), 50)` in `crates/cgg-lang/src/lib.rs::v1_registry_has_all_languages`.

## Audit / metrics

A run writes a sidecar audit document **only when it has an output file**: `--metrics FILE` wins, otherwise `-o P` produces `P.audit.json`, and a run whose graph goes to stdout writes no audit at all (`emit.rs::sidecar`). Shape is chosen with `--audit-format json|jsonl` (`json` = one pretty document, `jsonl` = one event per line). It records files discovered/analyzed/skipped with reasons, every extracted callable, every unresolved call site with failure reason, and per-phase timing. This is the primary debugging surface — when a call edge is missing, run with `-o` and the audit log is where you find out why.

## Corpus runs are time-bounded

Every script that iterates the benchmark corpus caps itself, and none of
them may hang:

| Variable | Default | Meaning |
| --- | --- | --- |
| `CGG_REPO_TIMEOUT` | `60` | wall seconds per repo |
| `CGG_TOTAL_BUDGET` | `1800` | wall seconds for the whole run (30 min) |

Both apply to `scripts/benchmark.sh`, `scripts/perf-compare.sh`,
`scripts/flag-cost.py` and `scripts/externals-coverage.py`;
`scripts/framework-coverage.py` (whose per-repo cap was 900s, which over
a hundred repos is not a timeout) and `scripts/graph-ab.py` read only
`CGG_REPO_TIMEOUT`. `scripts/compare-release.py`, the release A/B, reads
both with defaults of 300 and 3600.

## Full-corpus scans are release-only

The whole corpus is scanned once per release, by `scripts/release.sh`.
Every script that can iterate it (`benchmark.sh`, `perf-compare.sh`,
`update-readme-stats.sh`, `compare-release.py`, `graph-ab.py`,
`externals-coverage.py`, `flag-cost.py`, `framework-coverage.py`,
`determinism-sweep.py`, `sync-app-manifest.py`) exits with status 2 and
says why when a run would cover the whole corpus without
`--full-corpus-release-scan` (`scripts/corpus_guard.py`,
`scripts/corpus-guard.sh`). Anything else names its repos one by one:
`--repos a,b` (`--app a,b` for framework-coverage, `--repo-names a,b` for
determinism-sweep, `CGG_PERF_REPOS=a,b` for perf-compare, `--lang LANG`
for benchmark). When testing a cgg change, scan every corpus repo whose
source reaches the changed code path (its languages, or the APIs and
forms it changed) and nothing beyond them. `windows-parity.sh` runs a
fixed set of repos chosen to cover every language, not the corpus.

A repo that trips the cap is **named in the output and excluded**, never
silently averaged in or waited on. The corpus is ~500 repos and almost
all finish in seconds, so a timeout means a cgg bug — chase it, do not
raise the cap.

The rule exists because it was learned expensively: `erlang-otp`
(177 MB, 3,851 `.erl` files) ran for **3h40m** inside an unguarded sweep
before anyone noticed, and the *released* binary hangs on it too.

## Threads and performance

`--jobs 0` (the default) means **half the physical cores**, clamped (`cgg_core::cpu::default_jobs`) — not one thread per logical CPU. Extraction is allocation-heavy, so SMT siblings contend rather than add; the binary uses mimalloc for the same reason.

**Never build or run an old version of cgg to compare with it.** Every comparison between versions uses the old one's cached results, and only the new build is timed. There is no side-by-side or paired timing, and a busy machine is no exception: report the comparison with the cache, say the machine was busy, and re-run only the new build later if a jump is huge. `scripts/perf-compare.sh` does this for the CHANGELOG `### Performance` block, through `scripts/compare-release.py`; `scripts/release.sh` runs it over the corpus, with the version named by `--baseline` read from the cache its own release left. A repo without a cached result is named and left out. Published numbers are taken at `--jobs 1`, and none is estimated. A cautionary example is in the tree: 0.6.x was reported as a "+4–6.8% corpus-wide regression" against 0.5.0 on the strength of a 9-repo sample. Re-measured across 29 repositories it is **not** corpus-wide — median per-repo delta +0.0%, total +2.7%, 10 of 29 faster — and the effect traces to one repository (`c-jq`) whose file-size skew defeats the work split. See the `### Performance` blocks in CHANGELOG.md for the full numbers.

**More work versus unintended cost.** A slowdown that pays for more output is expected; one that buys nothing is a bug. Tell them apart before judging a number against the runway, and judge over the full corpus, never a few repos. Three measurements separate them:

- **A control.** The same run with the new behaviour off, which is the flag-off pass of `flag-cost.py` for an opt-in flag. The new build does the work there that the old one did in its saved result, so the spread of that delta is the noise floor, and a shifted total is a default-path cost that needs its own explanation.
- **The delta.** The change in cost with the behaviour on.
- **The output.** The size of what the behaviour produced: report bytes and sites for `--externals`, edges and entries for `graph-ab.py`.

Time that grew where the output grew, in repos and languages the change targets, is the change doing its job. Accept it if the corpus total stays reasonable. Time that grew where the output did not, or in languages the change does not touch, is the kind to chase. For an opt-in flag, `python3 scripts/flag-cost-diff.py OLD.json NEW.json` makes this split from two saved `flag-cost.py` results (OLD.json is the one saved when that version was current; never run an old version to make it): it prints the control, the overhead change, the overhead change split by whether the report grew, and the result by language. It names the repos that got slower than their noise band without producing more output.

## Pre-commit hook behavior

`.githooks/pre-commit` (installed via `scripts/install-hooks.sh`, which sets `core.hooksPath`) runs, in order:

1. `cargo test --workspace --quiet`
2. `cargo build --release -p cgg --quiet`
3. Installs the freshly-built binary to `$CGG_INSTALL_DIR` (default `~/.local/bin/cgg`) so other tools on the system — agents, sibling repos — pick up the same code about to be committed. Set `CGG_INSTALL_DIR=""` to opt out. It never replaces an official build (bare `cgg X.Y.Z`) with an interim one unless `CGG_INSTALL_DEV=1`.
4. Runs the freshly built `cgg` four times into `target/cgg-readme-graphs/`: over `crates/cgg-walk`, over three files of `crates/cgg-lang`, over `./crates` with the showcase filter, and `--externals --no-graph` over `crates/cgg-walk`. Then `scripts/update-readme-graphs.py --self-test`, then the same script patching **four** README blocks — `walk`, `lang`, `raw:self` (verbatim, because the README presents it as the literal output of the command printed above it) and `text:externals` (the externals report, verbatim, in a ```text fence).
5. Feeds the stderr of step 4's `cgg ./crates --filter 'cgg::analyze_in_pool$' -n 1` run to `scripts/update-readme-stats.py`, which patches the self-analysis stat line (between `<!-- cgg:begin:self-stats -->` markers); nothing is re-run. Sub-millisecond timing variation is rounded to keep commits stable.
6. Runs `scripts/docs-check.py`.
7. Runs `markdownlint-cli2` over every tracked `.md` (except the generated npm platform READMEs) — the same set as release.sh's gate; skipped with a warning when `npx` is missing.
8. Stages `README.md` if any of the patches changed it.

`CGG_SKIP_PRECOMMIT=1` skips the whole hook, as does `git commit --no-verify`.

### What docs-check.py actually checks

Seventeen check functions, called from `main()` in `scripts/docs-check.py`. The numbering in the body runs 0–15; `check_framework_apps` is unnumbered. Any of them fails the commit:

- **Language counts** — `register(` calls in `plugins.rs` must equal README's `## Supported languages (N)` heading, the language-table row count, and `REPOS=( … )` in `scripts/benchmark.sh` (which may carry one extra row for the combined `xv6 (c+asm)` entry).
- **Benchmark-table coverage** — `REPOS` in `benchmark.sh` and `ENTRIES` in `update-readme-stats.sh` must name the same set of languages.
- **Framework apps** — every enumerating `RuleSpec` id in `cgg-core/src/frameworks/rules.rs` must be named by some `APPS` entry in `benchmark.sh` or listed in `APPS_UNVERIFIED`, and `APPS` must not name a rule that does not exist.
- **CLI flag freshness** — every flag in README's `## CLI` flag table must exist in `cgg --help`. The reverse is deliberately not checked; the table is curated.
- **CLI synopsis coverage** — the ```text usage block under `## CLI` must name every live flag and no dead one. Deprecated no-ops (`--stack-graphs`, `--no-update-check`) are exempt because their help text says "No effect".
- **Skill language count** — a skill saying "Supports N languages" must match the plugin count.
- **Skill inventory** — every `skills/*/SKILL.md` must be linked from README, and README's "N bundled skills" must match how many exist.
- **Attribute-capture count** — prose claiming "N plugins listed in Step 2" must match the plugins declaring `attributes: true`.
- **Self-analysis showcase (check 7)** — `.githooks/pre-commit`, `scripts/update-readme-stats.sh`, `README.md` and **this file** must all name the same `--filter`; `scripts/patch-readme-stats.py` must contain the bare callable name; and the committed `<!-- cgg:begin:self -->` block must span at least three crates.
- **Python keyword parity (check 8)** — every `RunOptions` field must be reachable as a `cgg-py` keyword argument or be listed in `PY_DEFERRED_OPTIONS` with a reason.
- **Node option parity (check 15)** — the same for `cgg-node`: every `RunOptions` field must be an `AnalyzeOptions` key that `build_options` reads, or be listed in `NODE_DEFERRED_OPTIONS` with a reason. The C ABI needs no check: it deserializes `RunOptions` itself, so every field is reachable.
- **Changelog (check 10)** — `CHANGELOG.md`'s newest `## [x.y.z]` entry must equal the workspace version, versions must strictly decrease with no patch gap inside a minor (unless declared with a `changelog:skipped x.y.z` comment), and every `vX.Y.Z` tag needs an entry.
- **Skill publish claims (check 11)** — no `SKILL.md` under `skills/`, `.claude/skills/` or `.kiro/skills/` may call a channel unpublished while `.github/workflows/release.yml` publishes it. This is the only check that reads skill *prose*; checks 3 and 4 only count skills and read their language numbers, which is why three skill files kept telling readers npm was unpublished and that the GitHub releases carried no binaries for the whole of 0.7.0.
- **Skill check-count claims (check 12)** — a skill stating how many checks `docs-check.py` has must match its `def check_` count. Adding a check means updating the skills that name the number.
- **npm binding-version parity (check 13)** — `crates/cgg-node/index.js` is generated by `napi build` and hardcodes the platform-package version it accepts; it must equal `package.json`'s, or `require()` throws on every platform. 0.8.4 shipped with it stale at 0.8.3.
- **Publishable manifests (check 14)** — no Cargo manifest may carry a `[patch]` or `[replace]` section or a git dependency. Both are dropped or rejected when a crate is published, so the workspace would build while `cargo install cgg` failed for every user. Vendor the dependency instead (`crates/cgg-lang/vendor/`, as Smithy, Kivy, Lean 4 and QL do).
- **Deliberate leaks (check 9)** — `Box::leak`, `.leak()` and `mem::forget` in the pipeline crates must be listed in `ALLOWED_LEAKS` with a reason. `analyze` is called in a loop by four front ends now, so "the process is about to exit" is no longer a justification. This check exists because `type_hints.rs` leaked ~161 bytes per call until 0.6.2.

If you intentionally edit the mermaid blocks or the self-stats line by hand, the hook will overwrite them — edit the generators (`scripts/update-readme-graphs.py`, `scripts/update-readme-stats.py`) or the underlying code instead.
