---
name: cgg
description: Use the `cgg` call-graph CLI to map function-level call relationships across a codebase and pull the result (as mermaid) into the working context. Trigger when the user asks "what calls X?", "what does X depend on?", "what would break if I change this?", needs to understand an unfamiliar module before editing it, scopes a refactor or rename, traces a bug across files, generates architecture diagrams, asks "is this still used?" / "what references this?" / "is anything here unused?", asks what third-party libraries, processes or native code the code reaches, reviews what a diff touched, or works on a polyglot codebase with FFI boundaries (PyO3, wasm-bindgen, napi, JNI, P/Invoke, C ABI). Also trigger proactively before editing any non-trivial function in a large codebase to confirm caller/callee impact — running cgg first is faster and more reliable than grepping for usages. Supports 50 languages (plus Jupyter `.ipynb` and JSP) including Rust, Python, TS/JS, Go, Java, Salesforce Apex, procedural SQL (Db2 SQL PL, PL/pgSQL, T-SQL), Kotlin, C/C++ (with CUDA, HIP and SYCL), GLSL shaders, C#, Swift, Ruby, PHP, Bash, PowerShell, Solidity, F#, Verilog/SV, VHDL, Assembly, CMake, Starlark/Bazel, Nix, Lean 4, Kivy KV, CodeQL's QL, and the Smithy/Protobuf/GraphQL/OpenAPI/AsyncAPI interface-definition languages (API model topology rendered as service→operation→message/type and operation→schema→schema edges; OpenAPI/AsyncAPI YAML or JSON content-detected). Outputs mermaid (default, agent-readable), plus json/dot/graphml.
---

# cgg — call graph for agents

`cgg` is an offline, language-agnostic CLI that turns source code into
a mermaid call graph in milliseconds. A typical library or service
finishes in a second or two (cgg's own `crates/`: about 440 files
analyzed, ~2.5 s on a busy machine); a large application takes a few
seconds (NetBox: 1,713 analyzed files, ~4.3 s). A really big tree — the
Flutter SDK, say — runs for many minutes, so scope with a path argument rather than
pointing it at a monorepo root. Output is plain text designed for
direct injection into a prompt, so use it to reason about call
relationships *before* you edit.

## When to reach for cgg

- **Before editing a function in unfamiliar code.** Confirm the
  caller/callee set so a "small change" doesn't break invisible
  coupling. This is the highest-value use — grep finds string matches;
  cgg finds resolved calls.
- **Scoping a refactor or rename.** One filter answers "what would
  break if I change `parse_config`'s signature?" — including
  transitive paths.
- **Tracing a bug across files.** A stack trace shows what *did*
  happen on one run; a 1-hop neighborhood shows what *can* happen.
- **Onboarding to a module.** A filtered subgraph beats reading every
  file to understand structure.
- **Polyglot / FFI codebases.** cgg resolves across language
  boundaries (PyO3, wasm-bindgen, napi, JNI, P/Invoke, C ABI) where
  IDEs typically can't.

Skip cgg for trivial one-liner edits, single-file fixes where you've
already read the file, or when grep would obviously be enough (e.g.,
deleting a constant with three referenced sites).

## Check it's installed

Run `which cgg` once. If missing, surface the install options to the
user and stop — don't install without confirmation (the `cgg-install`
skill walks through it):

```bash
# prebuilt, no toolchain: linux-x86_64, linux-aarch64, macos-arm64, windows-x64
gh release download -R NeuralNotwerk/cgg -p '*linux-x86_64.tar.gz'
# anything else compiles 49 tree-sitter grammars (Rust >= 1.85 + a C compiler):
cargo install cgg --locked
```

`pip`/`npm install cgg-callgraphgenerator` are libraries, not the CLI.
If the user declines, fall back to grep/Read. Don't try to half-emulate
cgg by hand.

## The mental model: two knobs

```bash
cgg <paths>   --filter <pattern>   -n <hops>   -t <format>   -o <file>
              ^^^^^^^^^^^^^^^^^^   ^^^^^^^^
              what to zoom in on   how far around it
```

Almost every useful invocation is a combination of these two:

- **`--filter`** is a **regex on fully-qualified names** like
  `auth::login`, `MyClass.foo`, or `pkg.module.fn`. Prefix with
  `glob:` for glob syntax. Repeatable — multiple filters OR together.
  This is what makes cgg precise rather than overwhelming.
- **`-n N`** is the **hop depth** around each filter match. With a
  filter, omitting `-n` behaves as `-n 1`; with no filter you get the
  whole graph. Pass `-n 1` explicitly as your starting point. `-n 0` is
  special: it enumerates entry-to-exit paths *passing through* the
  matches — use it when the question is "what are all the ways this gets
  called?" rather than "what's near it?". Entry nodes and external
  leaves near a match are shown but not walked through.

**Read mermaid, never JSON.** Mermaid is the default and the most
token-efficient format cgg writes; the same graph as `-t json` costs
11–26× the tokens. Use `-t json` only when a program (`jq`, a CI gate,
`--from-graph`) parses it, never to read a graph into your context.

Default output is mermaid to stdout. For anything bigger than ~50
nodes, write to a file and Read it back rather than letting it flood
the shell:

```bash
cgg . --filter 'OrderService::submit' -n 2 -o /tmp/cgg.mmd
# then Read /tmp/cgg.mmd
```

## Recipes

### "What calls X?" / "What does X call?"

```bash
cgg . --filter 'process_order$' -n 1 -o /tmp/cgg.mmd
```

The `$` anchors the match so `process_order_v2` isn't pulled in. `-n
1` returns the BFS neighborhood — immediate callers *and* callees, in
one shot.

### "Show every path through X" (refactor scoping)

```bash
cgg . --filter 'parse_config' -n 0 --max-paths 100 -o /tmp/cgg.mmd
```

`-n 0` enumerates full entry-to-exit paths — the precise answer to
"what would break if I change this signature?". The `--max-paths` cap
prevents combinatorial blowup. If the cap is reached, cgg says so on
stderr (`stopped at --max-paths N`) and records a `paths_truncated`
event in the audit sidecar — **read that line before reporting the
result as complete**, because a capped path set looks exactly like a
full one.

### "How does A reach B?" (one call chain)

```bash
cgg . --path-from 'handle_request$' --path-to 'write_row$' -o /tmp/cgg.mmd
```

Keeps one shortest call path from the first callable to the second,
one real call site per hop, in path order; stderr reports the weakest
hop's confidence. Each selector must name one qualified name (several
different matches is an error that lists them). The direction is real,
reference edges are not walked, and it conflicts with `--filter`, `-n`,
`--max-paths` and `--since`; `--exclude-*` applies first, so the path
routes around what you exclude. No path means an empty graph and a
stderr note that there is no path *in this graph* — not proof that
none exists at run time.

### Module / namespace overview

```bash
cgg . --filter 'auth::' -n 1 -o /tmp/cgg.mmd        # Rust / C++ style
cgg . --filter 'glob:auth.*' -n 1 -o /tmp/cgg.mmd   # generic
```

Use this to orient before reading source. The graph reveals which
functions are entry points (no internal callers) versus internal
helpers — saving you from reading the whole module top-to-bottom.

### Whole-project shape without blowing your context

```bash
cgg . --rollup 40k                   # fold only if it would exceed 40k tokens
cgg . --rollup-by module             # always cut at module level
cgg . --rollup-by file --rollup 20k  # file level at least, coarser if needed
```

`--filter` answers "what touches X?". `--rollup` answers the other
question — "what is the shape of this codebase?" — which a filter
cannot, because you do not yet know what to filter for. It replaces
each group of callables with one node: `type`, `module`, `file`,
`package`, `dir:N` or `language`.

Reach for it as the **first** command in an unfamiliar repository,
before you know any names to filter on. `cgg . --rollup-by package`
on a large monorepo is a handful of nodes and tells you which
components talk to which.

An arrow between two group nodes means *at least one* call exists
between them; the `Nx` label is how many call sites it stands for. A
count like `⟨14 fns, 24 internal⟩` on a node means 14 callables were
folded in and 24 calls between them were dropped rather than drawn as
a self-loop. **A rolled-up graph is not the call graph** — the diagram
says so in a comment header, and you cannot reason about an individual
function from it. Re-run with `--filter` on a group that looks
interesting.

### Slice one analysis many ways

```bash
cgg ./src -t json -o /tmp/graph.json          # analyze once (the slow part)
cgg --from-graph /tmp/graph.json --rollup-by module
cgg --from-graph /tmp/graph.json --filter 'submit' -n 2
```

Parsing dominates the wall clock and there is no cache, so a saved
`-t json` graph is how you ask five questions for the price of one.
A replay skips the parsing. `--filter`, `-n`, `--exclude-*` and
`--rollup` all apply to the loaded document and give byte-identical
output to running them against the tree.

Two things it cannot do, both of which cgg tells you rather than
leaving you to find out: a saved graph is the *post-query* graph, so
replaying a filtered document only narrows it further; and options
needing analysis facts the document lacks (`--dead-code`/`--why-live`,
`--externals`, `--include-external`, `--dynamic-dispatch`,
`--reference-edges`, `--since`, `--no-deleted`, `--lang`, `--report-unreferenced`,
`--no-entry-nodes`, `--property-edges`, `--module-scope-calls`,
`--fanout-cap`, `--allow-dir`, …) are refused with a reason.

### Trim noise with exclusions

```bash
cgg . --filter 'core::' -n 1 \
      --exclude-partial 'tests::' \
      --exclude-glob '*::debug::*' \
      -o /tmp/cgg.mmd
```

Exclusions apply *after* `--filter`. Reach for them when the result
is cluttered with logging, test helpers, trivial getters, or
generated code.

### Subgraph for prompt injection

```bash
cgg . --filter 'CheckoutFlow::run' -n 2 -o /tmp/checkout.mmd
```

Then load `/tmp/checkout.mmd` into context before reasoning about
edits to `CheckoutFlow::run`. Two hops surfaces non-obvious
dependencies without overwhelming the window.

### Programmatic consumption (CI, jq, custom tools)

```bash
cgg . -t json -o /tmp/graph.json
jq '.edges | length' /tmp/graph.json
```

JSON output is the format for CI gates and drift detection. Top-level
keys are `schema`, `cgg_version`, `callables`, `files`, `edges`,
`unresolved`, `file_audits`, `metrics`, and `notices` (the document's
caveats, such as synthesized entry nodes; absent when there are none).
`file_audits` is deprecated and always `[]`: the per-file records
(including stdlib and external call sites) are the `file_analyzed` events
of the audit sidecar `-o` writes.
Two shapes to get right before writing a jq expression:

- **`callables` is an object keyed by stringified id, not an array** —
  `.callables[]` iterates values, but `.callables[0]` is an error. Each
  value has `qualified_name`, `simple_name`, `kind`, `language`, `file`
  (the owning file's **id** — look it up as a key of `files`, which is
  also an object keyed by id; it is not an array offset),
  `start_line`/`end_line`, `signature_hint`, `vis`, and
  `decl_start: {line, byte}` when decorators or attributes written
  before the span start earlier (Python, TS/JS, Rust). A node cgg minted
  carries `synthetic: true` and a `synthetic_kind`: `closure`,
  `generated`, `module` and `toplevel` are code in the tree with a real
  span; `entry`, `exit` and `rollup` stand for something outside it and
  have `start_line` 0.
- **Edges use `src`/`dst`, not `from`/`to`**, and carry `site_line`,
  `site_byte`, `confidence`, `via`, `resolver`, `weight`, and `uncertain`
  when the edge is below `high` and its resolver knows why. `uncertain`
  is one of `guessed-type`, `candidates`, `overloads`, `preprocessor`,
  `name-only`, `shared-include`, `out-of-scope`, `unreachable`; it is
  absent on `high` edges, on hand-offs whose `via` already says how
  they were inferred, and where the resolver records no cause, so filter
  on `confidence`, not on its absence. A newer cgg's cause reads back as
  `unknown`.

```bash
# every callee of a given caller, by name
jq -r --arg fn 'cgg::analyze_in_pool' '
  (.callables | with_entries({key: .key, value: .value.qualified_name})) as $name
  | [ $name | to_entries[] | select(.value == $fn) | .key ] as $ids
  | .edges[] | select(.src as $s | $ids | index($s)) | $name[.dst]
' /tmp/graph.json | sort -u
```

Useful for "fail the build if module A starts calling into module B's
internals."

### Restrict to one language in a polyglot tree

```bash
cgg . --lang rust,python -o /tmp/cgg.mmd
```

Useful in monorepos when you only care about one slice.

### "What did this change touch?" (review a diff)

```bash
cgg . --since main..HEAD -n 1 -o /tmp/cgg.mmd
```

Seeds `--filter` with every callable whose lines the revspec changed
(added to any explicit `--filter`); stderr reports
`N file(s) changed, M callable seed(s)`. A bare ref (`HEAD~5`) compares
against the working tree, uncommitted edits included. Needs `git`.

Functions the diff **deleted** are in the graph too: nodes tagged
`⟨deleted⟩`, with the calls to and from them on arrows labelled `removed`
(`"deleted"`/`"removed": true` in `-t json`). They are not in the current
tree: their line numbers are the base revision's, so do not open the file at
that line; `git show BASE:path` has it. A renamed function is deleted under
its old name. `--no-deleted` leaves them out and saves analyzing the base
revision.

### Which files get analyzed

The walk honours `.gitignore`, `.cggignore`, `--ignore-file PATH`, and a
built-in deny list (`vendor`, `build`, `dist`, `target`, …).
`--allow-dir vendor` analyzes a denied directory anyway;
`--skip-minified` drops bundled `*.min.js`-style files, which otherwise
dominate wall time. The stderr summary line counts what was skipped and why.

### See more than the direct call graph (opt-in)

By default the graph shows resolved internal calls only. These opt-in
flags add more, each tagged so you can tell them apart in the mermaid
edge labels:

```bash
cgg . --filter 'Service::handle' -n 1 --include-external -o /tmp/cgg.mmd
```

- `--include-external` / `--include-stdlib` — adds leaf "exit nodes" for
  third-party / stdlib calls (edges tagged `ext` / `std`). Answers
  "what does this touch outside the project?"
- `--dynamic-dispatch` — adds interface/trait declaration → impl fan-out
  edges (tagged `dyn`). Answers "what could a `dyn Trait` call reach?"
- `--reference-edges` — adds edges for functions passed by name as
  values (tagged `ref`), so registered handlers aren't invisible.
- `--property-edges` — adds an edge for a member read that runs a getter
  (`x.shape` on a Python `@property`, a C# property, …) when the
  receiver's type is declared (tagged `prop`).
- `--module-scope-calls` — binds top-level calls (script bodies,
  `if __name__ == "__main__":`) to a synthetic per-file `<module>` caller.
- `--guess-unique-names` — Rust only: binds an unplaced call to the one
  callable carrying that name, at `low` confidence.

`--fanout-cap N` (default 5) goes the other way: how many same-named
candidates a duck-typed call may fan out to before it is dropped and
audited as `fanout-cap-exceeded`. `--fanout-cap 0` means never guess
without type evidence — use it when a false edge costs more than a
missing one.

Leave them off when you want the clean, high-confidence call graph.

**Confidence marker.** An arrow whose label starts with `?` (`-->|?|`,
`-->|?3x|`, `-->|?ref|`) has no call site cgg resolved with certainty —
it matched by name, among candidates, or through a guessed type. Check
it (open the call site, or rerun with `-t json` and read `resolver` /
`confidence`) before relying on it for impact analysis. Unmarked arrows
were bound through structure and can be trusted.

### "What does this depend on, and where do we shell out or load native code?"

```bash
cgg . --externals -o /tmp/ext.mmd           # graph + library leaves + /tmp/ext.mmd.externals.txt
cgg . --externals=process,native --no-graph # just the text report, on stderr
cgg . --externals --filter '^<external>::requests::' -n 0   # every path into one library
cgg . --externals --rollup-by module        # module map, libraries included
cgg . --externals=sql:write,sql:schema --no-graph  # only SQL that writes or changes schema
```

The report lists each library (third-party, system, native, process,
sql; `--externals=all` adds stdlib and unattributed) with its import sites,
symbols, boundary callers and example branches from an entry point. The
graph keeps every callable and edge of the run and gains
`<kind>::<library>::<symbol>` leaves (`<external>` for third-party, then
`<system>`, `<native>`, `<process>`, `<sql>`, `<stdlib>`, `<unattributed>`);
top-level call sites hang off `<toplevel>::<path>`. `--externals-format
json` (`cgg.externals.v1`) needs `-o`, `--externals-report FILE` or
`--no-graph`. Each call's attribution carries
its evidence and a confidence; calls through values of unknown type are
counted as `unattributed`, never guessed. Manifests are not read.
A `process` library is the program run (`<process>::git::subprocess.run`):
read from a literal (a shell's `-c` string and wrappers such as `sudo` or
`xargs` name the program inside), `<dynamic>` when built at run time
(the symbol keeps the module, `child_process.exec`, `os.system`), and
`<fork>` for a fork that runs no new program (`<process>::<fork>::os.fork`).
A `sql` library is the database API (`<sql>::sqlite3::SELECT`, named by
the statement's first verb), and each site names its statement groups
(`read`, `write`, `schema`, `proc`, `transaction`), read off the SQL text
or, when the text is built at run time, from the API's name
(`groups_inferred`). The same groups label the calling function in the
default graph: `sql-read`, `sql-write`, … (`sql-read:api` when inferred).

## Framework entry points (on by default)

Frameworks invoke user code by means that are not calls, so a route
handler would otherwise have in-degree zero — which is a claim
("nothing calls this") and a false one. cgg synthesizes a
`<framework-entry>` node for each recognised entry point:

```text
%% cgg: <framework-entry> nodes are SYNTHESIZED. No call to them exists
%% in your source; they represent control entering from a framework.
%% BEST EFFORT — a framework cgg has no rules for gets no entry node, so a
%% missing entry is not proof that nothing calls in.
flowchart LR
  N0["svc.list_users"]
  N1["app.list_users"]
  N2["&lt;framework-entry&gt;::network::flask::route('/users') ⟨framework entry callback⟩"]
  N1 --> N0
  N2 -->|entry| N1
```

Note the mermaid escaping: the emitted label is `&lt;framework-entry&gt;`,
not `<framework-entry>`. Match on the *unescaped* form in `--filter`
(patterns run against qualified names, before escaping) but on the
escaped form if you grep cgg's own output. The other rewrites: `"`
becomes `'`, `&` before a letter, digit or `#` becomes `&amp;`, the `#`
of a `#name;` sequence becomes `#35;`, a leading backtick becomes
`#96;`, and a line break becomes a space.

These are **INFERRED, not observed** — nothing in the source says the
call happens; cgg says so itself in the `%%` banner above the graph.
Say so when relaying them. `--no-entry-nodes` opts out. Test, benchmark
and fuzz cases hang off one `<framework-entry>::test::<harness>` node per
harness (`cargo-test`, `junit`, `pytest`, …): an arrow from it means "the
test runner calls this". For a whole-tree graph, `--no-test-entries` drops
those arrows (a few percent of the output) and keeps every other entry.

The kind is part of the name, which makes the security query expressible:

```bash
# Everything reachable from untrusted input, 3 hops out
cgg ./src --filter '<framework-entry>::network::' -n 3

# Drop framework noise from an ordinary graph
cgg ./src --exclude-partial '<framework-entry>::lifecycle::'
```

Kinds: `network` (attack surface), `queue`,
`schedule`, `cli`, `ffi`, `lifecycle` (the default when no trust
boundary is asserted), `test`, `ui` (an event handler wired in markup,
e.g. XAML `Click="OnSave"`), `public` (a callable the *language*
exposes to anyone with no framework involved — a Solidity
`public`/`external` function), and `tool` (a callable an LLM host
invokes with arguments the model chose — an agent or MCP tool; untrusted
input through prompt injection).

**Two things to relay honestly, every time:**

1. **Reachability is not data flow.** "Reachable from a `network` entry"
   means control can get there. It does *not* mean attacker-controlled
   data does — cgg does no taint tracking. Use it to bound where to
   look, never to conclude something is exploitable. For Python,
   JavaScript and TypeScript, the separate `cgg-taint-trace` binary
   traces sources to sinks over a saved graph (`cgg . -t json -o g.json
   && cgg-taint-trace g.json --source … --sink …`, or `--rules FILE` for
   a JSON rule and model catalog); its report lists its own limits. A
   selector can require a literal argument (`'^os\.getenv$?#0=^QUERY_STRING$'`),
   each trace step has a typed `kind` (`source` … `sink`), and
   `--report-sanitized` lists the flows a sanitizer stopped. For SQL
   injection use `--sink sql` (every labelled database call's statement
   text; bound parameters excluded) or `--sink sql:write,schema`;
   `--sink sql` is no longer a regex (`'(?:sql)'` is the old meaning).
2. **Coverage is partial.** Every run prints a coverage table on stderr
   naming which frameworks were recognised and which were *seen and not
   enumerated*. Read it before reporting a count. "3 network entries" on
   an app whose framework is in the gap list is not "3 routes" — it is
   "3 that cgg could see". To cover a missing framework, use the
   `cgg-frameworks` skill.

## Finding unreferenced code

```bash
cgg ./src --dead-code                    # ranked report on stderr
cgg ./src --dead-code -o g.mmd           # ...also g.mmd.deadcode.txt
cgg ./src --why-live 'MyType::method$'   # why is this considered live?
```

Under `--dead-code` the graph still owns stdout, so the report lands
next to it: a `.deadcode.txt` / `.deadcode.json` sidecar when you pass
`-o`, and stderr for the text report when you don't.
`--dead-code-format json` needs a destination (`-o`,
`--dead-code-report FILE`, or `--no-graph`, which puts the JSON on
stdout) — it will tell you so rather than writing unparseable JSON into
the run summary.

The other dead-code flags:

| Flag | Effect |
| --- | --- |
| `--dead-code-confidence high\|medium\|low` | Lowest band shown (default `high`); withheld counts always print |
| `--include-tests` | Also show findings in test scope (tests are always analyzed and always count as callers) |
| `--ignore-names PAT` / `--ignore-attributes PAT` | Suppress findings by name or by attribute/decorator; still counted as callers |
| `--roots FILE` | Use this `cgg-deadcode.toml` instead of the nearest one found upward |
| `--write-roots` | Emit a `cgg-deadcode.toml` accepting every current finding, in place of the graph |
| `--fail-on-dead` | Exit 3 when the report is non-empty |
| `--no-graph` | Report only, no graph |
| `--report-unreferenced` | Not `--dead-code`: lists callables no edge points at, no reachability or cascade, in place of the graph |

`--why-live` is the exception: its proof **replaces** the graph on
stdout, so a run with `--why-live -o out.mmd` writes the proof to
`out.mmd`, not mermaid. Don't pipe it somewhere expecting a diagram.
It looks like this:

```text
cgg::read_file
  LIVE (call path) — proof: 4 hop(s) from cgg::analyze [ExportedApi]
   └→ cgg::analyze_hosted                          crates/cgg/src/lib.rs:186  direct / High
   └→ cgg::analyze_in_pool                         crates/cgg/src/lib.rs:211  direct / High
   └→ cgg::process                                 crates/cgg/src/lib.rs:434  direct / High
   └→ cgg::read_file                               crates/cgg/src/lib.rs:3975  direct / High
  weakest hop: High
```

A callable with no proof prints `NOT REACHED — no path from any known
root`.

**BEST EFFORT — EVERY FINDING IS A HYPOTHESIS, NOT A FACT.** cgg reports
what it could not find a caller for, which is not the same as proving no
caller exists. Reflection, string-keyed dispatch, dynamic imports,
build-time codegen, conditional compilation and FFI consumers outside
the tree are all invisible to it. Every finding must be manually
reviewed against the source before it is acted on.

Recognised framework entry points are now marked live automatically, so
route handlers, jobs and lifecycle methods no longer produce findings —
*for the frameworks in the run's `recognised` list*. For anything under
`seen, no rules`, the old caveat still applies in full.

Relay findings as *candidates*, never as facts. How much of any band is
genuinely dead is a manual-review question — cgg reports that it found no
caller, which is not the same as there being none. The report prints a
per-language capability table; a "no" column means cgg was guessing for
that language.

`--why-live` is often a better answer to "what calls X?" than
`--filter X -n 1`, because it prints the shortest proving path from a
*root* rather than a neighbourhood. A root is whatever cgg treats as
an entry: a framework entry point, an exported API, a declared root in
`cgg-deadcode.toml`. The bracketed tag on the proof line
(`[ExportedApi]` above) names which.

## Filter tips that save tokens

- **Anchor specifically.** `--filter 'foo$'` matches only callables
  ending in `foo`. Without the `$` you also pull in `foobar`,
  `do_foo_thing`, etc., and the graph balloons.
- **Use the namespace separator.** `--filter 'auth::login'` is far
  more precise than `--filter 'login'`. For Python/Java/JS use `\.`
  or glob syntax.
- **Combine filters.** `--filter foo --filter bar` includes both
  neighborhoods in a single run — cheaper than two runs.
- **Glob when escaping is annoying.** `--filter 'glob:OrderService::*'`
  beats wrestling with regex special chars.
- **When you cannot filter, roll up.** `--rollup 40k` caps the output
  instead of narrowing it, which is the right move when you want the
  whole shape rather than one neighbourhood. It is safe to leave on: a
  graph already under budget comes back byte-identical.
- **The budget is an estimate** — no tokenizer ships in the binary. It
  mimics `o200k_base` (pre-tokenizer split, fitted cost per piece, 6%
  added), and runs a few percent high: JSON 1.06-1.15x the real count,
  mermaid 0.97-1.20x. Treat it as a bound with slack, not an exact count.
- **Repeated labels carry their file.** When several nodes share a name,
  mermaid writes `name @ path/tail` (plus `:line`, `#k`) so you can tell
  them apart; unique names are bare.

## Choosing hop depth

| Goal | `-n` |
| --- | --- |
| Immediate callers + callees of a function | `1` |
| Two-hop context for a refactor | `2` |
| All entry-to-exit paths through a function | `0` |
| Whole module structure (with broad filter) | `1` |
| Whole project graph | omit `-n` (full graph) — only for small projects |
| Whole project *shape*, any size | omit `-n`, add `--rollup 40k` or `--rollup-by module` |

Start at `-n 1`. If the result is too sparse, go to `2`. If too
dense, add `--exclude-*` rather than dropping back to `0` or `1` —
keeping the hop depth and trimming nodes usually gives a more useful
graph than reducing scope.

## Reading the output

A mermaid flowchart from cgg looks like this (real output of
`cgg ./crates --filter 'cgg::lombok_configs$' -n 1` on cgg's own tree):

```text
flowchart LR
  N0["cgg::analyze_in_pool"]
  N1["cgg::lombok_configs"]
  N2["cgg::read_file"]
  N3["cgg_lang::lombok::parse"]
  N0 --> N1
  N1 --> N2
  N1 --> N3
```

Mermaid node ids (`N0`) are ordinals — the node's position in the graph,
numbered from zero. They are unique within one document and mean nothing
outside it: the id is a handle for reading the arrows, and inserting a
callable renumbers everything after it. Quote the **labels** to the
user, never the ids. Numbering is the mermaid default because the id
repeats on every edge that touches its node, and a ten-character hash
there costs context-window tokens for nothing: on cgg's own whole tree
numbering cuts the mermaid by about a quarter.

`--node-ids hash` swaps them for the graph's real ids
(`Cqf3yb5yflr`) — a type prefix plus lowercase base36 digits, derived by
hashing the callable's identity. Reach for it when you need ids that
mean something: they are what `-t json` carries, and the same callable
keeps the same id across runs of the same tree, so two runs are
comparable — editing an unrelated file, or moving code within a file,
leaves an id alone. The path that feeds the hash is relative to the
analysis root, so the id does not change with how cgg was invoked or
where the tree is checked out. Two caveats before you rely on that. Ids
are not comparable across cgg *versions*. And where cgg genuinely cannot
tell two callables apart — same file, same qualified name, same
signature — it separates them by declaration order, so removing one can
hand its id to the other; that is rare, and overloads with distinct
signatures are not affected.

Note that only the *hash* form has that ambiguity. Numbered ids are
unique by construction, so two callables that share a qualified name —
overloads, or same-named helpers in different files — always get
separate nodes. That is why the qualified name is never itself the id.

Each node is a callable, labeled with its fully-qualified name. Each
edge is a *resolved* call site. Sites cgg cannot bind — or could bind
only by guessing past `--fanout-cap` — go to the audit sidecar instead
of the graph; the guesses it does keep are marked `?` (see the
confidence marker above).

When the same caller calls the same callee at multiple distinct call
sites in the source, the mermaid and dot renderers collapse those
into a single arrow with a multiplicity label — e.g.
`N0 -->|18x| N1` in mermaid, or
`nk6rdns31fh -> n1a7yv3q0ebt [label="18x"];` in dot. The bare arrow form
is used when the count is 1. When an edge also carries a `Via` tag the
label slot holds both, space-separated: `-->|std 9x|`, `-->|ref 10x|`.
JSON and GraphML still emit one edge per call site so programmatic
consumers don't lose call-frequency information. JSON carries
`site_line`/`site_byte` on each edge (the file is the caller's, via
`callables[src].file`). GraphML does not, unless you pass
`--locations`, which also labels the collapsed mermaid and DOT arrows
with every site (`-->|"src/lib.rs:42,88"|`). A rolled-up arrow keeps
its `Nx` count: it has no single line. `--locations` does not apply
to `-t json` and says so.

If an edge you expected is missing, check the audit sidecar. It is
written only when the run has an output file (`-o P` → `P.audit.json`,
or `--metrics FILE`); a run to stdout writes none. It is a
**JSON array of events**, not an object, so select the event first:

```bash
jq '.[] | select(.event=="file_analyzed") | .unresolved_calls[]?
    | select(.name | contains("foo"))' /tmp/cgg.mmd.audit.json
```

Each entry carries `name`, `site_line`, `site_byte`, a structured
`reason.stage` and, for some stages, a `reason.detail` with the
candidate count. Common stages: `candidates-in-other-files` (the name
exists elsewhere but nothing tied this call to it),
`fanout-cap-exceeded`, `no-candidate-in-file`, `ambiguous-in-file`,
`shadowed-by-local` (the name is a local/parameter), `not-in-imported-module`,
`value-ref-ambiguous`. Calls into imported outside libraries are not
"unresolved"; they are counted as external/stdlib. Slice by stage:

```bash
jq -r '.[] | select(.event=="file_analyzed") | .unresolved_calls[]?
       | .reason.stage' /tmp/cgg.mmd.audit.json | sort | uniq -c
```

Common reasons calls don't resolve:

- Dynamic dispatch through generics or trait objects
- Reflection / eval / dynamic require
- Assembly, the one language with no cross-file edges at all. The others
  *do* have them (Bash `source`, Clojure `:require`, Elixir `alias`, Erlang
  `-include`, Fortran `use`, Julia `using`, …); see the project README's
  language table for the per-language matrix and the benchmark table for how
  much of it lands in practice.

This is a feature: cgg records what it doesn't know rather than
silently guessing.

## Output formats

| Format | When to use |
| -------- | ------------- |
| `mermaid` (default) | Agent context, markdown docs, PRs, anything human + AI need to read |
| `json` | CI gates, jq pipelines, custom tooling, drift detection |
| `dot` | Graphviz rendering for very large graphs |
| `graphml` | yEd, Gephi, or other graph-analysis tooling |

## Performance and limits

- Most projects finish in a second or two (cgg's own `crates/`: about
  440 files analyzed, ~2.5 s on a busy machine); a large application
  takes a few seconds (NetBox: 2,757 files discovered, 1,713 analyzed,
  ~4.3 s). Don't pre-optimize; just run it. On a very large tree, narrow the *path*
  you point it at — that is the only lever that matters, and
  `--filter` is not it (filtering happens after the whole tree is
  parsed and resolved).
- `--jobs` defaults to `0`, which means **auto: half the machine's
  physical cores, capped at 8** (32 once physical cores reach 32) and
  bounded by any cgroup quota — not every core. Raise it explicitly
  (`--jobs 32`) on a big tree if the machine has the cores; it helps on
  parse-bound trees and does roughly nothing on resolve-bound ones, so
  measure rather than assume. The graph is byte-identical at any thread
  count.
- A file whose syntax tree nests deeper than 4,000 levels is skipped,
  audited as `skip_reason: too-deep`, and counted in the run summary.
  That is roughly 2,000 nested calls or 4,000 nested brackets/operators
  — machine-generated data, never hand-written code. Before 0.8.5 such a
  file overflowed the stack and aborted the whole run.
- There is **no cache**, and no flag to control one. Every run
  re-parses from source, which is why a run is reproducible from the
  tree alone — and why a re-run costs the same as the first. If you
  need the same graph twice in a session, write it to a file with `-o`
  and read the file back rather than re-running.
- C/C++ function-like macros are listed as callables; a macro that
  defines functions (`DEFINE_GETTER(foo)` at file scope) is expanded one
  level, so the generated `get_foo` is a node. A call written in a macro's
  body is linked from each caller of the macro at `medium`. Nothing else is
  preprocessed — no nested expansion, no `#if` evaluation.
- `--profile` prints a per-phase timing breakdown to stderr.
- Type inference is partial: it handles parameters, locals,
  constructors, and return types, but not full generic resolution.
- No watch mode — re-run when the code changes.
- For huge graphs, prefer `-t dot` + Graphviz over a single
  thousand-node mermaid diagram. Better still: narrow the filter.

## Three anti-patterns to avoid

1. **Running cgg without `--filter` on a large project and pasting
   the whole graph into context.** This wastes tokens and obscures
   the answer you wanted. Start with a filter — even a broad one like
   `glob:Module::*` — or, when you don't know names yet, `--rollup`.
2. **Skipping cgg and grepping for function names instead.** Grep
   matches strings; cgg matches resolved calls. Grep will miss
   method dispatch and over-match on common names. If you find
   yourself piping grep through `wc -l` to "estimate impact", that's
   the moment to reach for cgg.
3. **Relaying a `--dead-code` finding as established fact.** cgg reports
   what it could not find a caller for, which is not the same as proving
   none exists. Open the file first, and say "cgg could not find a
   caller", not "this is dead".
