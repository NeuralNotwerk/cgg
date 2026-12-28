# Backlog

Work that is known and deliberately deferred. Nothing here is scheduled.
Each bullet says only what is left; finished items are deleted, and their
record is `CHANGELOG.md` and the git history. When an item ships, delete
its bullet here and describe it in `CHANGELOG.md`.

The last round (0.23.3, 2026-12-28, `integrate/0233`) worked through overrides
and anonymous objects that read dead, Dart, Groovy, Scala, Swift, Python and
typed TypeScript collections; the ones before it took JavaScript/TypeScript,
Java, Go and C# (0.23.2), Assembly, Kivy, QL, the interface languages and
leftovers in C, C++ and Objective-C++ (0.23.1), Verilog, HCL, Lean and members
that hold functions (0.23.0), C and C++ calls into another library, foreign
functions and fields that hold functions (0.22.13), Fortran, VHDL and Apex
(0.22.12), CMake, Nix and Starlark (0.22.11), Clojure, Zig and Solidity
(0.22.10), Perl, R and Julia (0.22.9), Haskell, F# and OCaml (0.22.8), Elixir,
Lua and Erlang (0.22.7), Bash, SQL and Groovy (0.22.6), Ruby, Objective-C and
PowerShell (0.22.5), Swift, Dart and Scala (0.22.4), Kotlin, Rust and PHP
(0.22.3), C#, Go, C and C++ (0.22.2) and Python, JavaScript/TypeScript and
Java (0.22.1). They closed most, narrowed the rest to what is written below,
and added the gaps they found on the way. 0.22.0 did the same for every item
then listed as P0 or P1. Bullets none of them touched rest on the audit of
2026-12-21 against 0.20.2 (`330d1204`): code at HEAD plus a pinning test or a
fixture run for each. "The P0 round" in a bullet means the one released in
0.21.0. Within each section the older bullets come first, most impactful
first; the additions of the 0.22 rounds follow them.

Versioning: a new grammar, parse mechanism or language is a minor release
(`0.x.0`); a fix to an existing parser or resolver is a patch.

Rule rows live in `crates/cgg-core/src/frameworks/rules.rs`; corpus repos
and `APPS` claims in `scripts/benchmark.sh`.

## Priority order (2026-12-23)

Three bands. A judgement call, not a measurement. Three keys, applied in
turn:

1. **Language reach.** How much code is written and maintained in it.
2. **How often a user hits it.** Core resolution (every file, every run)
   before a popular framework's entry points, before a niche framework.
3. **How widely the feature is used.** The default graph, then
   `--dead-code`, then `--externals` and SQL labels, then client/server
   channels, then cgg-taint-trace, then framework-coverage bookkeeping.

- **P0**: the default graph is wrong or silently incomplete in ordinary code
  of a widely used language, or cgg is unsafe on an untrusted tree.
- **P1**: other bugs in core resolution, false dead code in popular
  frameworks, and wrong facts from the opt-in reports.
- **P2**: everything else. **An item not named under P0 or P1 is P2.**

Items are named by their bold lead; the section they live in is in
brackets where the name alone is ambiguous. Within a band the order is
the order to work in.

**Language tiers.** T1: Python, JavaScript/TypeScript, Java. T2: C#, Go,
C++, C, PHP, Kotlin, Rust. T3: Ruby, Swift, Bash, Dart, Scala, SQL,
Objective-C, PowerShell, Groovy (Gradle, Jenkins), Lua, Elixir. T4: R,
Haskell, Clojure, F#, OCaml, Perl, Julia, Erlang, Zig, Solidity, CMake,
Nix, Starlark, Fortran, VHDL/Verilog, Apex, QL, Lean, Kivy, Assembly.

### Release plan: one language group at a time (user, 2026-12-23)

The bugs below ship as patch releases on 0.22, two or three languages at a
time: fix a group, release it, start the next. A bug is wrong or missing
output, P1 or P2. New framework rows, new readers and other features wait.

| Release | Languages |
| --- | --- |
| 0.22.1 | Python, JavaScript/TypeScript, Java (done) |
| 0.22.2 | C#, Go, C and C++ (done) |
| 0.22.3 | Kotlin, Rust, PHP; the nested-type receiver bug in Python and TypeScript (done) |
| 0.22.4 | Swift, Dart, Scala (done) |
| 0.22.5 | Ruby, Objective-C, PowerShell (done) |
| 0.22.6 | Bash, SQL, Groovy; wrong `high` edges in Kotlin (done) |
| 0.22.7 | Elixir, Lua, Erlang (done) |
| 0.22.8 | Haskell, F#, OCaml (done) |
| 0.22.9 | Perl, R, Julia (done) |
| 0.22.10 | Clojure, Zig, Solidity (done) |
| 0.22.11 | CMake, Nix, Starlark (done) |
| 0.22.12 | Fortran, VHDL, Apex (done) |
| 0.22.13 | C and C++ calls into another library, foreign functions and symbols looked up by name, fields that hold functions in C#, Dart, Swift and Groovy, two missing notes (done) |
| 0.23.0 | Verilog, HCL, Lean; members that hold functions in C++ and Scala; a C prototype bound to another file's `static` function (done) |
| 0.23.1 | Assembly and Kivy; QL; the interface languages (Smithy, Protobuf, GraphQL, OpenAPI, AsyncAPI); C, C++ and Objective-C++ leftovers (done) |
| 0.23.2 | JavaScript/TypeScript, Java, Go, C# (done) |
| 0.23.3 | Overrides of library methods and anonymous objects that read dead, every language; Dart, Groovy and Swift; values of outside types in Python, Swift, Scala and Groovy; elements of typed TypeScript collections (done) |
| next | Values still untyped in TypeScript, Python, Dart and Swift; overrides of outside bases in C++ and Rust; files with thousands of classes that take quadratic time |
| later | Verilog, Lean and Assembly leftovers; the other T3 and T4 languages, two or three at a time |

A shared-code fix that also corrects another language ships with it. An
analogue that needs its own work is written down for that language's group.

### P0: wrong or silently missing edges in common code, and safety

None. 0.22.0 fixed the items listed here for 0.21.0, and the one its round
found; what is left of the C++ construction item is P1.

### P1: other core bugs, popular frameworks, wrong opt-in facts

#### Core resolution, T1 and T2

- Python: A module-level Python name that holds a call's result is untyped
- JS/TS: TypeScript base class type arguments are not followed; TypeScript
  narrowing is not read; A TypeScript value read through a namespace import
- C++: C++ method results have no type; C++ constructions still without an
  edge; a base named through a typedef is not searched for a bare call (a
  wrong `high`)

#### Core resolution, T3 and T4

- Dart: Elements of a typed Dart collection are untyped; Calls in a Dart field
  initializer are not recorded
- Swift: Swift collections do not give their element's type

#### Frameworks and test runners: false dead code and missing entries

- PHP: Rule rows (PHP), rest; Unmarked PHP overrides of a library's
  method read dead
- Python: `--dynamic-dispatch` does not link a Python `Protocol`

#### Wrong facts in the opt-in reports

- cgg-taint-trace: JavaScript flows still missed (`else if` first)
- Channels: Mount prefixes not read

### P2: features, long tail, measurement

In this order:

- Core resolution left in T1 and T2, wrong or `high` edges first: A
  TypeScript value of an outside type binds an in-tree method by name
- Features over T1 and T2: Table read/write edges and SQL query files; the
  remaining `--externals`, SQL and channel gaps; library-caller requests;
  cgg-taint-trace cross-module calls and library-qualified selectors
- Performance: `KindTable` in the other walkers; Handler-factory pass
  leftovers; Celery `s`/`si` defeat the channel verb gate; `--dead-code` on
  `ql-codeql` runs past the 60 s cap
- Remaining T1 and T2 framework rows, then every other T3 and T4 item,
  resolution before frameworks within a language
- Detect-only, cloud, niche and P2/P3 rows, and the AI-agent SDK rows
- FFI and export markers, native-extension init rows, interface-language
  rows
- Bookkeeping and measurement: `APPS` claims, coverage disclosure, `main`
  rules, twin rows, rule tests, the framework-coverage budget, `bin/` deny
  dir, stale gap text, and the corpus measurement of Java/C#
  interface-typed receiver binding a lone in-file implementation
- Corpus additions, T1 repos first: they sharpen measurement but change no
  output

### Not ranked

- Closures and lambdas belong to the enclosing function: a standing
  decision, not work.

## Wrong or overconfident edges (fix first)

- **Cypress command calls leave no audit bucket entry.** A `cy.x()` the
  `cypress-command` pass links has no unresolved-audit record of the pass
  that bound it.
- **Per-file gating left (Scala, C).** Ruby, PHP, Dart, Elixir, Perl,
  Erlang, Haskell and C# are gated. Scala needs in-tree value imports
  (`import profile.api._` of a self-type) and package objects; C rules'
  verbs are library-prefixed and their headers arrive through SDK headers,
  so C may stay tree-scoped.
- **Durable Objects without `extends`.** JS worker rules enter only the
  default export since 0.19.2; a Durable Object class that does not
  extend `DurableObject` is not entered.
- **Mount prefixes not read.** A client's base imported from another file is
  read in Python and JS/TS only: elsewhere such a client links only by two or
  more trailing segments. Rust functions reached through `crate::` or
  `super::` in `.nest`/`.configure` are not followed. Telling two routers of
  one file apart at a mount in another file is Python and JS/TS only; in
  other languages the mount covers the whole file. The base of an
  `axios.create({ baseURL })` instance is not read. A hapi plugin object
  registered in the file that declares it gets no prefix. A Python prefix the
  caller passes (`mount(app, r, prefix)`) is not read. Where one of several
  prefixes is computed, a Python route is named by the written ones and a
  JS/TS route by its local path. A client constant holding a public host is
  dropped in Python and linked by path in JS/TS.
- **CodeIgniter 3 `routes.php`** (`$route['x'] = 'c/m'`) is not read.
- **devise-omniauth enters every public member** of the callbacks
  controller, not only provider actions.
- **Elixir `@impl` as an override.** `@impl` marks a callback but does
  not cap a dead finding as `implements-external-contract`.
- **Mojolicious test callbacks.** 0.19.2 lost 3 `high` edges into Mojo
  test callbacks (`$t->get_ok` handlers); check whether they were right.

### Found in the 0.15.1 matrix re-check (2026-12-04)

Fixtures are under `target/scratch/matrix-audit/` (local, not committed).
Some may duplicate a language bullet below in other words; merge on
first touch.

- **Haskell instance selection.** A method call binds every instance's
  method by name; import lists, `hiding` and qualified imports are read
  since 0.19.1, instance selection is not.

## Engine and cross-cutting

- **Runtime HTTP servers not yet read**: JDK `createContext` handlers
  written as lambdas, Erlang `inets` `httpd`. Third-party Django signals are
  matched by name only.
- **Include-suffix sites still read the walked path, not
  `FileFacts::root_path`/`tree_path`**: `cross_file::collect_include_defs`
  and `nearest_include_root`, `c_macro::Includes::resolve`,
  `ql_import_targets`, `narrow_copies`, and `frameworks::deploy`
  `resolve`/`resolve_ssm`. A root literally named `tests` gives no role
  (only paths below the root count since 0.19.0), so `cgg tests` alone
  loses directory roles (file-name rules still apply).
- **Partly recognised frameworks in the coverage table (downstream report,
  2026-12-04).** A framework whose routes are recognised shows no gap even
  when a second shape of the same framework (middleware, guards, filters)
  has no rule, so a machine consumer reading `seen, no rules` sees none.
  Give a rule family a list of the shapes it does not read, and report a
  framework as `recognised (partial: …)` while any is unread. NestJS's
  request pipeline (the case reported) now has a rule.

- **Base-type rows (Go).** Rules can match a Go type by its embedded types,
  but no built-in row does: add beego, revel, iris MVC and the
  grpc-go/connect-go `Unimplemented*` embeds (photoview). For gRPC every
  exported method of the service would enter, helpers included, unless
  `methods` narrows it. urfave-cli `Action` fields need a row too.
- **Java MCP SDK `SyncToolSpecification`.** A handler object constructed in
  place has no rule row here, and no corpus app uses it.
- **Closures and lambdas belong to the enclosing function (decision,
  2026-12-08).** A call inside a closure or lambda is the enclosing
  function's call; only a callback handed to a registrar gets a minted node
  (`handler_at_<line>`). PRs #34 (JS/TS callbacks) and #35 (C++ lambdas),
  which gave every closure its own node, were closed on 2026-12-23. Reopen
  only with one model for every language and a corpus A/B of what it costs
  mermaid readers.
- **Path gates for registrars.** Ungated: Jenkins `vars/*.groovy`,
  `build.zig`, Dash `layout`, GMod `GM:`, Rack/Sidekiq middleware,
  Grails. (Next.js, SvelteKit, Astro and Remix route files are file
  routers since the P0 round.)
- **Route constants not read.** A registrar path built by concatenation
  (`routes.Base + "/x"`), and a constant of another file inside a Python or
  JS/TS decorator (`@api.get(paths.USERS)`), give no route. Neither does a
  Java or Kotlin annotation constant that is inherited, in a Kotlin companion
  object, a top-level Kotlin `const`, or inside a string template. Neither
  does any constant of another file in Ruby (Sinatra `get P::USERS do`) or
  Kotlin (Ktor `get(Paths.USERS) { }`). Java registrars are unchecked.
- **Registrar capture in more plugins.** Scala, Dart, Groovy, F#, OCaml,
  Haskell, Zig, R, PowerShell, CMake capture nothing; Kotlin only lambdas;
  C# `MapGet` lambdas. Java `Ctl::m` and PHP `[$this,'m']` are done since
  the P0 round.
- **`<init>` for attribute rows.** `<init>` works only on base/method rows,
  so Kotlin `init {}`, Vaadin `@Route`, JPA and AutoMapper constructors stay
  medium findings. (Spring stereotypes and the rows in
  `rules::host_constructs` have constructor rules of their own.)
- **Client-only and sibling detect prefixes.** Narrow
  `com.amazonaws.services.lambda`, `aws-sdk*`, `org.http4s`, `socket.io-client`,
  `gorilla/*`, `Microsoft.AspNetCore`: false "seen, no rules" in 29 apps.
- **`bin/` deny dir.** Deny `bin` only when it holds no registered source, so
  Cargo `src/bin`, Dart `bin/`, dune `bin/` (ocaml.org `main.ml`) and script
  dirs are analysed.
- **Foreign-export markers.** Record cgo `//export`/`//go:wasmexport`,
  Haskell `foreign export`, Fortran `bind(c)`, Zig `export fn`, Erlang
  `-on_load`, Lean `@[export]`, Rust `unsafe(export_name=…)`.
- **Native-extension init rows.** Add a family detected by host header for
  `R_init_*` (ranger), `PyInit_*`, Ruby `Init_*` (puma), `luaopen_*`
  (Hammerspoon: 105 dead), `JNI_OnLoad`, `ERL_NIF_INIT` `load`/`upgrade`.
- **Attribute capture gaps.** Dart records only `override`/`abstract`; none
  for C/ObjC `[[…]]`, `__attribute__((constructor))`, PHP `#[\A\B]` and
  comma-grouped `#[A, B]`, JVM class annotations as containers, C#
  field/param attributes, Perl `:Path`.
- **Twin rows drift.** Scala lacks 69 and Groovy 70 of 74 Java/Kotlin ids, F#
  lacks aspnet-mvc, xunit, signalr; copy rows, add groovy to
  `IMPORT_SCOPED_ATTRIBUTES`, add a twin-comparison test (JVM, .NET, JS/TS).
- **Coverage disclosure.** A language whose rules never detect counts as covered
  (acme.sh); Unreal, Drogon, Kotest and Lapis lack rows; "detected, no entry"
  fires on client imports; parse errors unnoted.
- **Interface rows (Go).** Fill `rules::INTERFACES` for ebitengine
  (`Update/0 Draw/1 Layout/2`), go-flags (`Execute/1`), fyne renderers and
  river `Work`; consider moving the name-only `methods` of bubbletea,
  prometheus-collector and sarama there.
- **Class-level markers naming members.** Add a member filter to
  `container_attributes_for`: Haystack `@component` (`run`/`warm_up`), Swift
  attribute macros, C# `[GenerateJsonSchema]`, Rust `#[derive(Tool)]`.
- **String-named members outside PHP.** PHP `[$this, 'm']`,
  `[self::class, 'm']`, `'C@m'` and `call_user_func` are read since the
  P0 round. Still open: LlamaIndex `spec_functions = ["m"]`, Langroid
  `request = "m"`, langchainrb `define_function :m`.
- **Registrar wrappers not followed.** A wrapper that calls its parameter
  inside a closure or stores it in a struct (github-mcp-server
  `NewTool[In,Out]`), one that takes the router as a parameter
  (`function add(app, p, h)`), a method called through a Go struct field
  (`s.tools.register`), and languages other than Python, JS/TS and Go.
- **Scala owner-less methods left.** Methods of a file whose braces do not
  balance, and Scala 3 `extension`/`given` bodies and package-object members,
  still have no owner (spark 160, play 60, scastie 48, riffraff 22).
- **Duplicate external bucket records for alias calls.** Under
  `--include-external` a call through an alias in Clojure lands twice in the
  external/stdlib buckets; record it once.
- **`scripts/framework-coverage.py` has no `CGG_TOTAL_BUDGET`.** Add the
  whole-run cap every other corpus script has.
- **Detect-only or partial rows.** `jane-street-command`, `targets` sourced
  scripts, `zig-httpz`, Room migrations, Hubitat `runIn`, Temporal Java, Forge
  `addListener`, Vapor closures, `BOOST_AUTO_TEST_CASE`, ESMF, `.ino`.
- **DSL block callables.** No callable is minted for Zig `test` blocks, R
  testthat `test_that`, Pester `It` or Dart `test()`.
- **Method-name vocabulary.** Names carry no arity (Elixir `update/2`, eunit vs
  CT, ObjC `testX:`); `match_signature_methods` assumes type-first params, so
  Zig, Go, Rust, Kotlin, Swift, Scala, TS cannot use `signature_methods_for`.
- **C-family header evidence.** Count system includes of the quoted-include
  closure (Hammerspoon XCTest, flutter), widen the test-file arm (`_tests.`,
  `_unittests.`, `.cxx`), then drop the `doctest_compatibility.h` prefix.
- **`main` rules print false gaps.** Give each `methods = ["main"]` row `node:
  false` or its real marker (`EntryPoint`, `wWinMain`, `EfiMain`), or drop it.
- **More cross-language FFI links.** Link like JNI/P/Invoke: ranger `rangerCpp`
  (R↔C++), unison's 65 stubs, LeanCopilot (7), `ERL_NIF_INIT`/`#[rustler::nif]`,
  microwatt (8), ibex (18).
- **`value_refs` capability undeclared.** Set `value_refs: true` in the C, C++,
  ObjC, Swift, Dart, Scala, Lua, Zig, Erlang, Groovy, Clojure, OCaml, Haskell
  and F# plugins; all record value references.
- **Rule tests.** Fire-test every detect prefix in every import form; one
  fixture per rule shape plus negative tests for name-only and generic-base
  rules; audit coverage of the untested rule families.
- **APPS claims carry no language.** Let a claim name its language so a Swift
  twin cannot satisfy ObjC `uikit-*`/`xctest` claims, and Kotlin/Scala/Groovy/F#
  twins are checked.
- **Provider-SDK gap rows.** Add detection-only rows with gap text for `openai`,
  `anthropic`, `google.genai` and boto3 Bedrock action groups; let a rule with
  matchers print a partial gap in the coverage table.
- **`registered_by` on tool entries.** Record the registration site's enclosing
  callable as `registered_by` on the JSON framework entry so tools group by
  agent; no default edge.
- **Path and config entry points for agents.** Default-export entries for
  `src/tools/*.ts` (xmcp, Raycast); read `langgraph.json` `graphs` and
  `auth.path` `file.py:attr` entries.
- **One site, two rules where both carry evidence.** Since the P0 round
  the rule whose evidence the site's file carries wins
  (`most_specific_rule`), and a file's own marker beats evidence held
  through an Elixir `use`. A file that imports both frameworks still
  mints both entries (a Plug.Router module beside `use
  Phoenix.VerifiedRoutes`): decide by the enclosing module's own `use`s.

- **Gaps the 0.15.1 matrix re-check found.** Build-output directories
  (`_build`, `.lake`, `zig-cache`, …) are not in the walker's deny list;
  Apex externals are 0% attributed (`System.debug` is `unattributed`); F# is
  not in `OVERLOAD_ARITY_LANGS`; Fortran,
  Bash, PowerShell and CMake record no value references outside registrar
  arguments.
- **Class records are not extended for the new `super` walk.** The
  `class-bases` view refs that 0.19.1 reads for `super` in TS/JS, Dart
  and Swift do not feed `ClassDecl`, so `--dynamic-dispatch` fan-out for
  those languages is unchanged.
- **A module-level value reference that binds is still listed** as
  `value-ref-no-enclosing`. Calls are counted apart since 0.22.5.
- **Swift and Scala member chains: what stops the reading.** Type arguments
  in the middle of a chain, in Scala also a trailing closure, and members of
  several in-tree types of one name that disagree, leave the chain untyped
  (`LibIndex` could narrow them by the file's imports).
- **A Swift class of the tree derived from a UIKit class does not take the
  extensions of that class.** `class My: UILabel {}`, `extension UIView {
  func e5() {} }`, `m.e5()` with `m: My` gets no edge (a plain `UILabel`
  does, at `medium`, by `stdlib::swift_superclass`; a framework class that
  table does not list gets none). Whether a Scala extension is imported is
  not read, so its edge stays `medium`.
- **Rust symbol lookups not followed.** A `macro_rules!` with a repetition
  (`syms!(lib; f, g)` over `$($n:ident),*`), a helper function or macro of
  another file, a name from a loop over an array, and a `Library` whose type
  no declaration in the file gives (a `lazy_static!` item, `use
  crate::dl::Library`) give no edge. A lookup in a function a macro generates
  counts for dead code only.
- **Foreign symbols still not followed.** Python: a library object from
  another module (`from ._lib import lib`), from a function (`lib =
  _load()`), or a cffi API-mode `from _x import ffi, lib`. C: a name through
  a helper function or a macro's `#n`. Go `plugin.Lookup` to a Go function,
  and any use of a cgo `//export` function from outside Go. cgo calls of a
  `static inline` function of an included header. An F# `[<DllImport>]
  extern` (no callable is recorded for it). Zig `DynLib.lookup`, Swift
  `@_silgen_name`, PHP FFI, LuaJIT `ffi.C`, Ruby
  Fiddle and JNA have no edge at all; for the loaded-library ones,
  `foreign_symbols::WORDS` plus a fixture for each may be enough, since
  `externals::library_handles` already traces them.
- **A file with thousands of same-named overloads or static imports is
  quadratic to link** in the intra-file and cross-file phases, as it was in
  0.23.1: 20,000 `import static` lines take 8 s, 5,000 locals declared after
  their use 5 GB. Only generated files.
- **A Go field read as an argument is a hand-off under `--externals`.**
  `strings.ToLower(f.Value)` beside `func Value(s string) string` lists that
  function as handed to `strings`; `f` is a variable.
- **An override whose only base is `Exception`, `Enum` or `Object` stays
  `medium`**: those bases are left out of every hierarchy
  (`is_inheritable_base`). Java `class E extends Exception { @Override public
  String getMessage() { return gm(); } }` reports both; Kotlin and Scala too.
- **Overrides of an outside base in C++, Rust, Apex, QL, F# and Solidity stay
  `medium`**, and what they call is reported. C++ `override` needs the bases
  in the hierarchy (app-files-roslyn: 239 findings); a Rust `impl` of an
  outside trait proves as much as a marker does.

### `cgg::analyze` as a library: externals gaps (2026-12-14, against `f884076b`)

Found by calling `cgg::analyze` as a library. Repro fixture: a file
`app/server.py` (not under `tests/`) holding `import subprocess, fancyfw`
on two lines, `hub = fancyfw.Hub()`, `@hub.expose("/run") def run_job(p):
return subprocess.run(p["cmd"], shell=True)`, `def on_tick(e): return e`
and `hub.register(on_tick)` at module level.

Scope for every item below: cgg stays offline, deterministic and fast, and
infers nothing. Each item reports what the tree already shows (imports,
declared and propagated types, value references, test roles); none adds a
model, a guess or a per-framework knowledge base, and none names a
concept that belongs to a caller's own analysis. The default graph, the
default output size and the default run time must not change: new data is
computed only inside a pass that already runs (`--externals`,
`--dead-code`) or behind a new opt-in, and `scripts/flag-cost.py` /
`scripts/perf-compare.sh` show it.

- **`decl_start` is written for Python, TS/JS, Rust and C++ member
  macros.** Java, C#, Kotlin, PHP, Apex, Dart, Groovy, Scala and Swift
  spans already start at the first annotation (checked on probes,
  2026-12-14), so they need none. C++ `[[nodiscard]]` and other standard
  attributes are not captured as attributes at all, so they neither
  appear in `attributes` nor set `decl_start`.
- **Callback hand-offs through another object are not read.**
  `cgg_lang::externals::callback_args` reads bare and keyword-valued
  names, members of the object itself (Python, JS/TS, C#, Swift, Dart,
  Scala), method references (Java, Kotlin), C/C++ addresses, JS/TS
  `bind`, Go method values through the receiver, Scala `m _`, Ruby
  `method(:m)` and PHP callables. A member through another object
  (`hub.register(o.h)`) is not read: which callable it names is not in
  the file. Closures and lambdas written inline are not hand-offs of a
  named callable and are not listed. A name several definitions of the
  file carry is skipped. The dead-code cap was left out: `--dead-code`
  forces value references on, and the call argument already credits the
  callable, so it is never a finding there. Add the cap only for a
  language whose call arguments are not value references, with a fixture
  showing the finding.
- **The language-marker classification is not in `-t json`.** It is
  computed on demand (`cgg_core::stdlib::is_language_marker`, Python
  `language_markers`; Node exposes no attributes at all) so the default
  document does not grow. JS/TS count only the keyword markers
  (`override`, `abstract`); TypeScript has no built-in decorators.

### `cgg::analyze` as a library: more externals gaps (2026-12-16, against 0.18.1)

Found by running `cgg::analyze` with externals over 25 corpus repos and
reading the 0.18.1 facts. Same scope rule as the section above:
deterministic facts only, computed inside `--externals`, default output
unchanged.

- **Inline-closure hand-offs under `--externals`.** Consider listing a
  hand-off for an inline closure passed to an external registrar
  (`bus.on('tick', (e) => e.id)`); today inline closures are excluded by
  design. (A module-level arrow is part of the module by the closure
  model: its calls are `toplevel:invocation` roots.)
- **Member chains that cross libraries.** A chain past a member of another
  type is `unattributed`. `RECEIVER_LIBRARY_MEMBERS` lists the members that
  stay in the library; it has no Go, C# or Rust rows, so correct sites are
  lost (httptest `NewRequest(…).Header.Set`). In Python, JS/TS and Java
  a member no row lists is lost too, as is one whose real library is
  another: naming that needs per-library return types.
- **Receiver-follower gaps** (`externals/receivers.rs`): inherited-method
  attribution through a base chain, and values an in-tree class member
  declares, outside Python, JS/TS and Java (Doctrine `findOneBy` on an
  in-tree repository extending a library class): `externals/classes.rs`
  reads only those languages; loaders `LIBRARY_LOAD_APIS` does not list
  (`ffi.loadlib`); a C# fluent chain through `global::System`; Perl and
  PowerShell bindings; libloading and `NewLazyDLL` handles are not
  followed. The bindings walk costs time in TS-heavy repos with little
  output (rn-expensify +6.3% under `--externals=all`).
- **Externals classification nits.** Java/Kotlin head-segment
  classification (`com`/`org` through `knows(head)`) is coarse; Zig
  constructed symbols repeat `Ast.Ast` (`symbol_for`); PHP library names
  merge case since 0.19.2. JVM library names are the package root, which
  is coarser than the artifact. An OCaml module alias names the alias,
  not the library it stands for. Kotlin `import a.b.*` is not marked as
  a wildcard by the plugin. Nix lambda formals (~106 sites) are now
  `unattributed`: a formal holds whatever the caller passes.
- **Hand-off gaps left by 0.19.0** (`cgg_resolve::handoffs::bind` lists
  a callable only for one certain in-tree target):
  - a hand-off through a typed variable is bound only in Python, JS/TS and
    Java (not Kotlin `x::m` or a C# `x.M` method group);
  - wholesale imports (Dart unprefixed, Rust glob, Scala wildcard, C#
    `using static`, Swift module-wide) are not followed;
  - C++ fields declared only in a header are not seen as data;
  - `this.m` where `m` is inherited from another file is recorded only when
    the calling file has a callable named `m` too
    (`cgg_lang::externals`, `Through::Own`);
  - same-package Kotlin constructor references bind only at `medium`, and
    Dart cross-file constructor tear-offs not at all (a Dart construction
    resolves to nothing cross-file), so neither is listed.

- **DB connection and cursor locals left unattributed after 0.19.4.**
  Untyped parameters (pytest fixtures, mostly) are a deliberate stop.
  What remains: connections made by an in-tree wrapper with no declared
  return type (`from app import db; db.connect()`), and engines bound twice
  in one scope. Operator results: Ruby `Pathname#/` needs `Pathname`
  values followed at all (a `require` binds no name); C#/Swift/Dart
  operators on platform types (`DateTime + TimeSpan`) need those platform
  types followed first. (2026-12-18)
- **A Python standard class name is given as the library.** With no import
  naming it, `def f(self, log: "Logger"): log.info("a")` gives library
  `Logger`, and `e: Event` gives `Event`: `is_stdlib` lists class names, and
  the screen takes the head as the module (`externals.rs`, the
  `module_headed` rung). The kind (`stdlib`) is right, the name is not.
- **Dense repositories pass the 60 s cap at `--jobs 1` under load.**
  `app-eddi-quarkus` takes about 48 s of CPU under `--externals=all`, so
  `flag-cost.py` drops it on a busy host, with the 0.22.0 build as well.
- **Native and process exit gaps left after 0.19.3.** A Haskell or OCaml
  foreign declaration used from another file, and a Kotlin JVM `external` in
  a file with no `loadLibrary` call, keep the placeholder library; OCaml
  `Dl.dlsym` and a JNA `INSTANCE` used from another file are not read; a
  Groovy `c.execute()` on a variable holding the command is not counted;
  bash `eval` of a quoted multi-word assignment stays `<dynamic>`; Julia
  `run(pipeline(…))` adds an extra `<dynamic>` `run`. (2026-12-18)
- **Fields of outside types that still bind by name.** A call on a field
  keeps its `medium` in-tree guess when a Swift or Dart file imports several
  modules, none of which names the type (a Dart `show` does), when the tree
  extends the Swift type, or when an inherited field's type is imported only
  by the base class's file.
- **An outside interface implemented through an outside base.** With
  `class R extends AbstractResource`, a call on a field typed `Resource`
  reaches no `R.isReadable`: that `AbstractResource` implements `Resource`
  is known only to the library. Needs a decision: a hierarchy table, or
  the `AbstractX`/`X` naming convention at `medium`.
- **Swift and C++ receivers under `--externals`.** A Swift `import` is no
  wildcard, and C++ is not in `BINDING_LANGS`, so calls through a field of a
  library type stay unattributed, with and without `this`/`self`.
- **`--externals`: a PHP process call in another case.** `Exec('ls')` is not
  read for its program (`cgg_lang::externals` compares the name as written).

### Entry rules and taint-trace gaps (2026-12-16, against 0.18.1)

Found by tracing source-to-sink flows over intentionally vulnerable apps
and published CVEs (DSVW, Juice Shop, DVPWA, django-debug-toolbar) and a
12-repo noise corpus. The wrong fact comes first, then the rest by how
many known vulnerabilities each one hides from the tracer.

- **The callee text (or span) on every call record**, spelled as
  the tracer's `written` name, so a selector built from a site always
  matches it. Re-reading source lines instead fails for notebook cells,
  multi-line chains and tagged templates.
- **cgg-taint-trace: library-qualified selectors** for calls cgg
  attributed (`requests::get` whatever the import spelling).
- **cgg-taint-trace: option to keep test code out of return
  propagation** (a handler's tainted return flows into tests and on; 65
  such flows on netbox).
- **cgg-taint-trace JS: cross-module calls** (documented limit).
- **Handler factories returning a method value in Kotlin, Scala and
  Dart.** A factory returning a method its owner declares beside it
  (`return ctrl.handleX`, `return this.handle`) is entered since 0.19.2;
  Kotlin, Scala and Dart need registrar-argument capture first. Factories
  are N/A for C and Fortran (no closures).
- **A route listing several methods answers any method outside Python.**
  Spring `method = {RequestMethod.GET, RequestMethod.POST}` links a client's
  `DELETE`.
- **Flask-AppBuilder `route_base` is not read**, so its `@expose` paths match
  clients only by their own segments.
- **cgg-taint-trace: JavaScript flows still missed.** `else if` bodies, and a
  `return`, `throw` or loop in a branch without braces, are not executed
  (disclosed since 0.22.2); this comes first, being the commonest. The fix is
  a few lines in `exec_if` and was measured: roughly 100 more findings,
  but in one repository 54 of its 66 new ones are one false shape (a test that
  reads no file reported for a file another call on the same object read), so
  object state across recursive calls needs narrowing first. Then: an outer
  variable a function or a callback assigns (`let r; xs.forEach(v => { r = v
  }); run(r)`; prototyped, 94 findings in 3 repositories, 50 of them one false
  shape: the port of a server opened with a logger); a class field initialiser
  (`x = src()`); a rejected promise's value in `.catch`; a value a `try` body
  assigns and then replaces, read in the handler (Python too); a method of an
  in-tree class named like a container's (`reg.get("k")`; `fetch` works); a
  field set by a base class's method, or from a parameter only another caller
  supplies; a key one function puts in a module's object and another reads.
  Smaller: `do … while` may skip its body, and the initialiser of a `for (;;)`
  is not evaluated. Patches for the first two and the fixtures are in
  `target/scratch/r0222/fixtures/taint-try/`.
- **cgg-taint-trace: flows no run can take, or through opaque objects.**
  Branch conditions are ignored: a helper that adds a certificate only for
  `https` taints the plain-HTTP configuration it also returns (9 of 13 new
  findings in one repository). And an unresolved call's result carries its
  arguments: a container named after an environment variable taints its
  logs, and a query by a request's id taints the rows' count. Options in an
  object literal passed to an awaited call no longer do; options passed
  through a wrapper as a whole (`fetch(input, init)`) still do.
- **cgg-taint-trace: one origin per source selector and place.** A label
  carries no origin, so where two reads matched by one selector meet at a
  sink only the first the analysis reached is shown (documented in the
  README). An origin in `Label::Real` multiplies the label sets against
  `MAX_LABELS` (96) and changes how summaries and findings are keyed.
  Smaller: a bounded list of witnesses beside each label, and one finding
  for each at the sink.
- **cgg-taint-trace: time before the engine.** On a tree with a large
  bundled script, parsing and `augment_dynamic_edges` (about 18 s of 30 s)
  cost more than the analysis.

### SQL from host languages (user, 2026-12-19; minor release)

Status: shipped in 0.20.0 (host-language SQL text and procedure forms,
every survey language; `dev_docs/sql-host-languages.md`, *Follow-ups*).
Left for later releases:

- **SQL query files**: SQLDelight `.sq`, drift `.drift`, sqlc
  `query.sql`, HugSQL/YeSQL `-- :name`, MyBatis mapper XML. Each labelled
  statement becomes a callable linked to the host function generated or
  bound from it. This is a new reader, so a minor release.
- **Table read/write edges**: writer → reader of one table, opt-in like
  `--shared-state-edges`.
- **Database clients spawned from another language**
  (`subprocess.run(["psql", "-c", "…"])`, `exec.Command("psql", …)`) are
  not labelled: the spawn tables run only under `--externals`, so the
  default graph needs its own read of them.
- **`dynamic-sql:parameter` for OCaml `[%string …]` `%{x}` and R
  `glue_sql` `{x}` holes**: they give `dynamic-sql` without checking
  whether `x` is a parameter.
- **ActiveRecord in a file that never names it** (a controller calling
  `User.where("name = ?", n)`): follow the receiver to a model class
  whose base is `ApplicationRecord`/`ActiveRecord::Base`.
- **Swift FMDB through an in-tree `extension FMDatabase` wrapper**: the
  graph binds the wrapper, so `--externals=sql` lists no site for it (the
  function still carries `sql-call:FMDB`).
- **Class-level JVM SQL annotations** (`@NamedNativeQuery`, `@SQLDelete`
  on an entity) label the class only when it is itself a callable.

### Externals follow-ups found in 0.20.0 work (2026-12-19)

- **OCaml `open M.N` then `AES.ECB.encrypt`** is attributed to a library
  named `AES` (pre-existing).

### Follow-ups from 0.20.1 (SQL statement groups, rollup; 2026-12-20)

- **API-group corpus rule: absolute cap or share only.** A row keeps its
  API group only when at most 5% and at most 2 of its literal-text sites
  name a statement outside it. The 2-site cap removed JDBC `executeQuery`
  (5 of 572, 0.9%: DDL and `INSERT` through it) and Spring `update` (4 of
  98, 4.1%: `CREATE`); a share-only rule would keep both. Kept the cap for
  0.20.1 (fewer false labels); revisit with a per-row reading of the
  outliers.
- **Statement objects outside Python and JS/TS.** `Cx::library_statement`
  reads only the call shapes of those languages. jOOQ `Query`, Ecto
  queries and similar objects handed to a text API in other languages
  would still read as computed text; none was seen in the corpus sites
  read.
- **Spring Data JPA `@Modifying`.** A native `@Query` has no API group
  because the annotation reader does not read `@Modifying`, which marks a
  write.
- **Rolled-up JSON lists no unresolved records.** A rolled-up document
  carries `metrics.unresolved_calls` but not the records, which name
  callables the groups replaced; decide whether to map them onto groups.

### Follow-ups from 0.20.2 (2026-12-21)

- **Objective-C protocols in a header C or C++ reads too** (`#ifdef __OBJC__`,
  or C++ beside it) have no callable, so no protocol→implementation edge.
- **C++ calls and free functions in `.mm` files.** Class members are read.
  `e.run()` and `p->run()` in an `.mm` file are not recorded as C++ member
  calls, a namespace's free function keeps its bare name, and a few members
  lose their namespace where the blanked text does not parse (12 of 141 in the
  files checked).
- **Node: a non-object `options` is accepted.** `analyze(dir, 7)` and
  `analyzeSync(dir, 7)` run with defaults instead of failing.

### Requests from a library caller (2026-12-18, against 0.19.2; minor release)

- **Groovy and Scala user registrars.** Neither plugin captures registrar
  arguments, so the `registrars` of a user `[[framework]]` rule match
  nothing there.
- **`--externals`: imported receivers left after 0.19.4.** C#,
  Swift and Dart values (wildcard imports: not attributed in their own
  file either); Ruby constants and PHP static properties assigned outside
  the class body (no binding recorded); Rust `lazy_static!` and
  `OnceCell`/`OnceLock` read through `get()`; Go `var a, _ = f()`
  destructures.

### Rust: left after the 0.19.0 crate-scope work

- **Analogues in other languages.** Crate scope: Go multi-module
  `go.mod` require/replace, JS/TS workspace `package.json`
  dependencies, Maven/Gradle modules, .NET `ProjectReference`. Variant
  and optional payloads: Scala case-class patterns and `Option[T]`,
  Kotlin `when (x) { is Foo -> }`, Swift `case .foo(let x)`,
  OCaml/F#/Haskell constructors, TS discriminated unions, Java
  `Optional<T>`. Generic bounds: verify TS `<T extends Foo>`,
  Java/Kotlin `<T extends/: Foo>`, C# `where T : IFoo`, Swift `<T: P>`,
  Scala `[T <: Foo]`, Go constraints. Method-chain `let`s typed from
  declared returns and impl-level generic bounds (Rust, 0.19.1) have
  analogues in every typed language, and Lua tables need the field-type
  reading the Rust facade exemption uses.
- **A Rust macro called inside another macro's arguments has no edge.**
  `vec![one!(1)]`, `println!("{}", one!(3))` and `crate::one!(4)` link nothing
  to `one`.
- **A Rust trait's declaration reads `medium` dead when every call reaches an
  impl.** `trait W { fn emit(&self); }` with `f(j: J) { j.emit(); }` reports
  `W::emit` (0.22.2 too; more generic receivers reach their impl since
  0.22.3, so `AuditWriter::emit` in cgg is now one).
- **Rust extension-trait results on an outside type.** When two crates of a
  workspace both declare `get_db` on a trait for an outside `Context`,
  `let db = ctx.get_db().await; db.mute()` has no edge (app-robbb-serenity, 8
  sites); with one declaration it does.
- **Rust: a call on a map whose trait is implemented for `HashMap<K, V>` has no
  edge** (`self.m.gc()`), while `Vec<T>` and `Option<T>` reach their impl.
  app-pydantic-core lists 14 `py_gc_traverse` impls as `medium` dead.
- **An untyped Rust value of another crate still binds by name.** A
  `tree_sitter::Node` returned by a function of another file, or held in a
  field, still gets a `medium` edge to `cs_project::Using::kind` (439 such
  edges on cgg itself, 2,491 before 0.22.3). Typed parameters, locals, what
  their methods return, loops, patterns and closures are followed within a
  file (`plugins/rust_outside.rs`).

## Performance

- **0.22.0 takes 12.5% longer than 0.21.0 over the corpus** (median +12.2%;
  repos whose edge count hardly moved, +11.5%). The cost is spread over many
  small additions; no single cause is left.
- **Kotlin analysis costs about 20% more CPU than in 0.22.2.** At `--jobs 1`,
  app-trailblaze-koog 22.6 to 27.1 s and app-wordpress-android 17.2 to 20.7 s.
  About half is extraction (`kotlin_values.rs`: a call's arguments, property
  initializers) and 1.8 s of the first is `kotlin_types::settle`.
  `KotlinNames::build` runs three times (about 0.3 s each) and could run once.
- **`KindTable` in the other walkers.** 0.19.2 tests node kinds by kind
  id in the hot walks (about 13% of instructions on deer-flow went to
  `Node::kind`); the plugin extract walks and locals collectors still
  call `Node::kind` per node.
- **Celery `s`/`si` defeat the channel verb gate.** One-letter client
  verbs appear in nearly every file, so the 0.19.2 gate (a table applies
  only where its verbs are written) saves nothing for Celery.
- **Handler-factory pass leftovers.** After the 0.19.1 fix (minified files
  skipped, the rest read in parallel), app-wordpress and app-bamboobsc
  still spend about 0.3 s each in `resolve::handler-factories`, re-parsing
  large vendored bundles. Keeping the parsed trees would fix it, which is
  more than a patch.
- **`--dead-code` on `ql-codeql` runs past the 60 s cap** on a busy host, on
  0.21.0 too (about 86 s of CPU). Find what the time goes to.
- **C# is quadratic in the classes of one file.** 500, 1,000 and 2,000 classes
  of one line each (`class C7 : C6 { protected override void Go7() { H(); }
  void H() {} }`, a new chain every 50) take 2.3, 8.5 and 40 s; 5,000 pass
  200 s and 2.9 GB. Already so in 0.23.2.
- **A member name that thousands of classes in one file share is quadratic.**
  5,000 classes in one Dart or Kotlin file, each with `go`, and a typed
  `c.go()` for each take 7 to 13 s in `resolve::intra-file`, and 20,000 pass
  60 s; Java takes 0.7 s for 5,000. A Dart class with 5,000 mixins declaring
  one name also passes 60 s. All of it is in 0.23.2 too.
- **A Groovy class of many typed fields and methods is cubic.** 500, 1,000 and
  2,000 `S f = S.mk()` fields, each with a method, take 0.7, 6 and 47 s;
  5,000 pass 60 s and 3 GB. The time is `types::pass3` in
  `type_hints::propagate_types_with_fields`: each method lists every field's
  type. The same class in Java takes under 1 s for 1,000. So in 0.23.2 too.
- **Many classes in one Scala or Groovy file are quadratic.** 5,000 Scala
  classes and case classes take 17 s, 5,000 Groovy classes with a static
  method 13 s, and a pattern with 20,000 variables 16 s. So in 0.23.2 too.
- **A tree of 20,000 Swift types each holding a syntax error takes over a
  minute** (5,000 take 7 s, as in 0.23.2); quadratic, not found where.

## Languages and frameworks

### Python

- **A Python value made by an awaited classmethod without a declared result is
  a guess.** `s = await S.open()` with `async def open(cls): return cls()`
  reaches `S.put` by name (`medium`); with `-> "S"` it is `high`.
- **Cloud rule rows (Python).** azure-functions
  `generic_`/`kafka_`/`sql_`/`warm_up_`/dapr triggers; firebase v2 decorators;
  powertools `resolver`/`idempotent*`; dash `layout` in `register_page` modules.
- **Detect-only Python rules.** Rows for sanic, pyramid (`includeme`,
  `@view_defaults`), bottle, gradio, nicegui, panel, streamlit, airflow,
  prefect, dagster; Tornado route tuples.
- **Google ADK.** Add a `google.adk` row: `Agent(tools=,
  before_model_callback=)` keyword slots and `_run_async_impl`.
- **Microsoft Agent Framework (Python).** Add `agent_framework` rows:
  `@ai_function`/`@tool`, `Executor` + `@handler`, `@executor`, middleware
  `process` (the existing rows are C# only).
- **AG2 / AutoGen 0.2.** Add a row for `register_function`,
  `register_for_llm` and `register_reply`. The curried form
  (`register_for_llm(d)(f)`) is captured since the P0 round; only the row
  is missing.
- **AutoGen 0.4+.** Add `autogen_agentchat`/`autogen_core` rows for
  `@message_handler`/`@event`/`@rpc` and `FunctionTool`.
- **Haystack.** Add a class-marker row for `@component` (`run`, `run_async`,
  `warm_up`) and a plain tools row; needs class-level markers.
- **Semantic Kernel (Python).** Add `semantic_kernel` rows for
  `@kernel_function`, `@kernel.filter` and `add_filter` (only C#/F# rows exist).
- **smolagents, Agno, browser-use.** Add rows for `@tool`,
  `Tool.forward`/`setup`, `Toolkit` and `@tools.action`.
- **Powertools Bedrock agents.** Add `tool` to the `aws-lambda-powertools`
  resolver attributes so `BedrockAgentResolver` `@app.tool` handlers enter.
- **SSM API steps.** `aws:invokeLambdaFunction`, `aws:executeAwsApi` and
  `aws:executeAutomation` steps should become externals or links to the in-tree
  Lambda/automation; API-only SSM documents are not read at all.
- **kivy ignores KivyMD.** Add `kivymd` detect, MD and `*Behavior` bases, and
  `insert_text`/`build_config`/`build_settings`/`register_event_type`
  (app-pywallet-kivy `textfields.py:13`; MYScrcpy).
- **`py-setuptools-entrypoints` silent for pyproject-only packages.** Decode
  `setup()` entry-point strings (patch); pyproject/setup.cfg parsing is a new
  file type (minor).
- **Retire `py-context-manager`.** It duplicates the dunder roots; drop the rule
  and its APPS claims.
- **APPS claims (Python).** No app claims azure-functions, airflow, aiohttp,
  streamlit, bottle; powertools, aws-cdk, firebase, dash, litestar, scrapy,
  apscheduler, setuptools-entrypoints rest on framework or sample repos.
- **pluggy.** A marker row for `hookimpl` (llm: 20 entries).
- **modal.** Queue row for `@app.function`/`cls` and
  `@modal.method`/`enter`/`fastapi_endpoint`.
- **ray.** A `@ray.remote` row, with class decorators as containers for actors
  (Robot `@library` too).
- **luigi.** Schedule row for Task `run`/`requires`/`output`/`complete`.
- **aiogram 3, python-telegram-bot.** Network rows (`@router.message`,
  `dp.message.register`, handler constructors as registrars); repros
  remnawave-bedolaga, chatgpt_telegram_bot.
- **python-socketio, Django Channels, FastStream.** Namespace `on_*` methods,
  Channels consumer bases, FastStream `@broker.subscriber`.
- **sublime-text, nox, robot, asv, python-fire.** `*Command.run`,
  `EventListener.on_*`, `plugin_loaded`; `@nox.session`; `@keyword`; asv
  `time_*`/`mem_*`/`peakmem_*`/`track_*`; `Fire(Cls)` methods (matcher change).
- **pyuvm.** Test row: `pyuvm.test`, `uvm_*` bases, `*_phase`, `body`, `write`.
- **P3 Python frameworks.** Rows for locust, metaflow, kfp, hypothesis stateful,
  arcade/pyglet, wx, injector, kedro, Twisted, Chalice, taskiq, arq, schedule,
  Hatchet, Telethon, CherryPy, kombu, Google Pub/Sub.
- **Agent Squad, Azure AI Agents, Vertex AI Agent Engine.** Add rows
  (`agent_squad`, `azure.ai.agents`, `vertexai`); Vertex templates need
  constructed-object expansion.
- **Small Python agent frameworks.** Burr `@action`, PocketFlow
  `Node.prep/exec/post`, Griptape `@activity`, Langroid `ToolMessage.handle`,
  Marvin `@marvin.fn`, Mirascope, Letta; Atomic Agents context providers.
- **A Python callable stored outside `__init__` is external.**
  `def on(self, cb): self.cb = cb`, then `self.cb()`, has no edge, and neither
  has a field nobody in the tree passes a named function for; both read as
  `<external>::self::cb`.
- **A module-level Python name that holds a call's result is untyped in the
  functions that use it.** `_t = get("a")` or `_t: T = get("a")` at module
  level, with `def get(name) -> T`, and `def f(): _t.snap()`: no edge where two
  classes have a `snap`. The same lines inside `f`, and `_t = T()` at module
  level, are right. app-tracecat-temporal's `_proxy_load_tracker` loses five
  calls to it, so `--dead-code` lists live methods.
- **Python values that are still unknown.** No edge, or by-name candidates:
  `g.get().run()` with `class G(Generic[T])` and `g: G[A]`; `x: A | B`; an
  `Enum` member (`Col.RED.run()`); `case A() as z`; `[*xs][0]`;
  `(xs or [])[0]`; a lambda's parameter (`map(lambda x: x.run(), xs)`); the
  result of an `@overload`ed method by its arguments.
- **An attribute of a Python object whose class only its constructor's caller
  knows is a guess.** `self.x = z` with an unannotated `z` stays by name.
- **`--dynamic-dispatch` does not link a Python `Protocol` to the classes that
  have its methods without naming it.** `def b(s: Store): s.save()` with
  `class Store(Protocol)` reaches `Store.save` only, so `--dead-code` can
  report the implementation. `py_values::implementations` finds them (up to
  `--fanout-cap`) for calls type propagation leaves untyped;
  `dispatch::fanout` could use the same test.
- **Python `isinstance` is read for plain names only.** `if isinstance(self.x,
  A): self.x.run()` and `match x: case A():` leave the value unknown, and a
  type hint function (`def is_a(x) -> TypeIs[A]`) or `issubclass` tells
  nothing. Where the check fails (`else:` after `if isinstance(x, A)` with
  `x: A | B`) the other class is not derived.
- **A call directly on a value of an outside type gets no edge to a derived
  class.** `def t6(c: Client): c.fetch()` with `from ext import Client` and
  `class Mine(Client)` defining `fetch` has no edge (as in 0.23.2);
  `c.parent().fetch()` keeps the by-name one.

### JavaScript and TypeScript

- **Copied JS libraries outside vendor directories still root by name.**
  `public/js/jquery.js`, `debug/simplemde.js` and other copies outside
  `vendors/`/`third_party/` credit project callables by name from their
  top-level code. Gating minified names was tried and surfaced hundreds of
  noise findings inside the bundles; License-file evidence alone was tried
  and is noise too (about 370 new findings, nearly all inside other copied
  libraries that ship no license): findings inside copied libraries must be
  suppressed or downranked first.
- **Cloud rule rows (JS/TS).** azure-functions v4 (verbs, `generic`, `sql`,
  `warmup`, `mcpTool`, `app.hook`) behind per-file gating; firebase v2
  (`onCallGenkit`, `onTaskDispatched`, `before*`, `onObject*`, alerts).
- **React hook callbacks.** `react-hooks` stays gap-only. `useReducer`,
  `useSyncExternalStore` and `useImperativeHandle` callbacks need no
  registrar: named ones are credited by value reference, and inline ones
  belong to the component (closure model). Revisit only if a corpus repo
  shows a dead callback that is passed only to one of them.
- **Detect-only JS/TS rules.** Rows for oak (app-edrys-oak 14 routes), hono
  `openapi` and loopback `@operation`.
- **File-convention leftovers.** Nuxt `pages/`, `layouts/` and `components/`
  are `.vue` files and stay invisible; `.svelte`/`.vue`/`.astro` parsing is a
  minor release. The modules named by the `routes` function of
  `remix.config` are not read. Auto-imports of `shared/utils` and of
  `imports.dirs` are not read.
- **LangGraph.js.** Add an `@langchain/langgraph` row for `addNode`,
  `addConditionalEdges`, `task`, `entrypoint` and `createReactAgent`.
- **FastMCP TS, tmcp, mcp-use, mcp-framework servers.** Add server rows for
  `addTool({ execute })`, `server.tool({ name }, h)` and `MCPTool.execute`
  (mcp-use exists only as a client); add each to `CHANNEL_SERVERS` mcp.
- **CopilotKit.** Add an `@copilotkit` row plus registrar alias for
  `useCopilotAction`, `useFrontendTool` and `CopilotRuntime({ actions })`.
- **Google ADK TS, Genkit, Strands TS, AgentCore TS.** Rows for `FunctionTool({
  execute })`, `defineTool`/`defineFlow`, `tool({ callback })`, `addHook` and
  `invocationHandler`.
- **VoltAgent, Inngest AgentKit, MS 365 Agents, LlamaIndex.TS, A2A JS.** Add
  rows; LlamaIndex `wf.handle([ev], fn)` needs the ambiguous-verb fix.
- **react-native listeners.** Rows for
  `AppState`/`Linking`/`BackHandler.addEventListener`, `Keyboard.addListener`,
  expo `TaskManager.defineTask`; `registerComponent` gets an edge to `App`.
- **APPS claims (JS/TS).** app-edrys-oak claims `~deno-http` not `~oak`;
  app-calcom-nextjs lacks `~nextjs`; recheck ghostfolio `express`; no vue/svelte
  claim; need apps for polka, restify, hono, bullmq, electron.
- **discord.js, Telegraf/grammY, Slack Bolt JS.** discord.js
  `execute`/`on`/`once` (evobot); Telegraf/grammY `command`/`hears`/`action`,
  `on`/`use` with a filter; Bolt verbs only with a string.
- **Mongoose middleware.** `pre`/`post` closure rows and an assignment matcher
  for `schema.methods.x = fn`/`statics` (LibreChat).
- **Node schedulers and job queues.** Rows for node-cron, cron, node-schedule,
  croner, bree, agenda, pg-boss, bee-queue and `@nestjs/schedule` `addCronJob`;
  `cron.schedule` on a default import, `CronJob.from({ onTick })` (Shelf).
- **Temporal, Trigger.dev, Inngest.** TS Temporal row (`workflowsPath` exports,
  `activities` namespace), Trigger.dev `task`/`schemaTask` (calcom), Inngest
  `createFunction`.
- **commander, yargs.** `action`/`hook` rows; yargs
  `command`/`commandDir`/`exports.handler`.
- **Web extensions, Capacitor.** Detect `chrome.*.addListener` by callee head
  (darkreader); Capacitor `App.addListener('backButton', fn)`.
- **Stencil, Stimulus, Cocos Creator, Ionic.** Node-false lifecycle rows:
  Stencil `Watch`/`Listen`/`Method`, Stimulus `connect`/`*TargetConnected`,
  Cocos `onLoad`/`start`/`update`, Ionic `ionView*`.
- **Cucumber.js.** Test row for `Given`/`When`/`Then`/`Before`/`After`;
  test-classify step files.
- **P3 JS/TS rows.** GNOME Shell extensions, MikroORM, Objection, n8n, Node-RED,
  tapable, Storybook, Cypress commands, Apps Script, json-rpc-2.0, probot,
  Encore, Moleculer, Vercel/Netlify/SST handler files.
- **BeeAI, Ax, xmcp, Raycast AI tools.** Add rows; xmcp and Raycast need the
  path matcher for `src/tools/*.ts`; add each to `CHANNEL_SERVERS` mcp.
- **JS object members a later spread may overwrite stay `medium`**, and a
  module read through `import('./m').then((m) => m.top())` is linked by name
  only (every `top` of the tree, `medium`).
- **Function values nested in the module's own export are no callables.**
  In `module.exports = { api: { save: () => {…} } }`, `save` gets no node,
  because the same shape holds a framework's options (`methods`,
  `computed`). Shorthand methods there are callables and are found by path.
- **A JS/TS object member assigned again gets no edge to the new value.**
  After `api.load = stub`, `api.load()` never reaches `stub`. A reassigned
  plain name is linked to each value.
- **JS/TS registrations with an unread route on an oddly named router** are not
  entered, though the router's framework is known: `book.get(PATH, h)` of
  `const book = new Hono()`. Letting a known owner stand in for the route (as
  koa and h3 do, `verbs_need_own_router`) added one entry over 42 corpus
  repos (js-loopback `RestServer.handler_at_390`), and
  `registrar_engine::a_route_constant_of_another_file_is_read` expects the
  opposite for Express. Decide before widening it.
- **Function values held in another language's namespace are no callables**
  (fixtures, 2026-12-23; Lua tables and Python class attributes already work,
  apart from Lua's `M = { g = dep }; M.g()`). Kotlin `object Api { val save = {
  … } }`, Scala `object Api { val save = () => … }`, Swift `enum Api { static
  let save = { … } }` and a Go struct literal's `Save: func() {…}`: no node, no
  edge from `Api.save()`, and the calls in the body have no caller.
- **Some fields of JavaScript constructor functions stay untyped.** A field
  built from a class that is itself a constructor function whose methods
  other files write onto its prototype, or from a bundler's `x.default`,
  keeps the by-name reading, as do functions added with
  `Object.assign(E.prototype, {…})`.
- **A TypeScript value of an outside type binds an in-tree method by name.**
  `n.zorp()` and `n.parent().zorp()` with `n` an imported `Node` get a
  `medium` edge to the tree's only `zorp` (`import { Node } from 'ext'` beside
  `class Using { zorp() {} }`).
- **A JS/TS default import of a base through a package or a `tsconfig` path
  alias stays unknown** (anything but a relative, `/`, `@/`, `~/` or `#`
  path), so the edges through it are `medium`. Fixture: `paths`
  `{"@app/*": ["src/*"]}`, `import Base from '@app/base'`.
- **Vuex names the module path does not reach.** `mapActions` and
  `mapMutations`, `store.registerModule`, computed mutation names
  (`[SET](state) {}`), a store given `import * as actions`, and arrow actions
  written inside `export default { actions: {…} }` (no callables) make no
  edge.
- **A callback stored by a JavaScript constructor function has no edge.**
  `function R(cb) { this.cb = cb; }`, `R.prototype.go = function () {
  this.cb(); }` and `new R(done)`: nothing reaches `done`. Classes are
  linked.
- **Unused Vue component members read as live.** `.vue` templates are not
  parsed, so `vue-options` roots every `methods`/`computed`/`watch` member
  (`debounce` in app-edrys-oak has no caller). Needs `.vue` parsing to tell
  them apart.
- **Elements of a typed JavaScript collection are untyped**, and JSDoc types
  are read nowhere. `/** @param {A[]} xs */ function f(xs) { xs[0].run(); }`
  reaches every `run` at `medium`. TypeScript is done
  (`cgg_lang::ts_values`).
- **A JS/TS class expression in a minified file has no name.** Since 0.23.3
  `const C = class { … }` names its members `C.…`, but not in a file with a line
  over 2,000 bytes: `new O()` in one bundle reached every class held in an `O`
  in the others (+212,000 `medium` edges in three corpus trees). A class held in
  a variable should be reachable by its bare name only in its scope, or where
  the file exports it; the same holds for a class declared in another file
  that is not imported (`class P {}` in one file, `new P()` in another).
- **A JS/TS class expression that is assigned or returned has no name.**
  `let E: any; E = class { zip() {} }; new E().zip()` has no edge;
  `const E = class { … }` is read.
- **A bare JS/TS call to a name only another scope binds keeps its by-name
  edge.** With `export function param(ghost) {…}` in the file, `ghost()` in
  another function still reaches a `ghost` of any file at `medium`: the names a
  file binds are collected per file, not per scope (`js_scope.rs`). Reading them
  by scope needs hoisting, blocks and `catch` as well.
- **`this` calls in a class with thousands of subclasses are slow, in every
  language.** `self_call_doubts` walks the derived classes again for each call
  site. 20,000 `this.m()` calls in a class with 5,000 subclasses take 22 to 30 s
  in 0.23.1, and over 60 s when each subclass overrides the one method. One list
  per class and method, as `calls_left_below` keeps, would do.
- **TypeScript base class type arguments are not followed.**
  `class ARepo extends Repo<A> {}`, `r.find()[0].run()` reaches every `run` at
  `medium`; `r: Repo<A>` is typed.
- **A TypeScript function's own type arguments are not read or inferred.**
  `first<T>(xs: T[]): T`, `first(xs).run()` with `xs: A[]`.
- **TypeScript narrowing is not read.** `x: A | B`,
  `if (x instanceof B) x.run()` reaches both, as does a type predicate in
  `filter((x): x is A => …)`.
- **A TypeScript value read through a namespace import is untyped.**
  `import * as ns from './lib'; ns.list[0].run()` with `list: A[]`.
- **A call on a value of an intersection type has no edge.**
  `x: A & { k: number }`, `x.run()`.
- **`this.m()` in a class expression whose base comes from a bundler wrapper
  may have no edge.** `var P = B1(); var Q = class extends P { f() {
  this.alert(); } }` with `B1` a CommonJS wrapper function: the base is not
  followed through the wrapper. Before 0.23.3 such a call reached a method of a
  unique name at `high`. 86 sites in the Yarn bundle of
  app-standardnotes-inversify.
- **A TypeScript object literal passed straight to a call has no type.**
  `run({ go() { h() } })` with `run(j: Job)`: `--dead-code` lists `go` and
  `h`. The literal's type is the parameter's, which needs the callee
  resolved first. Typed variables, fields, array elements, `as`,
  `satisfies` and returned literals are read; `ReadonlyArray<Job>` and
  `Array<Job>` elements are not.

### Java

- **`guice`, `dagger`, `jackson`, Gradle rows.** Guice
  `configure`/`configureServlets`, dagger `AssistedInject`, jackson `JsonKey`
  and serializers, Gradle `@Option`/`@OptionValues`, `WorkAction`/`ValueSource`.
- **Detect-only JVM rules.** Give rows to spring-integration, camel
  (`RouteBuilder.configure`), dropwizard, vaadin, kafka-streams, vertx
  (`AbstractVerticle` `start`/`stop`) and struts (Java, Kotlin).
- **APPS claims (Java).** Claim `swing` on freeplane, drop thingsboard's
  `~aws-lambda`, claim `vertx`; find apps for akka, spring-batch, aws-lambda,
  azure/gcp functions, android-worker.
- **Quarkus MCP server.** Add an `io.quarkiverse.mcp` row for
  `@Tool`/`@Prompt`/`@Resource`/`@Complete*` (EDDI: 14 dead → 2).
- **Google ADK Java.** Add a `com.google.adk` row plus class-literal and string
  capture for `FunctionTool.create(X.class, "m")`.
- **Embabel, AgentScope.** Add rows for GOAP
  `@Action`/`@AchievesGoal`/`@Condition` and `toolkit.registerTool(obj)`
  `@Tool`s.
- **FXML handlers (minor).** Add an FXML reader so `onAction="#onLoad"` roots
  the named controller method, like C#'s `markup_kinds_for` (Java, Kotlin).
- **`akka` bases and Pekko.** Add `AbstractActorWithTimers`/`WithStash`,
  `AbstractFSM`, `AbstractPersistentActor`, `EventSourcedBehavior`,
  `DurableStateBehavior` and the `org.apache.pekko.actor` prefix (Java, Kotlin).
- **Jenkins plugins, Fabric.** Rows for `@DataBoundConstructor`/`Setter` and
  Descriptor `doCheck*`/`doFill*` (configuration-as-code), and Fabric
  `ModInitializer.onInitialize` and twins (SkyHanni).
- **Beam, Hadoop, Camunda 8, Axon, ElasticJob, PowerJob.** Add Beam
  DoFn/`PTransform.expand` (Scio twin), Hadoop `Mapper.map`/`Reducer.reduce`,
  `@JobWorker`, Axon handlers, `SimpleJob.execute`, `BasicProcessor.process`.
- **Jazzer, picocli, Thrift, Dubbo.** Add Jazzer
  `fuzzerTestOneInput`/`@FuzzTest`, picocli `@Command`/`@Option` methods, Thrift
  `Iface`/`AsyncIface`, `@DubboService` public methods.
- **Javalin, Helidon SE.** Add network rows once method-reference capture
  supports their registrars.
- **P3 JVM rows.** Spring Shell, jqwik, Velocity/Sponge listeners, Byte Buddy,
  Conductor, Telegram bots, Armeria, JobRunr, and reading Play `conf/routes`.
- **MCP Java/Kotlin SDK, langgraph4j, Spring AI Alibaba Graph.** Add server rows
  (`io.modelcontextprotocol` is client-only today; handlers need
  constructed-object expansion); add to `CHANNEL_SERVERS` mcp.
- **More Java agent SDKs.** Rows for Semantic Kernel Java
  `@DefineKernelFunction`, Spring AI `@AgentCoreInvocation`, A2A Java
  `AgentExecutor`, Solon AI `@ToolMapping`, Agents-Flex and Tools4AI `@ToolDef`.
- **Bare Java calls, and calls on `this`, `super` and `new T()`, pick overloads
  by argument count only.** `at(1)` beside `at(int)` and `at(String)` gives both
  at `medium`; `x.at(1)` picks one (`java_types/overload.rs`). Let
  `Eval::needs` take these receivers too, and measure.
- **Java `Box<?>` and raw `Box` ignore the parameter's bound.** With `class
  Box<T extends A>`, `box.get().fin()` fans out to every `fin`; the bound says
  `A`.
- **Java: a `medium` guess on a field of an outside type the tree implements
  goes to every method of the name**, not only the implementers'
  (`World::implemented`).
- **Java multi-catch parameters are untyped.** `catch (IOException |
  RuntimeException e)` leaves `log(e, "x")` at `medium` over `log(String, …)`
  and `log(Throwable, …)`.
- **Java calls on what a Kotlin, Scala or Groovy method returns go by name.**
  `s.mk().go()`, `s.getItem().go()` and `els.get(0).go()`, with `KSvc` and
  `KItem` written in Kotlin and a Java class `Decoy` that also has a `go`,
  reach `Decoy.go` at `medium` and not `KItem.go`. The same holds for Scala
  and Groovy classes; a direct call (`s.run()`) is right.
- **A Java class with a lowercase name has no bases.** The class hierarchy
  takes only names that look like types, so `static class debug_result
  implements TBase` keeps its overrides at `medium`: about 2,400 findings in
  the Thrift classes of app-storm-starter.

### Kotlin

- **Kotlin `operator` and `infix` functions are all dead-code roots.**
  Uses are recorded, `==` included, but 156 of the 394 hand-written ones in
  16 repositories have no caller and override nothing, and those sampled
  are mostly used on values cgg cannot type. Dropping the root would report
  them as dead.
- **General Kotlin lambdas and coroutine bodies.** Only registrar trailing
  lambdas are minted; other lambdas and coroutine bodies are still not callables
  (disclosed limitation).
- **APPS claims (Kotlin).** Add real Kotlin Micronaut/Quarkus and Kafka/Rabbit
  apps; re-check claims that never fire (`caliper`, `cucumber`, `guice`, `jmh`,
  `jpa-*`, `spring-context`, `testng`, …) and library-only `kotlin-okio`.
- **Clikt.** Add a cli row for `CliktCommand.run` that mints a node (ort: 65
  entries).
- **KSP, detekt.** Add KSP
  `SymbolProcessorProvider.create`/`SymbolProcessor.process`/`finish` and detekt
  Rule `visit*`/`RuleSetProvider.instance` (home-assistant, SkyHanni, ort).
- **MCP Kotlin SDK server.** Add a server row for
  `addTool`/`addPrompt`/`addResource`; trailing-lambda minting (#26) now makes
  it workable (crosspaste, burp-ai-agent).
- **Embabel, Google ADK Kotlin, A2A Kotlin.** Add rows; KSP-generated
  `generatedTools()` leaves `@Tool` with no caller.
- **Glance widgets.** Add a `GlanceAppWidget` `provideGlance`/`providePreview`
  row (app-kori-ktorclient).
- **P3 Kotlin rows.** Vert.x CoroutineVerticle, Koin annotations, Kobweb,
  http4k, Javalin Kotlin DSL, Kord; the last three need registrar and lambda
  capture.
- **Two Kotlin superclass constructor calls are not recorded**: one of an
  `object` inside a class body that runs nothing else (`sealed class State {
  object Load : State() }`; the object has no callable to call from), and
  `constructor() : super()` in a class that writes `: Base` without
  arguments. A base built only so is still reported as dead at `medium`.
- **Kotlin extension properties do not type a receiver in another file.**
  With `val Context.graph: Graph` imported from another package,
  `graph.inject(this)` fans out by name at `medium`.
- **Kotlin's implicit `it` has no type.** `all.forEach { it.f() }` with
  `val all: List<T>` binds every in-tree `f` by name at `medium`.
- **Kotlin smart casts do not type a receiver.** Inside
  `if (leftFragment is OCFileListFragment)`, `leftFragment.searchEvent` has no
  type, so a call through it has no edge (it was a guess before 0.22.3). A
  local `val l by lazy { Conn() }`, and a lazy property read without its
  object, are guesses still.
- **Java calls on what a Kotlin companion returns are unresolved.**
  `Builder.forSite(1).build()` in Java reaches `forSite`, not `build`.
- **A Kotlin type body closed on its last member's line**
  (`class X : A() {` … `val a = B() }`) is still misparsed under some
  headers, and its members have no owner. A top-level `object` in that form
  is repaired (`misparsed_object`). Rare: 6 of the corpus's 15,145 `.kt`
  files outside groovy-gradle and rust-bat still have a top-level error, all
  in app-utaformatix-kotlinjs.
- **Kotlin smart casts do not type a receiver.** `when (item) { is
  Item.ListPreference<*> -> item.internalSet(v) }` binds nothing when two
  subclasses of the declared type have the member
  (`candidates-in-other-files`; app-mihon-android, `PreferenceItem.kt`).
- **A by-name guess for a Kotlin value whose type is not read can still be a
  nested class's member**, at `medium`: `(x as Iterator<Int>).raw()`,
  `map.forEach { e -> e.raw() }`, and `raw()` in `fun Iterator<Int>.ext()`
  reach `raw` of an in-tree `T.Iterator` or `T.Entry`.
- **A Kotlin enum constant is no receiver.** `K.B.inner()` and
  `K.valueOf("A").act()` are unresolved
  (`enum class K { A, B; fun inner() {}; fun act() {} }`).
- **A Kotlin class whose base is a function type has no base**
  (`class T(…) : () -> T.Result { override fun invoke() … }`): `invoke` stays
  `medium`.

### C\#

- **Serialization and MVVM rows.** Add System.Text.Json/Newtonsoft/XML hooks,
  `IRecipient<T>.Receive`, `ObservableRecipient` `OnActivated`/`OnDeactivated`,
  and `[ObservableProperty]` `On<Name>Changed`/`Changing` partial hooks.
- **Razor `@code` blocks.** Parse `.razor` `@code` (eShop), and give them the
  `@using`s of `_Imports.razor`;
  `blazor-lifecycle` states the gap in its coverage text meanwhile.
- **Serverless and messaging rows (C#).** aws-lambda, azure-functions
  Durable/middleware, masstransit, quartz listeners, hangfire filters, Godot 3
  `godot-rpc`, DNNE `Export`.
- **APPS claims (C#).** Real apps for `wcf`, `azure-functions`,
  `blazor-jsinterop`, `dotnet-ffi-export`, `godot-rpc`, `aws-lambda`, UI rules,
  `gcp-functions`; move serialization/benchmark/xunit-data claims to apps.
- **WinUI 3/UWP.** Add a lifecycle row (Files: 49 entries).
- **GraphQL.NET, Hot Chocolate.** Add GraphQL.NET (`ObjectGraphType`
  constructors hold resolvers; Squidex 56) and Hot Chocolate
  `[QueryType]`/`[ExtendObjectType]` containers and `ObjectType<T>.Configure`.
- **Discord bots (C#).** Detect-gated network row for
  `Discord.Interactions`/`Discord.Commands`/`DSharpPlus`
  `[SlashCommand]`/`[Command]` (SysBot.NET: 81).
- **Microsoft 365 Agents SDK.** Add `Microsoft.Agents.Builder` rows for
  `[MessageRoute]`, `*Route` and `OnActivity`.
- **Dapr .NET, Wolverine, Coravel.** Dapr `[Topic]`/`Actor`/`Workflow` (OpenMU),
  Wolverine `*Handler`/`*Consumer`/`[WolverineHandler]`, Coravel
  `IInvocable.Invoke`/`IListener<T>.HandleAsync` (dasblog-core).
- **P2 C# rows.** PowerShell cmdlets, Autofac/Ninject, Revit, Prism, AutoMapper,
  BepInEx, Xamarin.Forms, Marten, Carter, ServiceStack; TUnit waits until NUnit
  `Test` stops claiming it.
- **P3 C# rows.** Stride, CliFx, Cocona, MEF, Excel-DNA, Temporal .NET, Elsa,
  MagicOnion, Brighter, KafkaFlow, Proto.Actor, SlimMessageBus,
  protobuf-net.Grpc, Telegram.Bot.
- **A2A .NET, CSharpToJsonSchema, AutoGen .NET, LlmTornado, BotSharp.** Add
  rows; `[GenerateJsonSchema]` needs the class-marker matcher, and AutoGen
  `[Function]` collides with Azure Functions.
- **EF fluent chains and untyped lambdas (externals).** Attribute C# EF fluent
  chains and untyped lambda parameters under `--externals`.
- **C# property uses in `.razor` and XAML markup are not read.** An accessor
  used only there (`@Total` in a component, `{Binding Total}`), or only by
  a tag helper string (`asp-for="Input.Email"`), stays a `medium` dead
  finding; `deadcode/properties.rs` sees C# files and Razor views only.
- **C# type arity is ignored.** `T` and `T<U>` of one namespace are one
  name; a call on either binds both, at `medium` (never `high`). Rare: 675
  of 241,952 call sites with an edge over 18 repositories, 536 of them in
  one, where `class Part : ContentPart<R>` inherits `Store` and `Retrieve`
  overloads from both `ContentPart<R>` and `ContentPart`, so arity alone
  would not pick. A fix needs the arity in the path keys of
  `cs_types::Type`, in every written type that loses its `<…>` (fields,
  constructions, `out`/`foreach` types) and in the qualified names.
  `FileFacts::generic_types` already says which types have parameters.
- **C# receivers still untyped.** A lambda typed by the delegate it is
  assigned to (`Action<Foo> h = x => x.Run(); act = x => x.Run();`) or by a
  constructor's parameter; overloads told apart by argument type
  (`G(1)` / `G("a")` returning two types); `Enumerable.Range(…).Select(i =>
  foos[i])`; an extension method of an enum is `medium`.

### Go

- **Go handlers built by a call in a struct field.** `RunE: newRun(opts)`,
  where `newRun` returns the handler, enters nothing (`handler_factories`
  reads such a factory for registrar calls only). A command's entry could
  also carry its `Use` string as the route.
- **iris and machinery can enumerate.** iris verbs/`Party`/`Done`/`OnErrorCode`
  (app-kubepi-iris: 199); machinery `RegisterTask`/`RegisterPeriodicTask` with
  `literal_value` descent; Buffalo `Resource` later.
- **APPS claims (Go).** Check photoprism's gorilla-mux/chi claims for false
  ones; claim go-testing, grpc-go, urfave-cli, grpc-gateway on real apps; move
  aws-lambda-go/temporal/hertz/fiber/asynq off example repos.
- **P2 Go rows.** ginkgo `Describe`/`It`/`BeforeEach` closures, bun hooks,
  go-nsq `HandleMessage`, gocron v2 `NewTask`, `huma.Get`/`Register`, gcp-pubsub
  `sub.Receive(ctx, fn)`, slack socketmode handlers.
- **fantasy.** Add a `charm.land/fantasy` `NewAgentTool` row (crush: 38
  entries).
- **LangChainGo.** Add `rules::INTERFACES` rows for `tools.Tool`
  (Name/Description/Call) and `callbacks.Handler`.
- **Genkit Go, ADK Go.** Add rows for `DefineTool`/`DefineFlow` and
  `functiontool.New` (needs a built-in path verb).
- **kong, mage.** Add kong `cmd:""` tagged fields and `Run`/`Before*`/`After*`
  (crossplane), and exported functions of `//go:build mage` files.
- **connect-go, twirp, go-zero, gogf, kitex.** Network rows for type-handed
  services and struct-field routes.
- **P3 Go rows.** uber-fx/dig, godog, cloudevents, gofr, Encore `//encore:api`,
  telebot, Dapr, Cadence.
- **Small Go tool APIs.** Add rows for anthropic-sdk-go toolrunner,
  trpc-agent-go, mcp-golang, go-mcp, openai-agents-go and langgraphgo.
- **Go generics, what is left.** No edge or a guess by name for: a constraint
  that is a map or slice (`func Keys[M ~map[K]V, K comparable, V any](m M) []V`,
  then `Keys(m)[0].Run()`), a range over a plain
  `func(yield func(*Item) bool)`, `sync.OnceValue(f)()`, a conversion to a
  type parameter (`T(x).M()`), a method on a typed constant.
- **What a dependency calls is judged by name only.** A method `Write` counts
  as `io.Writer`'s for a value given to `fmt.Sprintf` whatever its signature
  (thrift's `Write(oprot)` in app-cozestudio-eino), so some truly dead
  generated methods are `low`.

### Rust

- **Rule rows (Rust).** cloudflare-workers Router verbs and `DurableObject`
  hooks, actix-actor hooks, std traits (`IMPLICIT_RUST_TRAITS`), axum
  fallback/middleware registrars, actix-web `configure`/`from_fn`.
- **Detect-only Rust rules a row can enumerate.** poem `#[handler]`/`#[oai]` and
  registrars; iron verbs, middleware and `Handler`; gotham `to`/`to_async`/…
  (app-concordium-gotham); tide after receiver-chain routes.
- **APPS claims (Rust).** Claim salvo, async-graphql, juniper, actix-actor,
  shuttle, rmcp, rtic, embedded-rt, lambda-runtime, cargo-bench, poem on real
  apps (RS-Key and microgroove for embedded-rt/rtic, qdrant for tonic).
- **criterion and iai groups.** Capture identifiers in `criterion_group!(g, f1,
  f2)` and `library_benchmark_group!` as bench entries.
- **RPC trait services, warp.** Fan a trait attribute out to impl methods
  (jsonrpsee `<Trait>Server`, tarpc, restate; helios); add warp
  `and_then`/`map`/`then` gated to warp files (reacher).
- **ADK-Rust.** Add rows for `#[tool]`, `impl Tool { execute }` and `impl Agent
  { run }`.
- **graph-flow (rs-graph-llm).** Add an `impl Task { run }` row (qbit: 8
  recovered).
- **Swiftide.** Add a row plus a `#[derive(Tool)]` matcher (kwaak: 7 dead).
- **mistral.rs, rust-mcp-sdk, pmcp.** Add rows; `with_tool_callback` needs
  `Arc::new` peeling in registrar args.
- **sea-orm, loco-rs, apalis, kameo, ractor.** Add sea-orm hooks/migrations
  (svix), loco-rs `BackgroundWorker`/`Task`/`Hooks`/`Initializer`
  (connect-killer), apalis `build_fn` (stump), kameo/ractor actor hooks.
- **linkme, inventory, nih-plug, Zed extensions, cucumber-rs.** Add rows
  (superposition for Zed).
- **P3 Rust rows.** relm4, ggez, extism-pdk, googletest, spin, matrix-sdk,
  socketioxide, `proptest!`/`fuzz_target!` bodies.
- **AutoAgents, langchain-rust, ollama-rs, swarms-rs, turbomcp.** Add rows.

### Ruby

- **Rule rows (Ruby).** minitest `SystemTestCase`, sinatra
  `before`/`after`/`not_found`/`error`, `helper_method`, an `actionmailer`
  row; block forms need DSL block callables.
- **APPS claims (Ruby).** Move grape to barong (Gemfile detection has
  landed); find a Ruby gcp-functions app and claims for rspec, rake, puma,
  rack.
- **Queue consumers and schedulers (Ruby).** Shoryuken/SuckerPunch/Faktory
  `perform`, Hutch/Racecar `process`, Que `run`, Resque `self.perform`, Karafka
  `consume`, Sneakers `work`, rufus/clockwork `every` (huginn).
- **Ruby file names.** Add Fastfile, Dangerfile, Podfile, Vagrantfile, Capfile,
  Guardfile, Thorfile, `.thor`, `.jbuilder` to the plugin table (patch), then a
  fastlane `lane` rule.
- **fast-mcp, ai-agents, ActiveAgent, langchainrb.** Add rows for `Tool#call`,
  `Resource#content`, `perform` and `define_function :m`.
- **gRPC Ruby and gruf.** Row over generated `X::Service` subclasses once
  qualified bases work (ubicloud csi: 42 entries).
- **Cucumber Ruby, dry-cli, Sequel.** `Given`/`When`/`Then`/`Before` in
  `features/step_definitions/`, `Dry::CLI::Command#call`, `Sequel::Model` hooks
  (ubicloud).
- **P3 Ruby rows.** Liquid tags, maintenance_tasks, Avo, RuboCop cops,
  discordrb, Lita, Gosu, AASM, GLI.
- **Raix.** Add a node-only row.
- **Unrouted Rails actions: what keeps an entry.** An action no route reaches
  keeps its entry when a macro of the routes file is defined in a module of
  the tree, even one that only wraps its block (`def authenticate(role, &)`;
  app-rubyevents-rubyllm `Events::UpcomingController#index`), or when the
  controller mixes in a gem's module directly. A method in `class << self`
  of a controller (`class << self; def index; end; end`) still reads as an
  action: the Ruby plugin records it as an instance method.
- **Ruby values cgg does not type.** `ruby_types` types locals, instance
  variables, constants, attributes and results by what they are built
  with. Not read: an element of a hash or array (html2rss-web's
  `in_flight[key].wait`, so `InFlight#wait` stays a finding), a class
  passed as an argument and constructed there (diaspora's
  `stream_responder(Stream::Public)` with `stream_klass.new`, so ten
  `Stream::*#title` findings stay), a block parameter
  (`items.each { |i| i.go }`), a keyword's default (`def f(a: Foo.new)`),
  and a controller's instance variable read in its view.
- **A Ruby ternary of one class is unknown.** After
  `x = f ? A.new : A.new`, `x.run` has no edge when two classes have a
  `run`, though both sides agree; the `if`/`else` form is read.
- **`self.helper` in a Ruby module is `medium`.** With
  `module A; include B; def go; self.helper; end; end`, `helper` binds
  `B::helper` at `high` and `self.helper` at `medium`.
- **`rescue Lib::Error => e; e.code` is `medium` in Ruby.** PHP's `catch`
  variable is typed; Ruby's rescue variable is not.
- **An engine's routes block sets the engine for the rest of the file.**
  After `Avo::Engine.routes.draw do … end`, later routes of the same file
  look their controller up in `Avo::` first (app-canine-mcpruby); with an
  `Avo::PostsController` that has methods, `resources :posts` binds to it.
  `rails_routes.rs` `call()` never restores `self.engine`.
- **`public :x` is matched by name.** Any class publishing an inherited `edit`
  keeps every private `edit` a route names. Tie it to the class's bases.
- **Grape mount prefixes.** `mount Admin::Base => '/admin'`, `prefix :api` and
  `version 'v2', using: :path` are not joined: app-barong-grape's
  `post("/users/role")` is served at `/api/v2/admin/users/role`.
- **Rails routes with a computed path.** `PATHS.each { |p| get p, to:
  'home#index' }` draws no entry though the action is known
  (app-rails-mastodon `config/routes/web_app.rb`).
- **A Ruby callback symbol credits every method of its name.** In a dead-code
  run `before_action :set_post` in one controller marks an unused private
  `set_post` of another as called from the top level, and so do the values
  of `only:`, `except:` and `on:` (`after_commit :ping, on: :create` keeps
  any class's `create`). Unrouted actions thus lose their entry but are
  seldom reported. The symbol names a method of its own class.
- **Sinatra `route :get, "/x" do`** (sinatra-contrib's MultiRoute) is no
  entry.
- **A bare or `self.` call reaches both the class method and the instance
  method of one name.** `def self.b`, `def b`, `def self.t; b; end` gives two
  `medium` edges, as JS/TS did.

### PHP

- **PHP/C# tool registrations.** Route a PHP tool by the name set earlier
  in a chain (Prism `Tool::as('w')->…->using(fn)`); enter C#
  `Create(_svc.M)`, `MapGrpcService<T>()`.
- **Rule rows (PHP), rest.** Eloquent relations, scopes and accessors;
  Laravel `ValidationRule` and `CastsAttributes`; Twig extensions; handlers
  named in a subscriber's list; namespaced function strings (`'App\fn'`) as
  WordPress callbacks.
- **Drupal files are skipped (minor).** Read `.module`, `.install`, `.theme`,
  `.profile`, `.engine` and `<?php` `.inc` files as PHP so procedural Drupal
  hooks enter the graph.
- **Detect-only PHP rules a row can enumerate.** drupal `#[Hook]` and
  form/block/queue bases, yii `action*`/`run`, slim verbs with `'C:m'` decode,
  cakephp bases, magento `execute`, swoole `on`/`tick`/`after`.
- **APPS claims (PHP).** Find real apps for `symfony-messenger`, `codeigniter`,
  `magento`, Bref, Functions Framework; claim `laravel-events` on monica; drop
  the `~wordpress`/`~cakephp`/`~phpunit` false-detection claims.
- **Neuron AI.** Add a `NeuronAI` row, and confirm `mcp-php`
  `withTool([C::class, 'm'])` mints an edge, not only a node.
- **laminas-mvc/mezzio, typo3 extbase, ratchet, drush.** Add the four rows.
- **Temporal PHP.** Queue row for `WorkflowMethod`, `SignalMethod`,
  `QueryMethod`, `UpdateMethod`, `ActivityMethod` (needs class attributes).
- **codeception.** Class-name suffix matcher for `*Cest` (humhub).
- **P3 PHP rows.** phpbench, joomla, php-amqplib/enqueue, spiral, phalcon,
  prestashop, moodle, mediawiki, lighthouse, phpstan/psalm rules.
- **LLPhant.** Add a matcher for `new FunctionInfo('m', $obj)`.
- **Trait methods of tool classes.** Root trait methods a tool class uses when
  the using class matches a base-type rule (relaticle).
- **PHP values no declaration types.** The one in-tree method of a name also
  catches calls on what a library call returns
  (`$response = $this->client->request(…); $response->getStatusCode()`,
  `$r = Response::create()`, a `foreach` item). A receiver whose class is
  named and outside the tree is refused. The rest cannot be refused without
  losing true edges: sampled receivers assigned from calls were mostly
  in-tree objects (Eloquent models, container lookups).
- **A PHP trait calling a method it does not declare.** `trait T { function
  go() { $this->hook(); } }` with `hook` in two classes using `T` stays
  unresolved; each user's `hook` could get a `medium` edge.
- **PHP global class aliases.** `use Queue; Queue::fake()` names a Laravel
  facade alias registered at run time. It is read as a class outside the
  tree; in `php-laravel` itself the facade is in the tree.
- **Unmarked PHP overrides of a library's method read dead.** A method of a
  class whose base is outside the tree (`UserController::options` over Yii's
  `Controller`) may be the library's hook, and is a `medium` finding with
  nothing saying so. One marked `#[\Override]` is `low`; almost none are. The
  source cannot show which others are hooks: 958 of 2,268 PHP findings in
  app-humhub-yii have an outside base, 356 of 576 in app-monica-laravel,
  1,574 of 3,144 in app-passbolt-cakephp, 2,697 of 6,131 in php-laravel, and
  many are plain helpers. Giving them the `implements-external-contract`
  note Python methods get changes no confidence, but a test records the
  decision against it (`php_override_attribute_matches_in_any_spelling`,
  "not hooks by mere membership"). Needs a decision, or rule rows.

### Scala

- **Effect-app `run` is unrooted.** Add cli rows for cats-effect
  `IOApp`/`IOApp.Simple`/`ResourceApp` and ZIO `ZIOAppDefault`/`ZIOApp` (`run`),
  and feral `IOLambda` in `aws-lambda` (watchlistarr: 98 to 43 candidates).
- **Detect-only Scala rules a row can enumerate.** akka classic actor bases and
  hooks, play-mvc controllers/filters/modules (record Scala visibility), specs2
  `def is`, ScalaTest fixtures, Spark listeners `on*`.
- **Scala extractors held in a value.** `val P = new Gen(…)` then
  `case P(x)` does not reach `Gen.unapply`, which is still reported dead.
- **APPS claims.** Claim akka/play-mvc/scalatest on app-riffraff-play,
  app-jobserver-spark, app-watchlistarr-http4s and app-facto-specs2 where they
  fire; add an app for the Scala serverless rows.
- **Finagle, Finatra, TwitterServer.** Network row for Service/Filter `apply`,
  `configureHttp`/`configureThrift`, `setup`/`warmup`/`modules` (the-algorithm:
  151 entries, +368 with a Scala guice row).
- **MUnit, Scalatra, Tapir, ZIO HTTP.** Hook rows (MUnit, `ScalatraBootstrap`
  `init`/`destroy`); class-body route bodies (gitbucket's 349 routes) need
  class-body callables.
- **Beam/Scio, Akka/Pekko GraphStage, sbt AutoPlugin.** Rows for Beam
  `@ProcessElement`…, GraphStage `createLogic`/`onPush`/`onPull` (with Java
  twin), AutoPlugin `trigger`/`requires`/`projectSettings` (nussknacker 12).
- **P3 Scala rows.** Cask `@cask.*` without an import, weaver-test, Scalafix
  rules, ScalaFX/Scala Swing, Scala Temporal, Mill build files.
- **sttp-ai.** Add a row for `@description` trait methods via
  `AgentTools.derive[T]`.
- **chimp, llm4s.** Add entry-only rows for `tool[…].handle(i => …)` and
  `ToolBuilder`/`ToolRegistry`; needs Scala registrar capture.
- **Scala patterns over a value of generic type.** A variable of `case
  Gen(v)`, whose parameter is `Gen`'s type parameter, and a pattern over a
  value whose type the file does not write (`other() match { case (a, b) =>
  … }` with `other` in another file) have no type.
- **A Scala alias a class inherits is not followed** (`type Self = Foo` in a
  base, used in a subclass), nor is an alias of a tuple taken apart by a
  pattern.
- **A Scala class's own field copied from a chain is untyped** (`val st =
  s.store.log` in the class body, used in a method), as are a copy made by
  `l = s.store.log` in a `for` and one through `if`/`else`.
- **Two Scala classes of one name whose fields share a name but not a type**
  leave a chain through that field at `medium`, and so does a member type
  written with a lowercase path (`val i: a.Impl`).
- **tree-sitter-scala misreads `$"col"` interpolators** followed by a
  chained call (Spark column syntax) and can swallow the rest of the class
  into the method. Report it upstream with the fixture in `value_types.rs`
  (`misread`).
- **tree-sitter-scala misreads `${$(x)}` in an interpolated string**, and what
  follows on the line is lost (`FMClassificationModel.toString` in spark: three
  calls). Same family as the `$"col"` bullet.
- **Calling a value whose class has `apply` reaches no `apply`.** `val f = new
  F; f(1)` has no edge to `F.apply`.
- **A bare call goes to an outer object's method before an inherited one.** In
  `object O { def go = 1; trait T { def go: Int }; class I extends T { def r =
  go } }`, the inherited `T.go` should win.
- **A Scala placeholder lambda's `_` has no type.** `xs.map(_.go(1))` and
  `xs map (_.go(1))` with `xs: Seq[A]` have no edge where two classes have a
  `go`; `xs map { x => x.go(1) }` reaches both at `medium`.
- **Scala and Groovy: some values of an outside type still bind by name.**
  In Scala, one that is a member of a class of the tree (`h.pool.zorp()`
  with `class Hold(val pool: ExecutorService)`), one whose type is written
  by its full path (`n: java.io.File`), and a call with arguments in the
  chain (`n.lookup("x").zorp()`, which may hand back an object of the tree).
  In Groovy, a member the library may hand an object of the tree out of
  (`stdlib::hands_out_held`), a raw `List` and an `Object`. Fixture: `import
  ext.lib.Node`, `class Hold(val nd: Node)`, `def b(h: Hold) =
  h.nd.zorp()`.

### Swift

- **UIKit, AppKit and WatchKit hooks.** Scene/view-controller hooks
  (`scene(_:willConnectTo:)`, `viewIsAppearing`, `prepare(for:sender:)`),
  WatchKit `awake`, delegate names (`windowWillClose`) in base-typed rows.
- **A Swift raw identifier with a `"` or `\` in it is not read** as a function
  name; one with spaces is.
- **`vapor` route verbs.** `use:` handlers enter since 0.19.2; accept a
  trailing-closure route too (it is minted but not entered), and never a
  capitalised receiver (`Cache.get("k", use: f)` enters `f`; cache
  `put(app:…)` false entries).
- **`aws-lambda` (Swift) and conformances in an extension.** A handler
  protocol adopted in an extension that does not hold `handle` is not seen.
  No corpus repository uses AWSLambdaRuntime: the row is tested on fixtures
  and checked against the runtime's 3.0.5 source only.
- **`xctest` and Quick.** Add `invokeTest` and `record(_:)` to Swift and ObjC
  xctest, and a `quick` row (`QuickSpec`, `AsyncSpec`; `spec`).
- **`combine` and `swiftui` hook rows.** Combine `receive`/`request`/`cancel`
  (node false); SwiftUI representables, `ViewModifier`, `ButtonStyle`, `Layout`…
  (CodeEdit ~70); `var body` needs bases in `property_reads.rs`.
- **gRPC Swift servers.** Rows for v2 `registerMethods` and v1 `*AsyncProvider`
  (base patterns).
- **swift-openapi-generator, service-lifecycle, Hummingbird.** After extension
  bases: `APIProtocol` handlers (not generated `Client`), `Service.run`,
  `RouterMiddleware.handle`, `ResponseGenerator.response`.
- **SwiftMCP, Swarm.** Attributes are captured on functions and types: add
  SwiftMCP and Swarm rows.
- **APPS claims.** Add a Swift Lambda app; claim `~swiftui` on
  app-codeedit-combine; move UIKit claims off swift-alamofire (a library) and
  rust-bat.
- **SpriteKit/GameplayKit/SceneKit.** Lifecycle row (`didMove`, `update`,
  `didBegin`, `GKState.didEnter`) with an ObjC twin.
- **Composable Architecture.** Row for legacy `: Reducer` with `reduce(into:)`;
  the `@Reducer` macro conformance and `var body` need more.
- **P3 Swift rows.** GRDB record hooks, SwiftPM plugins and macro plugins.
- **MCP Swift SDK.** Add an entries-only row (iMCP).
- **Swift locals typed by an outside chain still bind by name.** `let k =
  n.kid(); k.zorp()` and `func g(f: () -> Node) { f().zorp() }` beside
  `class Using { func zorp() {} }`, with `Node` imported, get a `medium` edge
  to `Using.zorp`; `n.kid().zorp()` gets none. The same for an element
  (`ns.first!.zorp()` with `ns: [Node]`).
- **Swift collections do not give their element's type.** `for x in xs {
  x.run() }`, `xs[0].run()` and `xs.forEach { $0.run() }` with `xs: [Alpha]`
  bind by name (`medium`, every `run`); the closure gets no edge. Python,
  Java and C# read these.

### Objective-C

- **Objective-C++ gaps in C++ code.** The Objective-C grammar drops the calls
  in a body with a range-`for`, in a function headed `API_AVAILABLE(…)`, and
  of a template (`tf<int>()`). Two functions of one name in different
  namespaces of one `.mm` file leave a bare call without an edge
  (`ambiguous-in-file`), since namespaces are not looked up there. `new T(…)`
  and calls through C++ objects in a `.mm` file give no edge, so `--dead-code`
  lists constructors and members only such code uses (flutter's
  `CommandBufferMTL`).
- **UIKit and Cocoa delegate rows.** Add the UIScene set, view-controller hooks
  and delegate keywords, requiring a `:` for short keywords (prototype: Monal
  1,123 to 986, Hammerspoon 3,759 to 3,532).
- **`cocoa-delegate` is not gated on a base.** `xctest` now needs an
  `XCTestCase` base and short delegate keywords need a `:`. A class wired to
  its delegate in a nib adopts no protocol (app-sequelace-appkit
  `SPTableInfo`), so gating the delegate row on one makes false dead code.
- **ObjC React Native macros that still record a parse error.**
  `RCT_CUSTOM_VIEW_PROPERTY(…) { … }`, `RCT_EXTERN_MODULE` and
  `RCT_EXTERN_METHOD`. Some `.mm` modules (`RCTBootSplash.mm`,
  `ReactNativeBackgroundTask.mm` in app-rn-expensify) still do, too.
- **NSObject runtime methods.** Foundation row: `+load` (class method only),
  `description`, `debugDescription`, `hash`, `isEqual:`, KVO hooks; move
  `dealloc` there (Hammerspoon: load 37, description 22).
- **AppKit apps miss two rules.** Add `<AppKit`/`AppKit`, `<Cocoa`/`Cocoa` and
  `WebKit` to `objc-selector`, and AppKit/WebKit to `objc-main`.
- **Cordova and Flutter plugins.** Cordova `-(void)x:(CDVInvokedUrlCommand*)`
  actions (wildcard `signature_methods_for`); Flutter `registerWithRegistrar`,
  `handleMethodCall`, `onListen`.
- **App extension principals.** Gated rows for `didReceiveNotificationRequest`,
  `startTunnel…`, `didSelectPost` (Monal 5).
- **CallKit and Foundation subclass hooks.** CallKit `providerDidReset`
  (`provider:` after bases; Monal 7), NSURLProtocol, NSOperation
  `isExecuting`/`isFinished`, NSValueTransformer rows.
- **Swift and Objective-C: what is still not linked.** `NS_SWIFT_NAME`
  and `NS_REFINED_FOR_SWIFT` names; Objective-C properties and enum
  functions used from Swift; a Swift member chain through an Objective-C
  result (`Kit.shared().go()` binds `shared` only); `#selector` of an
  Objective-C method; Swift protocols marked `@objc` adopted by an
  Objective-C class; a bare `kit.go()` on a stored property is `medium`,
  since a local could hide it (`self.kit.go()` is `high`).
- **Objective-C `id v = [Store new]; [v log];`** is not typed by its
  initializer: every class's `log` binds at `medium`.
- **Objective-C dot syntax runs accessors.** `obj.name = x` and `obj.name` have
  no edge to a hand-written `setName:` or `name`, with or without
  `--property-edges`.
- **Objective-C messages to an unknown receiver** with more same-first-keyword
  candidates than `--fanout-cap` are refused before the whole selector narrows
  them.
- **P3 ObjC rows.** Metal/SpriteKit, Mantle/YYModel/MJExtension/JSONModel hooks.
- **An Objective-C message to a Foundation class does not reach the Swift
  extension of its bridged name.** `[NSBundle.mainBundle
  checkForNewVersionWithIsFromMenuCheck:x]` with `extension Bundle { @objc func
  checkForNewVersion(isFromMenuCheck: Bool) }` gets no edge: `NSBundle` is
  `Bundle` in Swift, and the receiver is a property read. In
  app-sequelace-appkit this leaves live code (`GitHubReleaseManager.checkRelease`
  and what it calls) among the `medium` dead findings.
- **Objective-C `self` messages count Swift overrides in test targets.** A
  `[self queryString:]` in a class that only Swift test classes override is
  `medium` with the tests' methods beside it, as with Objective-C test
  classes. In app-sequelace-appkit that is 53 calls that were `high`.

### C++

- **libcxx → libcxxabi `std::terminate` lost.** Component scoping (0.17.1)
  refuses the by-name binding between the two separately licensed libraries
  (0.17.1 A/B); decide whether to recognise the pair or accept the loss.
- **C++ classes behind contested aliases.** A type alias that two `#if`
  branches write differently (`memory_buf_t` in spdlog) types nothing.
- **C++ constructions still without an edge.** Implicit constructors (there
  is no node to point at), a class's members constructed by its own
  constructor, and `return {5};`. A copy or move constructor stays among the
  candidates of a one-argument construction whose argument is no constant, and
  of `T(3)` and `new T(3)`, so those are `medium`. `explicit` constructors are
  not ruled out for `T x = 3;`.
- **doctest `TEST_CASE_CLASS`** is not entered. It stands in a class body,
  where the grammar reads `MACRO("name") {…}` as no function, so the body's
  calls have no caller. No corpus repository uses it.
- **Unreal Engine.** Lifecycle row for `BeginPlay`, `Tick`, `OnRep_*` and
  `UFUNCTION` members (Bomber).
- **Class-naming registrars.** New matcher where a macro names a class whose
  constructor and overrides run (navigation2 `configure` 47, `activate` 41).
- **wxWidgets, Drogon, godot-cpp, pybind11.** `wxApp` `OnInit`/`OnExit` and
  `EVT_*` tables, Drogon `METHOD_ADD`, godot-cpp `_bind_methods`/`_ready`,
  `PYBIND11_MODULE`/`NB_MODULE`/`BOOST_PYTHON_MODULE` bodies.
- **`aws-lambda` (C++) binds no lambda handler.** For `auto h =
  [..](invocation_request const& r){…}; run_handler(h);` enter the enclosing
  function, or state the limitation in the gap.
- **APPS claims.** A real CUDA app (after `.cu` parsing), a C++ aws-lambda app,
  `cpp-callbacks` on app-waybar-catch2 if it fires; replace groovy-gradle's
  doc-snippet `gtest` claim.
- **Fuzz and benchmark harnesses.** Test rows for libprotobuf-mutator, FuzzTest,
  Google Benchmark (`BENCHMARK(BM_x)`), CppUTest.
- **openFrameworks, Crow, cpp-httplib, oatpp.** Entry-only rows for route
  lambdas.
- **cpp-mcp and gopher-mcp.** Add one entries-only C++ row covering
  `server->registerTool(t, lambda)` for both (`mcp_server.h`).
- **C++ classes the grammar cannot read.** A class with a parse error in it
  files its methods as free functions, so a typed receiver does not find them:
  `connection->setALPNProtos()` in pdns had a `medium` edge by name and now has
  none (2 calls).
- **C++ free functions bind the only member of a name.** A free function's
  bare call with one member to choose from still binds it (`out-of-scope`,
  `medium`). Refusing it loses true edges: a parse error files methods as
  free functions. A base named through a class (`Traits::Base`) is not
  placed.
- **C++ method results have a type only on `this`.** `this->mk()->f()` and
  `auto p = this->mk(); p->f()` are typed, but `x.mk()->f()` and
  `auto p = x.mk(); p->f()` are not for a parameter, a field or a chain: the
  call's receiver has to be typed first. A function template called with two
  arguments (`cast<A, B>(x)`) is not followed either.
- **C++ `auto z = &d;`** is not read as a pointer to the field `d`.
- **C++ alias and class of one name are contested tree-wide.** An alias in a
  header the caller never includes still makes the class's calls `medium`;
  the include closure would settle it.
- **Two copies of a C++ class that one file includes both of** give `medium`
  constructor and member edges to both. An include guard keeps the first;
  include order is not read.
- **Criterion in C++ files.** The `criterion-c` row covers C only. In C++
  `Test(suite, name) {…}` is a function called `Test`, and with options
  (`.timeout = 1`) it is no function at all. No corpus repository has one.
- **C++ calls through a function-pointer field are guesses by name.**
  `o->shut(1)` reaches every stored `static` function called `shut`, at
  `medium`, and none stored in a field of another name. A function handed to a
  registration call only does not count as stored.
- **C++ fields are kept by the class's last name.** Two classes `W` in unnamed
  namespaces of two files share one field table, so `context_->f()` in one can
  take the other's type (`IndexerPPCallbacks.cc:60` in kythe: a wrong `high`
  before 0.22.13, no edge now).
- **A C++ prototype merged into another program's body loses its node.** In a
  directory of small programs, `struct Base { void f(); };` with no body of
  its own is merged into a `Base::f` elsewhere, so the call has no edge
  (7 sites in ql-codeql's `dispatch/test.cpp`).
- **Calling an object with `operator()` reaches no operator.** `struct U { H h;
  int r() { return h(1); } };` gives no edge to `H::operator()`, though `h` is
  declared `H` (kythe's `Hash` member).
- **`a.hook(1)` on a C++ data member is a `medium` guess at a free `hook`.**
  Only bare calls and `this->` read the member; a receiver of a declared type
  whose member holds a function should bind nothing.
- **C++: a base named through a typedef is not searched for a bare call.**
  With `typedef B TB; struct A : TB { void go() { hook(); } };`, where a header
  declares `B::hook` with no body and the file has a free `hook`, the call
  binds the free one at `high`. The same holds for a bare call in a member
  written in a `.mm` file, whose bare calls are not looked up as C++ does.

### C

- **An unguarded self-test `main` makes a program directory.** A library
  file with a plain `main` that is not named as a test still makes its
  directory a program in `nearest_include_root`, so its own header copy can
  lose to one elsewhere, at `medium`. The source alone does not tell it
  from a program; a build file would.
- **Flipper Zero apps.** Read `application.fam` `entry_point="x"` or add a gated
  row (flipperzero-firmware: 137 of 161 entry points dead).
- **eBPF and in-tree registration macros.** `SEC("…")` is an attribute of
  a C definition now, but no row reads it: add one (pwru: 15 plain
  definitions; those written with `BPF_KPROBE` and the like carry their own
  macro's text). C++ does not record it. Read an ALL-CAPS macro's argument
  as a value when its `#define` puts it in an initializer (zmk).
- **PHP, Ruby, MicroPython extensions.** ffi rows reading
  `PHP_FE`/`ZEND_FE`/`PHP_ME`, `PHP_MINIT`/`PHP_MINFO` (phpredis),
  `rb_define_method*` (puma) and `MP_DEFINE_CONST_FUN_OBJ_*` arguments.
- **Clang overloads that differ by type only.** A C call to an
  `overloadable` set is narrowed by argument count, not argument type; a
  set above `--fanout-cap` is unresolved (620 calls into one bundled
  `altivec.h`). Vector types would need C expression typing.
- **A C parameter named like a macro binds the macro's target.** With
  `#define local helper` and `void g(void (*local)(void)) { local(); }`, the
  call is `high` to the function `helper`; after expansion it calls the
  parameter.
- **APPS claims.** Claim `~c-runtime` on c-jq and c-redis; add a real CUDA app
  once `.cu`/`.cuh` are read.
- **P3 C rows.** `DriverEntry`, SDL3 app callbacks, `GST_PLUGIN_DEFINE`,
  `NAPI_MODULE`, LVGL, Mongoose, libevent, libuv.
- **`assert(INNER())` links under `NDEBUG` too.** cgg does not know which
  macros a build defines, so the edge stays `medium`/`preprocessor`, as does
  one to each `#if` branch's definition of a macro or function. A logging
  macro of five branches makes five edges per call.
- **C sources joined only by a generated file.** kconfig's `zconf.y` includes
  `symbol.c` and `menu.c`, and yacc turns it into the file that is compiled,
  so `menu.c` calls `static` functions of `symbol.c` (`prop_add_env`,
  crazyflie). The generated file is not in the tree and a `.y` or `.l` file is
  not read, so those calls have no edge. Reading the `#include` lines of `.y`
  and `.l` files would give it.
- **A C function that opens a brace in both arms of an `#if` is lost, and its
  alternatives with it.** `#if X` / `if (a) {` / `#else` / `if (b) {` /
  `#endif` … `}` is a parse error and the definition is dropped. When the
  function is one of several under `#if`/`#elif`, a call to it then has no edge
  (`ambiguous-in-file`), since the bodies left are not a full chain: libarchive
  `setup_current_filesystem` (`archive_read_disk_posix.c`), erlang-otp
  `bsd_count_procs` (`cpu_sup.c`). With all bodies parsed the call reaches each
  at `medium`.

### Elixir

- **Missing callbacks.** Add `render/1`, LiveComponent
  `update/2`/`update_many/1`, `on_mount/4` and Socket `id/1` (with arity).
- **Phoenix.Component row.** Add a detect-only `use Phoenix.Component` row.
- **gen_statem/GenStateMachine.** Row with arity for `handle_event/4`, kept
  apart from LiveView `handle_event/3` (teslamate).
- **Absinthe, WebSock, elixir-grpc.** Add an Absinthe `resolve` row (its
  targets are value refs, not entries), root callbacks of the module passed
  to `WebSockAdapter.upgrade`, and public defs of a `use GRPC.Server` module.
- **Anubis/Hermes MCP, Jido.** Add rows for `execute/2`, `read/2`, `run/2` and
  `on_*`.
- **APPS claims.** Claim `plug-router` from a real app (Phineas/lanyard).
- **PromEx, WebSockex.** Rows for PromEx
  `event_metrics`/`polling_metrics`/`manual_metrics`/dashboards (realtime) and
  WebSockex `handle_frame`/`handle_connect`/`handle_disconnect` (teslamate).
- **P3 Elixir rows.** Tortoise MQTT, Swoosh adapters, LiveDashboard pages, Ash,
  Commanded, Quantum, Membrane.
- **Elixir LangChain.** Add an entry-only row for closures in
  `Function.new!(%{function: …})` (brainlid/langchain); Ash AI stays out of
  reach.
- **Module held in a variable or config.** `mod = App.X; mod.f()`,
  `Application.get_env(:app, :m, App.X).f()` and
  `@m Application.compile_env(:app, :m, App.X)` give no edge; behaviour
  callbacks reached only that way are reported dead (`impl(bucket).list(…)`).
- **Child specs.** `{Mod, arg}` and `Mod` in a supervisor's child list do not
  reach `Mod.start_link/1`.
- **GenServer client to callback.** `GenServer.call(pid, {:get, k})` does not
  reach `handle_call({:get, k}, …)`.
- **Clauses by literal.** Only a leading string literal keeps a clause its own
  node; a message atom or tuple (`handle_call(:get, …)`) does not.
- **In-tree `@callback` behaviours.** `@behaviour B` with `B` in the tree
  does not root the functions `B` declares by `@callback`. Fixture: `b.ex`
  `defmodule B do @callback go(integer) :: integer end`, `a.ex` with
  `@behaviour B` and `def go(x)`: `A::go` is a `medium` finding. Erlang has
  the rule (`deadcode/roots.rs::behaviour_callbacks`, `FileFacts::erlang`).

### Erlang

- **Common Test hooks.** The callbacks of a `ct_hooks` module (`init/2`,
  `pre_init_per_suite/3`, …) are reported unused: such a module declares no
  behaviour, and is named in a suite's `suite/0` or in a spec file. It needs
  a row, or a rule reading `{ct_hooks, [Mod]}`. Test-case lists built by a
  call are not read either.
- **Missing rows.** `logger_handler`/`logger_formatter` callbacks (per module),
  PropEr `prop_*` in modules including `proper.hrl`, a node-false cowboy row
  (`cowboy_rest` names, `websocket_*`, `webtransport_*`).
- **cowboy detection.** Add the cowboy module prefixes and `detect_calls`
  `cowboy:start_clear`/`start_tls`, `cowboy_router:compile`.
- **Term files.** Read `{M,F,A}` and `{mod, {M, _}}` in `.app.src`/`sys.config`
  (vernemq: 26 of 34 plugin hooks dead).
- **minirest, elli, brod.** minirest `api_spec`/`paths`/`schema` and
  `'operationId' => f` (emqx); elli `handle/2`, `handle_event/3`; brod
  group-subscriber callbacks via `brod_group_subscriber_v2:start_link`.
- **APPS claims.** Claim `common-test`/`eunit` on app-vernemq-cowboy, and
  `common-test` plus the two OTP rules on app-rebar3-eunit.
- **P3 Erlang rows.** `trails_handler`, nova, yaws appmods, webmachine, zotonic
  observers, OTP `cli`.
- **Dynamic OTP callback modules.** OTP callbacks are roots only in
  behaviour modules or modules that start themselves
  (`rules::OTP_BEHAVIOUR_STARTERS`). A module passed as a variable is not
  found and has no certain rule. One named literally by another module
  (`gen_server:start_link(w, [], [])`, where `w` declares no behaviour) has
  one, not built: rebar3 and vernemq hold no such start (their 12 and 70
  `start_link`s all name `?MODULE`).
- **Macros of included headers, and macros using macros.** The calls of a
  `-define` are recorded only for a macro of the same file, one level deep.
  Fixtures: `u.hrl` `-define(LOG(X), util:log(X)).` used as `?LOG(X)` in
  `a.erl`; `-define(IN(X), util:log(X)). -define(OUT(X), ?IN(X)).` with
  `?OUT(X)`. Neither has an edge to `util:log`.
- **A header function calling its includer's function.** `util.hrl`
  `hf(X) -> g(X).`, included by an `a.erl` that defines `g/1`: the call of
  `g` is unresolved.
- **An `-import` written in a header.** `h.hrl` `-import(b, [hi/1]).`,
  included by `a.erl` that calls `hi(X)`: no edge to `b:hi`.
- **`fun f/1` of an imported function.** `-import(b, [imp/1]).` and
  `lists:map(fun imp/1, L)`: `b:imp` is reported unused, since a bare
  function value is looked up in its own file only.
- **A module held in a variable.** `M = b, M:f(X)` with `M` bound once to an
  atom is unresolved; it could be read as `b:f(X)`.
- **Two copies of a module, neither near the caller.** `app1/m.erl` and
  `app2/m.erl`, called from `app3/v.erl`: `m:f(X)` stays unresolved, since
  nothing says which copy is loaded.

### Groovy

- **Grammar gaps still open upstream at `dekobon-tree-sitter-groovy` 0.8.0.**
  These were probed through cgg on 2026-12-14; none of them changed the
  36-repo A/B, because the vendored grammar had them too.
  - **Error trees without loss in the probes.** `for (int i, x in xs)`
    (#125) and parameter modifiers in another order, `def String b` or
    untyped varargs (#98) give an error tree, but the probe's callables
    and edges survived. That has not been checked in larger files.
  - **Upstream gaps with no effect seen in the probes.** #130 (`@Field
    static final`), #96, #97, #99, #93, #123/#124 (Groovy 6 `val`,
    `async`, `yield return`) and #147. Finding 4.2 (`Type` and `name = 1`
    on separate lines) also left the callables intact.
  - **Not relevant to cgg.** #142/#143 (an incremental reparse differs
    from a fresh parse): cgg always parses fresh. #74 (modifier-led
    members parse 2–4× slower) costs time but changes no output.

  Fix upstream first, then bump the crate, and re-run the Groovy
  graph-ab. (#91, a modified method read as a constructor declaration, is
  handled in cgg since 0.19.0: `groovy.rs::is_constructor`.)

- **`grails` detection and rows.** Add prefixes and `detect_paths =
  ["grails-app/"]`, a node-false GORM hooks row (`beforeInsert`,
  `afterUpdate`…), gated controller actions and `*Interceptor` `before`/`after`.
- **`Jenkinsfile` is not read as Groovy.** Measure the dekobon grammar's parse
  rate on Jenkinsfiles, then add the file name.
- **Nextflow `.nf`.** New parse mechanism for `process`/`workflow` blocks and
  `include { A } from './m'` (nf-core/rnaseq: 10 of 928 files analyzed).
- **Groovy `gradle-task` prints a false gap.** Fold the annotation list into one
  `gradle-task` list for Java, Kotlin and Groovy, and update the claims.
- **APPS claims.** Add a pipeline repo that consumes a shared library, and check
  that the gradle claimants exercise the Groovy rows rather than Java/Kotlin
  ones.
- **P3 Groovy rows.** AST transformation `visit`, Ratpack `Handler.handle`,
  Spock `IGlobalExtension`/`IAnnotationDrivenExtension`.
- **A bare Groovy call in a closure binds a nested class's member at
  `medium`**, also where the calling class or a base in another file declares
  the name: `[1].each { helper() }` beside `static class In { void helper()
  {} }`. A closure's delegate could be the nested class. Outside closures the
  call is right.
- **Groovy enum with constant bodies loses its name** (grammar).
  `enum Kind { ONE { double area() { … } }, TWO … }` names its methods
  `a.area`, not `a.Kind.area`, so `k.calc()` has no edge.
- **`x.with { run() }` and `for (y in xs) y.run()` have no edge where a Groovy
  `def` local may hold values of two types** (`def xs = [new A()]; if (c) xs =
  [new B()]`). `x.run()` itself reaches both at `medium`.
- **Geb page methods called bare in a spec** (`addItem(…)` after `to
  EditPage`) have no edge: the spec forwards to its current page object.
  About 15 calls in app-openboxes-grails had a right guess before 0.22.6.
- **A Groovy closure in a variable has no edge.** `def g = { run() }; g()`:
  the calls in the closure belong to the function that writes it, so `g()`
  itself leads nowhere. A method pointer in a local (`def g = o.&m; g()`) is
  read.
- **A category method with an untyped first parameter** (`static shout(self)`)
  no longer binds a `String` receiver by name.

### Dart

- **Dart/Python mixin delegatees for anonymous receivers.** A delegatee
  reached through `super` (a Dart mixin, a Python base) stays only when
  another class inherits it unchanged *and* the receiver names the mixin
  or that heir. Receivers that name neither (`thing.dispose()`) still
  lose it. An unconditional exemption would add about 540 more
  dart-flutter edges, mostly wrong (`pointer.move()` →
  `ContainerRenderObjectMixin.move`). It needs typed receivers rather
  than a wider exemption.
- **Dart bases declaring no methods.** Lifting the cap changes no finding's
  band: every Dart finding also carries `language-lacks-visibility` and
  `language-lacks-dispatch-model`, so none can reach `high`. Not worth doing
  before Dart has those two signals.
- **shelf and flutter-test tables.** Drop `package:shelf_io`; once Dart
  registrar capture lands, add shelf `get`…`mount`, `add`, `addHandler`, `serve`
  and flutter-test `test`, `testWidgets`, `group`, `setUp*`, `tearDown*`.
- **serverpod.** Add `Endpoint` bases and a `FutureCall.invoke` row; read Dart
  `_private` visibility from the leading `_` (discord_open: 22).
- **bloc, go_router, shelf_router.** bloc/hydrated_bloc overrides,
  `GoRouteData` `build`/`redirect`/`onExit`, shelf_router `@Route.get` after
  annotation capture (pub-dev: 69).
- **mcp_dart (dart_agent_core, dartantic).** Add Dart registrar capture, then a
  `registerTool('name', callback: …)` row.
- **APPS claims (Dart).** Claim `~flutter`/`~flutter-test` on app-immich-nestjs
  and find a non-bonfire Flame claimant.
- **Niche Dart rows.** Hive `TypeAdapter`, auto_route guards, flutter_modular,
  stacked, benchmark_harness, mason hooks, relic/alfred routers.
- **langchain_dart.** Add a `package:langchain` `invokeInternal` base row.
- **`flutter_hooks` and Jaspr rows.** `HookWidget`/`HookState` and Jaspr's
  `StatelessComponent`/`State` (site-www) have no row, so their callbacks
  read as dead.
- **Dart dot shorthand is read only beside a written type.**
  `Color c = .parse()` has its edge; `paint(.parse())` with
  `void paint(Color c)` has none and is not listed as unresolved.
- **Elements of a typed Dart collection are untyped.** With `List<A> xs`,
  `for (final x in xs) x.run()`, `xs.forEach((x) => x.run())`, `xs[0].run()`
  and `xs.first.run()` reach every `run` at `medium`.
- **Dart construction through a `typedef` or a mixin application has no edge.**
  `typedef Al = A; Al(1)` and `class App = B with M; App()`; neither is listed
  as unresolved.
- **Calls in a Dart field initializer and in a primary constructor's default
  values are not recorded.** `class E { final Cfg c = Cfg(); }` and
  `class A(final Cfg c = const Cfg())` draw nothing (the header is blanked
  before parsing, `dart_headers.rs`). The constructor can then be a
  `--dead-code` finding, as app-lichess-riverpod's `EmojiPickerConfiguration`
  is.
- **The stub side of a Dart conditional import reads as dead.** With
  `import 'stub.dart' if (dart.library.js_interop) 'web.dart'` only one file
  is linked (app-dartpad-shelf, `EditorWidgetImpl` in `stub/editor.dart`).
- **A Dart primary constructor with a body `this { … }` is not a callable.**
  `class Y(int a) { this { go(); } }` parses with an error: the call `go()`
  becomes a method `Y::go`, and `Y(1)` has no edge.

### F\#

- **F# `wcf`.** The F# plugin extracts no abstract slots, so an
  `[<OperationContract>] abstract Add : …` has no node to enter through and
  a row would see only operations written on a class. Extract abstract
  members first. No corpus F# file imports `System.ServiceModel`.
  Fixture: `[<ServiceContract>] type ICalc = [<OperationContract>] abstract
  Add : int * int -> int` with `type Calc() = interface ICalc with member
  this.Add(a, b) = a + b`; wanted: an entry on `Calc.Add`.
- **F# test data and test classes.** Add `TestCaseSource`/`MemberData`/
  `ClassData` for F# to `member_sources_for`, and keep the constructor of a
  class holding tests out of the dead report
  (`frameworks/dotnet.rs` does it for C# only).
- **expecto (F#).** Root attributed value bindings (`[<Tests>]`,
  `[<FTests>]`, `[<PTests>]`): `let tests = testList …` is a value and has no
  callable.
- **Avalonia FuncUI and SignalR (F#).** Add F# rows for FuncUI
  `HostWindow`/`HostControl` (Rocksmith2014.NET) and SignalR `inherit Hub<T>()`.
- **FsCheck and Hedgehog properties.** `[<Properties>]` and Hedgehog.Xunit in
  F#, and a C# twin for `[Property]`; F# `[<Property>]` is done.
- **Bolero and WebSharper.** Network rows for
  `ProgramComponent`/`RemoteHandler`/`Component` bases plus `Rpc` and
  `SPAEntryPoint` (shader-minifier detects 4 files, 0 entries).
- **APPS claims (F#).** Find an F# Azure Functions app and a non-example
  Giraffe app.
- **Falco, Oxpecker, Elmish, aspnet-minimal (F#).** Detect-only rows now;
  enumerating needs curried registrar capture and lambda callables for
  `.MapGet(p, Func<_>(fun …))` (akka-dotnet-bank: 75 calls).
- **Niche F# rows.** TickSpec, Fabulous, Fable.Remoting, FAKE, and F# twins of
  Quartz and MassTransit.
- **F# active patterns and operators have no callable.** `let (|Even|Odd|) n =
  helper n` and `let (>>!) a b = helper a`: neither is a node, so `helper` has
  no caller there, and a use of the pattern or operator has no edge.
- **F# calls on an expression have no edge.** `T.Make().A()`, `Sq(3).B()`,
  `(Sq(2) :> I).Area()`: the constructor or `Make` is linked, the member not.
- **F# `open type T`.** `open type A.M` then `F(1)` has no edge to `M.F`.
- **F# object expression members are named bare.** The `Run` of `{ new I with
  member _.Run() = 1 }` is a node `Run`, not tied to `I.Run`.
- **F# property reads have no edge.** `t.P` for `member _.P = helper 1`; `P` is
  reported dead.
- **F# code the grammar swallows after an error has no callable.** A `let` lost
  in an ERROR node leaves its calls without a caller (app-grace-orleans
  `getAzureBlobClientForFileVersion`); reading `let` and
  `member` lines off the text, as the modules are now, would restore them.
  Members too: in fsharp-paket `SolutionFile.fs` nothing after line 50's
  `addPaketFiles` is extracted, and that function runs on to line 96.

### Haskell

- **tasty and hspec.** tasty-discover prefixes (`unit_*`, `prop_*`, `test_*`,
  `spec_*`); match a top-level signature's result type (`Spec`, `TestTree`,
  `Application`, `Server API`, `ScottyM ()`) (concordium-gotham).
- **servant handler sets.** Tag `:<|>` chain operands (already value refs) with
  context `:<|>` and enter them as handlers; depends on the
  argument-less-binding fix.
- **`.hamlet` files.** Read `#{f x}`/`^{…}`/`@{…}` in a `.hamlet`, `.julius`
  or `.lucius` file named by `$(widgetFile "x")`/`$(hamletFile …)`, and the
  `$if`/`$forall`/`$maybe` lines of a quote (app-stackage-yesod
  `Handler.Package`: `$if isModule && hasDoc` is no use of `hasDoc`).
- **sydtest and Servant generic records.** Add a sydtest row (`spec`, smos 142)
  and enter field values of Servant `NamedRoutes` records (share-api: 14 of 134
  handlers dead).
- **APPS claims (Haskell).** Find a real scotty application to replace the
  RealWorld demo as scotty evidence.
- **Niche Haskell.** Detect-only rows for Happstack, Spock, Snap, HUnit,
  criterion/gauge/tasty-bench; GHC plugins.
- **Symbolic Haskell operators are no callables.** `x <+> y = comb x y`
  defines nothing, so `comb` has no caller there and `a <+> b` no edge.
- **Haskell class signatures are no nodes.** `class C a where op :: …` has no
  declaration to call, so a call of a method with more bodies than the
  fan-out cap has no edge (concordium `refLoad` 399 sites, `storeUpdate` 159).
  With a declaration node, as for Clojure protocols, the call would be a
  certain edge to it and `--dynamic-dispatch` would lead to the instances.
- **`#else` branches of Haskell files are not read.** The grammar's `cpp`
  token swallows from `#else` to `#endif`: blank the lines as
  `plugins/conditionals.rs` does for C#, Swift and F#.
- **Haskell parse errors lose definitions.** 18 of 980 files in four corpus
  repositories have an ERROR node (pandoc 16). In pandoc's
  `Readers/Markdown.hs` the `where` functions of `inBalancedBrackets` (line
  221) are read as arguments and get no node. Cause in the grammar not found.
- **`when c action`, `map f xs`, `f <$> x` are uses, not calls** (Haskell):
  the function handed over is a reference only.

### Clojure

- **`clojure-test` has no entry nodes.** `deftest` and `defspec` are
  callables marked `test` and dead-code test roots, but the row has no
  matcher, so no `<framework-entry>` leads to them; `use-fixtures` is no
  registrar (its functions are value references).
- **Route shapes (Clojure).** Read the first string of a leading vector route
  (clojars-web: 23); make the request-binding slot Compojure-only so `(testing
  "x" (f))` keeps its target; Pedestal terse `#{…}` routes.
- **ring and http-kit enumerate nothing.** Registrars
  `run-jetty`/`run-undertow`/`run-server`; capture `#'app` as a handler; follow
  `(wrap-x h)` chains and channel callbacks (`on-receive`/`on-close`).
- **reitit and pedestal route data.** Read `["path" {:get h}]`/`["path" :get h]`
  passed to `reitit.ring/router`, `reitit.http/router`, `expand-routes`,
  `table-routes` as routed registrar records.
- **secretary.** A network row for `(defroute "/x" [] body)` (rems: 47 of 47).
- **Framework def-macros.** One table of namespace, macro, kind: mount
  `defstate`, pathom3/fulcro `defresolver`/`defmutation`, trapperkeeper
  `defservice`, quartzite `defjob`, liberator `defresource`, midje `fact`.
- **APPS claims (Clojure).** Add a real compojure app (clojars-web) and fix the
  alias item so metabase's entries are real.
- **`shadow-cljs.edn` entries.** Read `:init-fn`/`:main` as entries (a
  config-file read).
- **Niche Clojure rows.** sente, lacinia, chime, langohr, jackdaw, cljfx,
  electric.
- **clojure-mcp.** Add entry nodes for `defmethod`s on bhauman/clojure-mcp's
  multimethods (dead code is already right via `clojure:external-contract`).
- **Clojure private vars through `:use`.** `(ns c (:use lib.b))` then
  `(hid 1)`, with `(defn- hid …)` in `lib.b`, gives a `high` edge. Such code
  does not compile unless `hid` comes from elsewhere, so a wrong edge needs a
  library with the same name.
- **Aliases in Clojure `in-ns` files.** `a_impl.clj` with `(in-ns 'a)` and
  `(b/f x)`: `b` is aliased only in `a.clj`'s `ns`, and the call has no edge.
- **Interop calls to in-tree Clojure methods.** `(.area o)` on an in-tree
  `definterface` or protocol method has no edge; the interface is reported
  dead (`medium`).
- **Clojure locals that hold a function.** `(let [f (partial g 1)] (f 2))` has
  no edge to `g`, and `(#'f x)` none when a local is also called `f`.
- **Reagent components in hiccup.** `[row x]` is a use of `row`, not a call:
  no edge without `--reference-edges`.
- **`(:refer lib :only [f])` in `ns`** is not read; `(f 1)` has no edge. Rare.
- **Clojure calls under a reader conditional.** In a `.cljc` file
  `#?(:clj (x/f 2))` reaches the `.cljs` copy of `x/f` too, at `medium`: the
  platform of the branch a call stands in is not recorded.

### OCaml

- **ppx_inline_test and ppx_expect.** `let%test`, `let%test_unit` and
  `let%expect_test` are callables marked `test`; no framework row names the
  library, so the coverage table does not list it. `let%bench` bodies give
  no callable.
- **cohttp, `Callback.register`, QCheck, OUnit2.** `Server.make ~callback` row
  (learn-ocaml); link C `caml_named_value("n")` to `Callback.register`
  (unison: 47); QCheck `Test.make`; OUnit2 `"n" >:: f` (0install ~80).
- **alcotest variants and sihl.** Add `Alcotest_lwt`/`_async`/`_mirage` to
  alcotest detect (ocaml-ci, zpool) and a detect-only `sihl` row.
- **APPS claims (OCaml).** Claim dream/alcotest/cmdliner on apps that detect
  them; find an Opium app registering `App.get` routes (click-and-collect).
- **Niche OCaml.** Crowbar; lablgtk3 `#connect#clicked ~callback:f` (unison
  `uigtk3.ml`, 653 findings); js_of_ocaml `Js.export`; `.eliom` files.
- **OCaml modules known only at run time.** `(val m : S)` where `m` is a
  variable, a record field, a reference or a function's result gives no
  edge; only a module written out (`(module A)`) or passed as one is
  followed. Where a functor is itself an argument (`module Ap (F : …) =
  struct module R = F (A) end`, `Ap (Make)`), `R.run ()` reaches
  `Make::run`, but `A` is not handed to `Make`'s own parameter.
- **OCaml operators have no callables.** `let ( >>= ) m f = …`,
  `let ( let* ) = …` and `let ( |> ) x f = …` define nothing, and
  `m >>= f`, `let* x = m in` give no edge to the operator or to `f`. dune has
  about 4,200 `let*` sites.
- **OCaml classes and objects have no method callables.** `class c = object
  method m = helper () end`: neither `o#m` nor the call of `helper` has an
  edge. Rare in the corpus.
- **OCaml calls of a function kept in a record.** `let ops = { read = rd }`,
  `ops.read 1` has no edge to `rd`.
- **OCaml function aliases stop at the alias.** `let mine = A.real`,
  `mine 1` ends at `mine`.
- **OCaml files a dune rule picks.** `OpamStubs.f ()` where the tree holds
  `opamStubs.unix.ml` and `opamStubs.win32.ml` binds nothing: the unit is
  read as `OpamStubs.unix`. About ten opam call sites lost a `medium`
  by-name edge to such a file in 0.22.8.
- **An OCaml parameter's default does not see the outer name.**
  `let width = 3`, `let f ?(width = width) () = width` reports the outer
  `width` dead at `medium`: the parameter's scope starts before its default
  (`locals.rs`, `OCAML_SPEC`; other languages use the same collector and
  should be checked).

### Perl

- **Perl files the grammar still gives up on.** `plugins/perl_source.rs`
  rewrites what broke most files; 65 of 13,618 subs of eight corpus repos
  are still missing (46 in app-scriptsirssi-irssi, most in
  `adv_windowlist.pl`, which breaks at `$t{ (sprintf "x", $c) } =`). Left:
  `f $a, $b, 0 for @x` (a list operator without parentheses before a
  modifier), `push @{$c ? \@a : \@b}, $x`, `%{f $x}`, `(() != f())`,
  `${$x}{k}`, `given`/`when`, `Foo::->m`.
- **Catalyst sub attributes.** Parse `:Local`, `:Path(...)`, `:Chained(...)`
  from `signature_hint` (also in files that fail to parse); add attribute rows
  with tree-wide detection (app-metacpan-catalyst: 116 of 128 subs).
- **Route shapes (Perl).** Add `del` to both DSLs (drop mojolicious `route`),
  mint routes with 3+ arguments (named Dancer2 routes), accept `qr{}`,
  `['/a','/b']`, `any [methods] => path` (Ravada `rvd_front`, perlmaven).
- **Mojolicious controllers.** Perl arm for `foo-bar#baz` → `Foo::Bar::baz` with
  `string_targets`, a `startup` lifecycle row, and pairing of `->to(controller
  => …, action => …)`.
- **test-more and plack.** Detect `Test::Most`, `Test2::V0`, `Test2::Tools`,
  `Test::Class`; add `subtest` registrar (metacpan-catalyst: 57); plack `mount`
  registrar; `app.psgi` parsing is minor.
- **App::Cmd, mod_perl, Plack::Component, Mojo commands, Test::Class.** Rows for
  App::Cmd `execute`/`opt_spec`/…, mod_perl `handler`, Plack `call`/`to_app`,
  Mojo command `run`, Test::Class `test_*` (needs `: Test` extraction).
- **APPS claims (Perl).** `~plack,~test-more` on app-metacpan-catalyst,
  `~test-more` on app-ravada-mojolicious, `~plack` on app-perlmaven-dancer2.
- **TheSchwartz, Gearman, Dist::Zilla roles, CGI::Application.** Rows, plus a
  hash-of-handlers registrar mode for `run_modes` (would also serve POE and
  Irssi).
- **CPAN `MCP` (mojo-mcp).** Add a row with registrar slot `tool:code` and the
  route from `name`.
- **Perl lexical subs.** `my sub foo { … }` and a package's `foo` in one file
  leave `foo()` ambiguous; the lexical one should win in its block.
- **Perl `require './a.pl'` then a bare call.** `require './a.pl'; f();` with
  `f` in `a.pl` stays unresolved: both files are `main`, but only the
  `require` says they share it.
- **Perl list assignment of objects.** `my ($a, $b) = (P->new, 1); $a->m` and
  `my ($n) = P->new` leave the variable untyped.
  A parameter of an anonymous sub or a later one of a named sub
  (`my ($pref, $client) = @_; $client->m`) has no edge to the package's `m`,
  where `my $client = shift` gives a `medium` one.
- **Perl calls by a computed name.** `$self->$name()` with `my $name = 'vv'`,
  `$self->can('ww')->($self)` and `$self->$_ for qw(a b)` have no edge.

### R

- **R detection forms.** Imports from `requireNamespace`, `p_load`,
  `box::use(x[...])`, bare `pkg::fn()`, roxygen `@import(From)`; `detect_calls`
  `shinyApp`, `moduleServer`, `pr`, `plumb`, `test_that`; `plumber2`.
- **shiny enumerates nothing.** shiny `server`/`app_server` row. (S3 generics
  reach their methods since 0.22.9.)
- **R `NAMESPACE` is not read.** roxygen `#' @export` and plumber `#*`
  functions are roots since 0.22.9; `export()`, `exportPattern()` and
  `S3method()` of a package without roxygen comments are not (12 of the 21
  findings in Spark's R package). Also covers OpenCPU.
- **APPS claims (R).** Add a golem or rhino shiny app (e.g. ashbaldry/designer)
  and a plumber2 app.
- **Niche R rows.** RUnit (`inst/unitTests/runit*.R` as tests), tinytest (needs
  the top-level fix), `box` modules, RestRserve, ambiorix, fiery, httpuv.
- **R calls still without an edge.** `h <- memoise(f)` and `Vectorize(f)` then
  `h()`; the result of `match.fun("f")`; a generator called as a function
  (`Acc(…)`, `x <- Acc(…)`); `NextMethod()` past `g.default`; S4
  `callNextMethod()`; functions in `@` slots; an S7 `new_generic("g", "x")`
  with no function, which makes no callable.
- **R methods of another package's generic, unexported, read as dead** at
  `low` (`roxy_tag_parse.foo`): only R's own generics are known
  (`stdlib::R_S3_GENERICS`).
- **R code inside `quote()`, `bquote()` and `expr()` is read as calls**, at
  `high` (`quote(helper(1))`).

### Julia

- **Julia detection prefixes.** `GenieFramework`, `Stipple`, `StippleUI` for
  genie, `SafeTestsets` for julia-test; remove the stdlib-only gate on
  module-init/base-dispatch.
- **`flux` protocol extensions.** Node-false row for `ChainRulesCore.rrule`,
  `Functors.functor`, `LuxCore.*`, `Optimisers.apply!`, `Adapt.adapt_structure`,
  or confirm `julia:external-generic` covers them.
- **APPS claims (Julia).** Claim `genie` on app-alphapem-genie and `flux` on
  app-crnn-flux if they detect; find a Bukdu app or list Bukdu as unverified.
- **Comonicon and `(@main)`.** Record a wrapping `@main`/`@cast` (and Oxygen
  `@get "/p" function h`) as an attribute (AirspeedVelocity: 3).
- **Niche Julia rows.** Gtk4.jl `signal_connect`, BenchmarkTools suites,
  JSONRPC.jl dispatch.
- **PromptingTools.jl.** Julia value refs and capture exist; verify its tool
  functions stay live, or add a row if they need entries.
- **ModelContextProtocol.jl.** Add a plain row for `MCPTool(handler = f)`; Julia
  value refs and capture exist.
- **Julia values called through a field or a container.** `s.layer(x)`,
  `c.f(1)` and a layer run from a `Chain` have no edge to `(::T)`: field types
  are not read.
- **Julia methods are not ranked by specificity.** `f(x::S)` and `f(x)` are
  both reached, at `medium`, by a call whose argument is an `S`; Julia runs
  the first.
- **Julia parameters typed with a container or a `where` bound do not
  narrow.** `j(x::Vector{Int}) = f(x)` still reaches `f(x::S)`; `f(x::T)
  where T<:Real` is kept for a string.
- **Julia aliases of a function** (`const K = use`, then `K(1)`) have no edge.
- **Julia files included in a loop give no edges to their functions.** `for f in
  ["a.jl", "b.jl"] include(f) end` and `include.(["a.jl"])` are not read, so
  the functions of those files are unresolved for the module and its other
  files. `include("a.jl")` and `include(joinpath(@__DIR__, "a.jl"))` are.

### PowerShell

- **PowerShell native commands under `--externals`.** Give a native command
  a non-empty symbol (not `git::`).
- **Detection by the DSL.** `detect_calls` `Describe`/`Invoke-Pester`,
  `Import-DscResource`, `Export-ModuleMember`; Pode/InvokeBuild/psake via
  `Start-PodeServer`/`Invoke-Build`/`Invoke-psake`, `*.build.ps1`.
- **DSC resources.** DscResource.Base hook row; class `[DscResource()]`
  `Get`/`Set`/`Test`; disclose `Configuration X { }`.
- **Pode, InvokeBuild, psake.** Rows for Pode routes/schedules/timers
  (`-ScriptBlock { }`, OpenGSMGateway) and `task Name deps { }` (PSReadLine),
  with ScriptBlock callables.
- **Azure Functions `function.json`.** Read `scriptFile`/`entryPoint` to name
  the handler (CIPP-API: 5 dead); serves PowerShell, Python v1 and JS v3 models.
- **APPS claims (PowerShell).** Corpus apps with `function.json` PowerShell
  Azure Functions and with class-based `[DscResource()]` resources.
- **Niche PowerShell rows.** `IArgumentCompleter.CompleteArgument`,
  `IValidateSetValuesGenerator.GetValidValues`, PoshBot, PowerShell Universal.
- **PowerShell aliases across files.** An alias a module exports, and
  `[Alias('x')]` on a function, are no names of the function in other files.
- **PowerShell receiver types not read.** A method's declared return type
  (`[Foo]::Stat().Run()`) and the element type of `foreach ($q in [Foo[]]$xs)`:
  the call fans out at `medium`.
- **PowerShell constructions without an edge.** `New-Object Foo` and a
  constructor's `: base(…)` reach no constructor.
- **PowerShell lists the grammar still cannot read** (0.26.6): a list mixing
  literals or variables with bare words (`-A "c", d`, `1,2,b`, `$x, d`) is a
  parse error and can take the next statements with it. A command named
  after a keyword (`Begin-Rename`) is one too.
- **`param($x)Foo` with no blank after the bracket** loses `Foo`. The
  same-length rewrite has no byte for a separator. None in the corpus.
- **Two PowerShell files that spell one function differently**, called from a
  third in another spelling, bind neither.
- **PSAI / PSMCP.** Read `Register-Tool F` as a string target.
- **What a sourced file sources is not followed.** `main.ps1` dot-sources
  `all.ps1`, which dot-sources `b.ps1`: `main`'s call of `b`'s function has no
  edge (the same with R `source()`). Bash follows it now
  (`collect_shell_source`). A PowerShell `foreach` over `Get-ChildItem *.ps1`
  dot-sourcing each file is not read either.

### Zig

- **Every Zig rule detects on `std`.** Detect `zig-build` by `build.zig`,
  `zig-export` by recorded `export` visibility, `zig-test` by a test declaration
  or `_test.zig` (zls lists all four as seen).
- **APPS claims (Zig).** Claim `~zig-export` on app-ghostty-zig (119 `export
  fn`, 207 `@export(`).
- **jetzig.** Path-gated or signature-form row for views `index`/`get`/`post`…
  under `src/app/views`; needs a real app.
- **Niche Zig rows.** ziggy-pydust (needs visibility), mach systems (enum
  literals), zap (archived 2026), zigler `~Z` sigils.
- **Zig modules built outside `build.zig` are not followed.** Only a file
  named `build.zig` is read for `addModule`/`createModule`, and only a root
  file written as `b.path("…")` there. A module made in a helper file, by a
  function taking the name as a parameter, or by
  `b.dependency("x", …).module("y")` for a package in the tree, leaves
  `@import("y")` to the by-name lookup (`medium`).
- **A Zig decl literal as a call argument is not typed.** `take(.init(1))` needs
  the parameter type of `take`, and a literal inside a tuple (`cg.select(.{ .{
  ._, .mov, .tmp0d, .si(64) } })`) the type of the tuple's position. Today the
  file's only declaration of the name is a `medium` guess, and with two there is
  no edge. Rare in the app repos (about 80 of 5,500 `.init(`), but some 23,000
  calls in one generated file of zig-zig (`src/codegen/x86_64/CodeGen.zig`),
  right in every sampled one, and `high` before 0.22.10.
- **Zig container elements are not typed.** The type arguments of a generic
  instance are dropped, so `list.items[0].m()`, `for (list.items) |*x| x.m()`
  and `map.getPtr(k).?.m()` of a `std.ArrayList(T)`/`AutoHashMap(K, T)`, and
  `g.e.m()` of an in-tree `G(T)` with `e: E`, stay by name.
- **A Zig value made by a branching expression is not typed.** `const x = blk: {
  … break :blk A.init(); };` and `if (c) A.init() else A.init()` type nothing
  even when every arm agrees. Untyped tuples (`t[0].m()`) neither.
- **A Zig module chosen by `if`/`switch` fans out.** `const impl = if (os ==
  .linux) @import("l.zig") else @import("w.zig");`: `impl.go()` reaches `go` of
  any file at `medium`, not of those two only.
- **`usingnamespace` members and `inline else` captures are by name**
  (`medium`): the container `Mix(@This())` gives is not joined to the caller's.
- **A Zig `callconv(.c)` function only a host calls reads as dead**, unless it
  is `export`ed or its address is taken.
- **`--dead-code` on the largest Zig repo is close to the 60 s cap.** On a
  loaded host (load 40 to 70) 0.22.9 and this branch both exceeded it at `--jobs
  4`, and both passed on other runs: about 155 and 165 CPU seconds in.
- **A Zig local that names a function.** `const g = f; g();` inside a function
  has no edge to `f`; at file level it has.

### Lua

- **Lua copies narrow by distance only.** Lua code states nothing that tells
  two copies of a module apart: the search path is set by the host or by
  `package.path` at run time. A call through a `require` reads the nearest
  copy and no copy on a tie; by-name lookups still narrow by distance.
- **Kong Admin API and Lapis route rows.** The functions of
  `["/x"] = { GET = function … }` and of returned tables are callables
  since 0.22.7; add a path-gated kong row (`api.lua`) and Lapis
  `respond_to` that make them entries.
- **mpv, Garry's Mod, Factorio, WoW Ace3 rows.** mpv
  `register_event`/`add_key_binding`; GMod `hook.Add`/`net.Receive`; Factorio
  `script.on_event`/`commands.add_command`; Ace3 `OnInitialize`/`RegisterEvent`.
- **Defold, Nmap NSE, Roblox Luau.** Read `.script`/`.gui_script` (gated on
  `game.project`), `.nse` and `.luau` files and add their callback rows
  (defold-games: 1,035 callbacks invisible).
- **APPS claim for `kong`.** Find a Kong deployment application carrying several
  custom plugins to back the `kong` rule.
- **pandoc filters, Lapis.** Rows for pandoc filter functions and Lapis
  `app:match`/`get`/`post` and `respond_to{GET=}`.
- **mcphub.nvim.** Read its native-server API and decide on a row.
- **A Lua module that returns an anonymous function has no callable.**
  `return function(x) … end` and calls of `require("m")(x)` make no edge.
- **Lua class libraries.** `Player()` through `__call`, and
  `local Player = Object:extend()` with `Player.super`, give no typed object;
  method calls on the result stay by name (`medium`).
- **`package.path` in Lua is not read.** A spec that adds a plugin directory
  to it and `require`s a bare name binds at `medium`, or not at all when
  several directories hold the name.
- **A Lua table filled by a computed key is named by the key's variable.**
  `{ [k] = function }` is the callable `t.k`, and `t.k()` binds it at `high`.
- **A Lua local given more functions than the fan-out cap** (test stubs) has
  no edge.

### Solidity

- **OpenZeppelin hook overrides.** Node-false row on `@openzeppelin/contracts`
  for `_update`, `_authorizeUpgrade`, `_beforeTokenTransfer`, `_msgSender`,
  ERC4626/Governor hooks; read `override_specifier`.
- **Uniswap v4, LayerZero, ERC-4337 rows.** BaseHook
  `_beforeSwap`…`_afterDonate`; `_lzReceive`, OFT `_debit`/`_credit`; ERC-4337
  `_validateSignature`/`_validateNonce`/`_validatePaymasterUserOp`/`_postOp`.
- **Hardhat tasks.** TS/JS row detected on `hardhat/config` for `task`,
  `subtask`, `setAction` (stargate-v2 95, kleros 7).
- **Axelar, Hyperlane, Echidna/Medusa/Halmos.** Rows for Axelar
  `_execute`/`_executeWithToken`, Hyperlane `_handle`, and fuzz-property
  prefixes `echidna_*`/`property_*`/`optimize_*`/`check_*`.
- **User-defined operators.** `using {add as +} for F global; … x + y` gives no
  edge to `add`.
- **State-variable initializers have no caller.** `uint z = calc();` in a
  contract, and a file-level `uint constant K = f();`, run `calc` and `f` with
  no edge; they belong to the contract's constructor, which may be unwritten.
- **Constructors that run unwritten.** `contract C is B` with no arguments for
  `B`, or `contract C is B(5)` with no constructor of its own, runs `B`'s
  constructor with no edge.
- **Public state variables have no callable.** `x.total()` for `uint public
  total` gives no edge, so an interface function such a variable implements
  has no link to it.
- **Remappings are guessed from path tails.** `remappings.txt` and
  `foundry.toml` are not read; a remapped import whose directories differ
  from the file's is `medium`, and two files with equal tails tie.

### Bash

- **argc, interactive hooks, APKBUILD, ebuild.** `# @cmd` comments as attributes
  (llm-functions); `export -f`, `PROMPT_COMMAND`, `preexec_functions+=`,
  `add-zsh-hook`, `zle -N`; ebuild `src_*`/`pkg_*` phases.
- **APPS claim for bash-acme.** bash-acme still claims no rule (e.g.
  `~bash-dispatch`).
- **bashunit, bash_unit, OpenRC, ShellSpec.** Rows for bashunit (`*.test.sh`),
  bash_unit, OpenRC and ShellSpec.
- **mcp-server-bash-sdk.** Add a Bash rule matching `tool_*` functions
  (muthuishere/mcp-server-bash-sdk).
- **A Bash function its includer provides.** `all.sh` sources `log.sh` and
  `build.sh`, and `build()` calls `log`: no edge unless the name holds `_` or
  `:`. Needs the reverse of the include closure. Few such calls in the corpus
  (kythe `error` 3, acme.sh `info` 2).
- **Bash wrappers in another file.** `retry 3 work` binds `work` only when the
  same file defines `retry` and `work`.
- **Two files sourced side by side that define one name** bind both at
  `medium`; the last sourced wins at run time. Needs to know whether the
  `source` is conditional.
- **Bash function names held in a variable.** `cb=work; "$cb"` and `for t in a
  b; do $t; done` only screen dead findings; no edge.
- **Bash here-documents.** The grammar (0.25.1) reads no substitution in
  backticks, and no `$(prog)` when the first one of the body comes after a
  line of text and an indent (a usage message): no edge to `prog`.
- **zsh files.** `.zsh` is not read, and an anonymous function `() { f }`
  loses the function around it.

### CMake

- **`cmake` detection misses most projects.** Add `detect_paths:
  &["CMakeLists.txt"]` and a test, so
  `find_package(Qt6|Python|GTest|CUDAToolkit)` trees are disclosed.
- **ament_cmake and catkin extras.** Detection row, then read
  `CONFIG_EXTRAS`/`CFG_EXTRAS` files as the package's CMake API (navigation2
  `nav2_package` 42 sites, `nav2_add_test` 34).
- **ESP-IDF `project_include.cmake`.** Path-keyed module-surface matcher making
  every component's `project_include.cmake` project-wide (fujinet
  `littlefs_create_partition_image`; xiaozhi-esp32 detection).
- **Zephyr and vcpkg.** CMake-side `find_package(Zephyr)` detection (zmk is
  silent) and vcpkg `portfile.cmake` disclosure.
- **A command passed on and called through a variable.** `apply(cb_a)` with
  `cmake_language(CALL ${fn})` in `apply`, and `foreach(f a b)
  cmake_language(CALL ${f})`, leave `cb_a` in the dead-code report. Read an
  argument that names an in-tree command as a value where a dynamic `CALL`
  exists in the tree. Rare: none of the 12 CMake repos measured does it with a
  literal name.
- **`.cmake.in` templates are not read.** A helper called only from a
  `configure_file()` template is reported dead, and `include()` of the
  generated file finds nothing. The reverse too: `config.h.cmake` and
  `x.pc.cmake` are templates of other formats and are parsed as CMake (12 files
  with parse errors in fujinet).
- **A conditional replacement of a built-in is `high`.** `if(Q)
  function(message) … endif()` then `message(a)`: the call may run the
  built-in, so the edge should be `medium`.
- **A definition under a condition inside a function hides the file's own.**
  Bash too (`shell_defs::reached`): `function(outer) if(X) function(f)
  endfunction() endif() f() endfunction()` beside a file-level `f` binds only
  the inner one, at `high`; both are possible. Needs the conditions around the
  call site, which references do not carry.
- **Files included side by side that define one command** (`include(a.cmake)
  include(b.cmake)`, both with `dup`) give two `medium` edges; the later one is
  in force when neither include is conditional.

### Nix

- **Import-free flakes are undetected.** Add `detect_paths: ["flake.nix"]` to
  `nix`. (`imports` paths are import records since 0.22.11.)
- **`nix` can enumerate flake outputs.** Methods row: `outputs`, `overlay(s).*`,
  `nixosModule(s).*`, `homeManagerModules.*`, `darwinModules.*`,
  `flakeModules.*`, `apply`, `check`/`merge`; nested `overlays`.
- **hercules-ci and colmena.** Rows for hercules-ci `herculesCI` and colmena
  `makeHive` hosts, after nested attribute names and the module-system item.
- **A Nix function wrapped in a call has no callable.** `f = lib.makeOverridable
  (x: x);` (also `lib.fix`, `lib.makeExtensible`): `f v` has no edge.
- **Nix paths built from a literal are not followed.** `import (./. +
  "/p/one.nix")` and `import "${self}/p/one.nix"` have no edge.
- **A Nix `with lib.x;` names no set.** `with lib.my.strs; quote 1` has no edge
  to the `quote` of `strs.nix`, though `lib.my.strs.quote 1` has.
- **Nix option values are not followed.** `cfg.hook 1` does not reach the
  function a module or test assigns to `programs.p.hook`. The two sites of
  `cfg.extraPython3Packages` and `cfg.extraPackages` in home-manager were
  `medium` guesses by name before 0.22.11.
- **A refused Nix call is counted unresolved, not external.** `x.generate` where
  `x = pkgs.formats.json { }` and the tree has some `generate` is nixpkgs' own:
  367 such sites in home-manager.

### Starlark

- **`bazel` can enumerate.** Functions named as values are references now;
  add registrars `rule`, `aspect`, `repository_rule`, `module_extension`,
  `macro`, `provider`…; a test rule for
  `unittest.make`/`analysistest.make`/`analysis_test`.
- **`bazel` detection.** `detect_paths` `MODULE.bazel`, `WORKSPACE(.bazel)`,
  `BUILD.bazel`, `REPO.bazel` (not bare `BUILD`), missing `@rules_*` prefixes;
  make `+` a cut in `prefix_keys` (`@@rules_python+//…`).
- **Tiltfile, `copy.bara.sky` and Buck2 files are skipped.** Claim `Tiltfile`,
  `.sky`, Buck2 `TARGETS`/`PACKAGE` as Starlark, then add a `buck2` row
  (`@prelude//`, `rule(impl = _impl)`, `anon_rule`, `bxl_main`).
- **Pixlet/Tidbyt.** Lifecycle row for `render.star`/`schema.star` rooting
  `get_schema` (779 of 1,095 findings on tidbyt/community); `handler=` arguments
  need capture.
- **Kurtosis.** cli row with `detect_calls` `import_module` rooting `run`
  (ethereum-package 378 -> 147, measured before 0.22.11), and make
  `import_module()` an import record. Calls of a module's members bind since
  0.22.11.
- **APPS claim for `bazel`.** Add `~bazel` to lua-kong if it still detects the
  rule (re-run cgg on it to confirm).
- **Tilt.** cli row (`ext://`), after the Tiltfile file-name fix.
- **Drone, Copybara, envd, lucicfg, ytt.** Drone `.drone.star` entry node,
  Copybara transforms, envd and lucicfg rows, and a detect-only ytt gap row.
- **Starlark repository mappings are not read.** `bazel_dep(name = "x",
  repo_name = "y")`, `local_path_override` and `local_repository(name, path)`
  say which directory a label's repository is; only `module(…)` and
  `workspace(…)` names are read. Fixture: `examples/MODULE.bazel` with
  `bazel_dep(name = "rules_x", repo_name = "rx")`, and `load("@rx//:defs.bzl",
  "m")` there: `m()` has no edge.
- **A Starlark function called only through a list built by `append`.** `L =
  []; L.append(f); for g in L: g()` gives no edge.
- **A Starlark parameter's default is not followed.** `def w(cb = f): cb()`
  gives no edge to `f`.
- **A Starlark function handed to another is not followed.**
  `partial.call(partial.make(f, 1))` reaches `_call`, never `f`.

### Fortran

- **PROGRAM units are never entries.** They are dead-code roots; let
  `fortran-program` enumerate them (app-fpm-fortran: 47).
- **test-drive.** A test rule (detect `testdrive`, `mctc_env_testing`;
  registrars `new_unittest`, `new_testsuite`); procedure values are recorded
  now (app-fpm-fortran: 314 lines). pFUnit `.pf` is minor.
- **`include 'mpif.h'` is not detection evidence.** Record Fortran `include 'x'`
  as an import record so MPI-via-include trees detect.
- **CCPP physics schemes.** Record `\section arg_table_<name>` comments as an
  attribute and root those schemes (ccpp-physics prototype: 216 roots, 174
  true).
- **pFUnit, f2py `.pyf`.** Read pFUnit `.pf` files (`@Test`; CTSM 75 files, 621
  tests) and f2py `.pyf` signatures (adflow: 95 of 120 procedures dead).
- **PETSc callbacks.** C/C++ lifecycle row with the PETSc callback registrars
  plus Fortran value refs (adflow: 9 of 9 dead).
- **MATLAB MEX and gtk-fortran.** Root `mexFunction` (Fortran and C/C++) and
  treat `c_funloc(f)` arguments as callback values.
- **Fortran calls of C.** `call cwork(1.0)` through a `bind(c, name="c_work")`
  interface body stops at the body (`m::cwork`); the C function `c_work` in
  the tree gets no edge, and C calling a `bind(c)` procedure gets none either.
- **Fortran procedure pointers.** A call through `p => square` or a component
  `o%f => cube` has no target; the assignments are read as uses only.
- **Fortran kinds.** Generic specifics that differ only by kind
  (`get_integer`, `get_integer_64`) all stay, at `medium`.
- **Fortran and `--dynamic-dispatch`.** A call on `class(t) :: x` reaches the
  binding of `t`; the flag adds no edge to the overrides of extending types.
- **Fortran argument types not read.** User-defined operators
  (`a .dot. b`), custom `implicit` statements, the rank of `sum(z, dim=1)` and
  intrinsics outside `cgg_core::fortran::intrinsic_result` (`matmul`,
  `reshape`, `transpose`) stay unknown. app-mom6-esmf keeps 74 sites over
  the fan-out cap.
- **fypp sources.** `.fypp` files are not read, so what a fypp module declares
  is unknown (fortran-stdlib: `to_string`, 163 unresolved sites in all).
- **Fortran intrinsic beside a hidden function.** `sum(a)` in a file that does
  not `use` the module with a function `sum` is unresolved as
  `candidates-in-other-files`; it is the intrinsic.
- **Blanks inside fixed-form names.** `call h e l l o` is legal fixed form
  and is not joined (app-fpm-fortran, `example_packages/fixed-form`).

### VHDL

- **VHDL design tops.** A top entity with ports is still reported dead, and
  nothing in the VHDL tells it from an unused one, so no small certain rule
  exists. What names it is outside the source: FuseSoC `toplevel:` and a
  Makefile variable (microwatt, `fpga/top-*.vhdl`, nine entities `toplevel`),
  a Vivado script's `set ip_top` (neorv32, `neorv32_vivado_ip.tcl`).
  Do it with the FuseSoC row.
- **OSVVM.** A test row plus `configuration_declaration` extraction so TestCtrl
  architectures bound by `use entity work.TestCtrl(arch)` are entered; avoid a
  tree-wide `attributes ["architecture"]` row.
- **UVVM.** Test row detecting `uvvm_util` and `uvvm_vvc_framework` with the
  OSVVM harness patterns.
- **FuseSoC and VUnit.** Read FuseSoC `.core` `toplevel:` and root VUnit
  `run.py` `pre_config`/`post_check` callbacks.
- **VHDL overloads told apart by their result.** `v := q.rand(1, 3);` keeps
  every `rand` that takes two integers, at `medium`: the type a call is used
  as is not read. About 440 calls of UVVM's `rand` and `randm`. Likewise a
  function and an enumeration literal of one name (`type st is (idle, busy);
  function idle return integer;` … `i <= idle;`) make no edge.
- **VHDL operators are no callables.** `function "+"(a, b : t) return t` has
  no node: calls in its body have no caller and `x + y` reaches nothing. An
  operator the tree defines also leaves
  every expression using that symbol untyped, so `s(i + 1)` stays at `medium`
  in such a tree.
- **VHDL standard functions without a known type.** `resize`, `shift_left`,
  `minimum`, `maximum` and `std_match` results and `v & v` of two vectors are
  untyped, so an overload set taking them stays at `medium`.
- **VHDL functions with arguments named like standard ones.** `resize(z)`, of
  a tree function `resize(x : integer)` and a `z` of unknown type, is `medium`
  also where `ieee.numeric_std` is not used; only names without arguments,
  types and constants are checked against the packages in use
  (`vhdl_types::standard_packages`).
- **VHDL generic defaults and later ports.** In `entity e is generic (g :
  integer := size); port (size : in integer);` the port, declared after the
  default, hides the function `size` of a used package, so the call is missed.
- **VHDL slice of a call without parentheses.** `s(tab(0 to 1))`, with
  `function tab return arr`, makes no edge to `tab` (`tab(1)` does).

### Apex

Found writing `dev_docs/languages/apex.md` (2026-12-04).

- **Apex reflection screen.** `Type.forName('Dyn')` and `newInstance()`
  screen nothing. No finding of the two corpus repos was traced to it.
- **Apex arguments of unknown type.** Overloads stay together at `medium`
  where an argument is an sObject field or an `Object` value (57 sites in
  app-npsp-apex). Field types are in the `.object`/`.field-meta.xml` files,
  so reading them is a new file reader.
- **Apex property reads give no edge under `--property-edges`.** Fixture:
  `public Integer size { get { return f(); } }` and `a.size` in a method.
  `apex_types` knows the receiver's type, so the edge is within reach.
- **Apex statements that begin with `Trigger.`** (`Trigger.new.size();`,
  `Trigger.newMap.get(id).addError('x');`) are a parse error of
  tree-sitter-sfapex, and their calls are lost. Inside another expression
  they parse. No such statement in the two corpus repos.
- **Aura objects under other names.** `var self = helper; self.load(c)` in a
  controller, `this.x()` in a controller or renderer, and `this.x()` in a
  callback (`action.setCallback(this, function () { this.x(); })`, where the
  first argument is the callback's `this`) are still matched by name, so a
  Lightning Web Component's method can be bound at `medium`.
- **Apex platform interface behind a base class.** `class B implements
  Callable` with a subclass that overrides `call`: a call on a `Callable`
  reaches `B.call` and not the override. An abstract `B` that leaves `call`
  out gives no edge for `b.call(…)`.

### SQL

- **SQL has only a trigger root rule.** Triggers are roots (`sql:trigger`);
  a tree of procedures without one still reports `no-roots-found`.
- **tSQLt test procedures.** Add a tSQLt rule (test names with spaces are
  reported dead).
- **Shell callers of SQL.** `db2 -tvf f.sql`, `db2 "CALL p"`, `psql -f` and
  `sqlcmd -i` name neither the SQL file nor the procedure they run. Looked at
  for 0.22.6: one corpus script names a literal in-tree file, and an edge
  needs a file node as its target.
- **MySQL `'it\'s'` and `# it's` comments.** The token grammar reads `\'` as a
  closing quote and does not know `#` comments, so an apostrophe there hides
  the routines after it. Fixture: `CREATE PROCEDURE a() BEGIN SELECT 'it\'s';
  CALL b(); END; CREATE PROCEDURE b() BEGIN SELECT 1; END;` loses `b`. T-SQL
  writes `'C:\'` as a whole string, so this needs a dialect test (backticks,
  `DELIMITER`, `ENGINE=`) before a same-length rewrite in `parse_source`. One
  corpus file with routines has the escape.
- **PostgreSQL bodies in plain quotes** (`CREATE FUNCTION h(a int) … AS
  'SELECT g(a)' LANGUAGE sql`): the calls in the string are not read. One
  corpus file writes a body so.
- **Nested block comments** (`/* a /* b */ it's */`, PostgreSQL and T-SQL):
  the comment ends at the first `*/`, and an apostrophe after it hides the
  routines that follow.
- **Oracle packages** (`CREATE PACKAGE BODY pkg AS PROCEDURE p …`): members are
  not callables, so `pkg.p(1)` binds nothing, and neither does a call without
  parentheses (`other_p;`). A new dialect, so a feature.
- **MySQL `CREATE EVENT … DO CALL p()`** has no callable, so `p` has no caller.
- **SQL `search_path`** (`SET search_path = two` in the file or on the
  function): a bare call with candidates in two schemas binds nothing.
- **SQL views, column defaults, checks and generated columns** that call a
  function have no callable; the call is a script statement, seen only with
  `--module-scope-calls`.

### Interface languages (Protobuf, GraphQL, OpenAPI, AsyncAPI, Smithy)

- **oapi-codegen, lighthouse, ariadne.** oapi-codegen PascalCase(`operationId`)
  methods on the handed-in server type; lighthouse `@field(resolver:)` /
  `Queries\X::__invoke`; ariadne `@query.field("x")` (verb `field`; Misago).
- **GraphQL and gRPC server rows still missing.** Ruby gruf, Elixir Absinthe and
  elixir-grpc (`use GRPC.Server`), and Swift grpc-swift server rows.
- **Smithy `@http` operations as entries (downstream request, 2026-12-04).**
  An operation carrying `@http(method: "GET", uri: "/x/{id}")` is a `network`
  entry routed `GET /x/{id}`, reached by HTTP clients through the existing
  `frameworks::http` matcher, and linked to the generated server-SDK handler
  of the operation in every language Smithy generates servers for (smithy-rs,
  smithy-typescript `*Handler`/`Operation` implementations, smithy-java,
  smithy-kotlin). smithy-rs is linked by its builder registration. Routes
  declared in an IDL rather than in code are otherwise invisible.
- **A Rust function passed under an alias has no reference edge.**
  `use h::get as gs; reg(gs)` has no edge to `h::get`, so a smithy-rs handler
  registered under an alias has no operation edge either.
- **The vendored Smithy grammar fails on some models.** 633 of 6,837 shapes in
  the protocol-tests corpus repo (199 files) are lost to parse errors, among
  them large service models. References to them are unresolved.
- **Files reached only by `$ref` are not read.** `$ref: 'schemas/Pet.yaml'` or
  `'./x.yaml#/Foo'` names a file with no `openapi:`/`asyncapi:` key, which cgg
  does not treat as a document.
- **OpenAPI path-level `parameters` have no caller.**
  `paths: {/p: {parameters: [{$ref: …}], get: …}}` gives no edge from the
  operations under the path.
- **Protobuf top-level `extend` and groups.** `extend Base { optional Leaf l =
  100; }` has no node, so no edge to `Base` or `Leaf`; a `group` is not a
  definition of its own.
- **GraphQL `schema {}` and directive arguments.** `schema { query: Query }`
  and `directive @auth(role: Role)` have no node to start an edge at.

### Assembly, HCL, Kivy, Lean and Verilog

- **Swift capabilities.** Swift needs a `signals()` override.
- **HDL design tops named outside the source.** Read cocotb runner
  `toplevel=`/`hdl_toplevel=` to name the DUT. A top module with ports that
  nothing instantiates is still reported dead at `medium`.
- **UVM.** A `uvm_pkg` test row, only for trees that hold UVM itself (its
  base classes are then in the tree and the outside-base root does not
  apply), and factory edges (`T::type_id::create`).
- **KV in `Builder.load_string`.** Read Kivy KV embedded in
  `Builder.load_string("…")` Python strings (3 of 7 corpus Kivy apps, 40 files).
- **Lean APPS row.** app-pfr-lean is a formalization, not an app: pick a real
  Lean application for `APPS`, or record the exclusion in `APPS_UNVERIFIED`.
- **Lake files, KV entries, `ENTRY()`.** `lakefile.lean` callables
  (`lean_exe`, `script`, `@[test_driver]`), KV entry nodes, linker `ENTRY()`.
- **Verilog macros that hold calls.** Macro bodies are not read, so a use of
  a macro defined as `f(1)` gives no edge to `f`, and a bare task name passed
  to a macro is no call.
- **SystemVerilog calls through a type parameter.** `class h #(type T=a); T x;`
  then `x.go()` gives none when several classes declare `go`; the default
  type, or the argument at the use, would name it.
- **SystemVerilog paren-less methods, `return new;` and constraints.**
  `x = o.f;` with `f` a method, `return new;` in a static `make`, and
  `constraint k { x < lim(); }` give no edge, so the callee is reported dead.
- **DPI imports.** `import "DPI-C" function int cf(input int a);` and a C
  `int cf(int a)`: `cf(1)` in Verilog gives no edge to the C function.
- **Thousands of same-named Verilog definitions are slow.** 5,000 copies of
  `module m` in one file take 2 s and 20,000 over 10 s (as in 0.22.13); so do
  as many nested `function f` or a chain of as many classes. Generated cell
  libraries use distinct names and are not affected.
- **Checkers and `config` units.** `checker ck(...)` is no callable, and its
  instances have no edge.
- **Lean members of untyped receivers.** A `match`, `obtain` or `intro` name has
  no type, so `x.f` is a guess on what the signature names, or no edge. About
  one sampled `medium` edge in six is wrong. Two forms stand out: `b.1.f` taken
  for `f` of the type of `b` itself (`b.1.tail` inside `Heap.tail`), and the
  arms of an `induction` on an outside type named like a constructor of the
  tree (`nil`). Typing a constructor pattern's names from the constructor would
  also bring back right edges that now need evidence.
- **A Lean field's default does not reach its sibling field.**
  `class C where a : Nat; b : Nat := a + 1` has no edge `C.b -> C.a`.
- **HCL references outside every labelled block have no edge.** `var.x` in a
  `terraform {}` block, or in the `inputs` of a `terragrunt.hcl`, has no node
  to start at. It does keep the variable out of the dead-code report.
- **Assembly inner labels split a function.** In `f: … loop: call h; jne loop`
  the call to `h` belongs to `loop`, a callable of its own, and nothing links
  `f` to `loop` when control falls through. Give a private label with no
  `call` to it to the function above, or add a fall-through edge. Hot path:
  almost every `.S` file. Fixture: `f: nop` / `loop: call h` / `jne loop`.
- **Go assembly functions.** `TEXT ·Foo(SB)` is no callable and a Go
  declaration without a body has no edge to it. Fixture: `foo_amd64.s` with
  `TEXT ·Foo(SB)` and `CALL ·bar(SB)`, `foo.go` with `func Foo()`.
- **x86inc symbol prefix.** `cglobal add_px` makes the symbol
  `<private_prefix>_add_px`, which C calls as `ff_add_px` or `x264_add_px`;
  no edge joins them. Read `%define private_prefix` and the build's `-D`.
- **Function macros of an included header.** A macro the file does not define
  and the builtin table does not name (`#include "asm.h"`, `MYFUNC(f)`)
  defines nothing. Expand `#define` and `.macro` of files reached by a
  relative `#include`/`.include`.
- **Assembly section stacks.** After `.pushsection .rodata` … `.previous` in
  the middle of a function, the calls that follow have no caller.
- **NASM `proc f`.** The NASM macro package's `proc f` defines nothing.
- **Assembly `--fanout-cap` on `main`.** Startup files far from more than
  five `main`s get no edge to any of them. Build files name the right one.
- **Kivy receivers built in place.** `Factory.Popup().open()` and
  `Popup().open()` have no type. Fixture: `on_press: Factory.Pop().open()`
  with two classes that define `open`.
- **Kivy `app.ctl.stop()`.** A field assigned in the app's `build` is not
  read as the receiver's type when another class has a `stop`.
- **Kivy `self.parent.f()`.** The parent widget in the rule tree is known and
  not used.
- **Nested Python class with the name of a KV rule.** `<A>:` links to
  `A.f` and to `outer.A.f`, both `medium`; only a module-level class can be
  the rule's.
- **Large KV files are quadratic.** 5,000 rules (0.4 MB) take 9 s, before and
  after 0.23.1.

### QL

- **A predicate passed as a module argument has no reference.** In
  `MakeP<step/1>` nothing links to `step`.
- **Members of a call's result are matched by name.** `x.getA().getB()` is
  not typed from `getA`'s declared result; this is most of what is left
  unresolved in QL (about 29,600 calls in the corpus repo, 25,000 of them over
  the fan-out cap).
- **A long chain of QL module imports uses gigabytes.** 20,000 modules in one
  file, each importing the one before (`module M2 { import M1 … }`), take over
  50 s and 12 GB, in 0.23.0 too.

## Client ↔ server links

- **tRPC server-side callers.** `createCaller(…)`/`caller.a.b()` and RSC
  `api.a.b()` with no verb should link to procedures.
- **GraphQL gaps.** Add Saleor `perform_mutation`, graphql-ruby
  `resolver_method:`, and the genqlient, StrawberryShake, Rust graphql_client,
  Dart and Ruby graphql-client clients.
- **Queue gaps.** Add Java/Kotlin and TS Temporal, AWS SDK `sendMessage` →
  SQS-triggered Lambda, Spring Cloud Stream bindings, Faust, BullMQ job-name
  narrowing and RQ `@job` `.delay()`.
- **Phoenix channel tests.** `push(socket, "event", …)` in a `ChannelCase`
  test links nothing: ExUnit `test` blocks are not callables, so the call
  has no caller.
- **In-process event gaps.** Add blinker and pyee rules; make `laravel-events` a
  `CHANNEL_SERVERS` protocol; follow event-type inheritance; fix MediatR
  precision (~14/20: sibling-sample handlers, open generics).
- **Wails v3.** Wails v3 services are not read by `bridges/wails.rs`.
- **STOMP gaps.** Add Swift STOMP clients, class-level `@MessageMapping`
  prefixes and Python stomp.py; no corpus app exercises `spring-message-mapping`
  (in `APPS_UNVERIFIED`).
- **JS queue consumers.** Options-key matcher for kafkajs `run({ eachMessage,
  eachBatch })` and sqs-consumer `handleMessage`; JS SQS and Pub/Sub consumer
  rows.
- **gRPC-js and Connect servers.** Read `server.addService(def, { m })` maps and
  connect `router.service(S, { m() {} })` as rpc implementations or entries.

## Corpus additions

- `NeuralNotwerk/Glint-Decision-Server` (Rust host loading C-ABI backends in
  SYCL, HIP, CUDA and Vulkan by symbol name).
- `jagrosh/MusicBot` (Java, jda).
- `tess1o/geopulse` (Java, CDI observers, Quarkus).
- `halirutan/IntelliJ-Key-Promoter-X` (Java, IntelliJ platform).
- `jenkinsci/configuration-as-code-plugin` (Java, Jenkins plugin, jmh).
- `freeplane/freeplane` (Java, swing; takes the swing claim from JabRef).
- `jreleaser/jreleaser` (Java, picocli).
- `minecraft-dev/MinecraftDev` (Kotlin, IntelliJ platform).
- `home-assistant/android` (Kotlin, FCM, room3, lifecycle, KSerializer, KSP,
  tiles).
- `oss-review-toolkit/ort` (Kotlin, clikt, kotest).
- `lavalink-devs/Lavalink` (Kotlin Spring Boot).
- `gotson/komga` (Kotlin Spring Boot).
- `kernitus/BukkitOldCombatMechanics` (Java and Kotlin, bukkit).
- `zachbr/Dis4IRC` (Kotlin, jda).
- `SkyHanniStudios/SkyHanni` (Kotlin, fabric, detekt, KSP).
- `KotatsuApp/kotatsu-syncserver` (Kotlin, ktor `application.conf` module).
- `darkoperator/Posh-SSH` (C#, cmdlets).
- `lookup-foundation/RevitLookup` (C#, Revit, mvvm-toolkit).
- `Revolutionary-Games/Thrive` (C#, godot, godot-signal, benchmarkdotnet; 1.8 GB
  checkout).
- `PixiEditor/PixiEditor` (C#, avalonia, xaml, xunit).
- `MUnique/OpenMU` (C#, Dapr, blazor-jsinterop).
- `Squidex/squidex` (C#, GraphQL.NET, xunit, aspnet-mvc).
- `kwsch/SysBot.NET` (C#, Discord.Net).
- `poppastring/dasblog-core` (C#, Coravel, aspnet-mvc, xunit).
- `crgimenes/neko` (Go, ebitengine).
- `m110/airplanes` (Go, ebitengine false-positive check).
- `oliver006/redis_exporter` (Go, prometheus collectors, net-http).
- `PeerDB-io/peerdb` (Go, a real temporal app).
- `JioTV-Go/jiotv_go` (Go, a real fiber app).
- `awslabs/ssosync` (Go, a real aws-lambda-go app).
- `frain-dev/convoy` (Go, asynq; per-file gating regression).
- `photoview/photoview` (Go, gqlgen, embedded bases).
- `svix/svix-webhooks` (Rust, sea-orm hooks).
- `infinition/waveshare-watch-rs` (Rust, embedded-rt on ESP32).
- `afternoon/microgroove` (Rust, the only real RTIC app found).
- `Headline/discord-compiler-bot` (Rust, serenity).
- `a16z/helios` (Rust, jsonrpsee).
- `reacherhq/check-if-email-exists` (Rust, warp, lambda-runtime).
- `stumpapp/stump` (Rust, apalis, async-graphql, axum, tauri).
- `valeriansaliou/vigil` (Rust, actix-web, rmcp).
- `qdrant/qdrant` (Rust, tonic).
- `MoreTore/connect-killer` (Rust, loco-rs).
- `supabase/supavisor` (Elixir with rustler NIFs).
- `ubicloud/ubicloud` (Ruby, roda `hash_branch`, gRPC, Sequel, puma).
- `huginn/huginn` (Ruby, migrations, rufus-scheduler, Liquid tags).
- `gollum/gollum` (Ruby, a real Sinatra app).
- `kimai/kimai` (PHP, a real symfony and phpunit app).
- `twitter/the-algorithm` (Scala: finagle, guice, beam), once its rows exist.
- `scala-steward-org/scala-steward` (Scala: munit, IOApp, http4s).
- `FeatherCMS/feather` (Swift: Hummingbird, swift-openapi, service-lifecycle).
- `Hammerspoon/hammerspoon` (ObjC: AppKit, Lua C API, XCTest; ~159 MB).
- `monal-im/Monal` (ObjC: UIKit, app extensions, XCTest; ~204 MB).
- `flipperdevices/flipperzero-firmware` (C: Flipper apps, FreeRTOS).
- `Logflare/logflare` (Elixir: Broadway, GenStage, Rustler, gRPC, Ecto.Type).
- `supabase/realtime` (Elixir: phoenix-channel, phoenix-socket).
- `teslamate-org/teslamate` (Elixir: GenStateMachine, Tortoise, WebSockex).
- `glific/glific` (Elixir: Absinthe, Oban).
- `emqx/emqx` (Erlang: minirest, OTP).
- `processone/ejabberd` (Erlang: hooks, IQ handlers).
- `jenkins-infra/pipeline-library` (Groovy: Jenkins `vars`).
- `morpho-org/morpho-blue` (Solidity, Foundry).
- `safe-global/safe-smart-account` (Solidity, Hardhat; `fallback`/`receive`).
- `kleros/kleros-v2` (Solidity; OpenZeppelin hooks, Chainlink VRF, Hardhat
  tasks).
- `hoppscotch/hoppscotch` (TS, nestjs-graphql; 224 resolver methods dead).
- `EmergenceAI/Agent-E`: after an AG2 row and curried registrars.
- `Beever-AI/beever-atlas`: after a Google ADK row.
- `FradSer/mcp-server-mas-sequential-thinking`: Agno + FastMCP; `mcp-python`
  exists.
- `google-gemini/gemini-cli`: check the 400 MB limit and that it is an app; A2A
  JS needs a row.
- `cloudflare/mcp-server-cloudflare`: confirm it is an app; needs the `.d.ts`
  dead-code fix.
- `brightdata/brightdata-mcp`: after the FastMCP TS row.
- `ALwrity/ALwrity`: after the CopilotKit row.
- `CrossPaste/crosspaste-desktop`: after the MCP Kotlin SDK row.
- `six2dez/burp-ai-agent`: after the MCP Kotlin SDK row.
- `sbroenne/mcp-server-excel`: `mcp-csharp-sdk` exists.
- `charmbracelet/crush`: after the fantasy row.
- `grafana/mcp-grafana`: `mcp-go-sdk`; `MustTool` needs wrapper propagation.
- `isaacphi/mcp-language-server`: `mcp-go` exists.
- `infinilabs/coco-server`: after the LangChainGo interface table.
- `evilsocket/legba`: `rmcp` exists.
- `bosun-ai/kwaak`: after the Swiftide row and derive matcher.
- `santiment/sanbase2`: after the Anubis row and the Elixir `@spec` fix.
- `pass-agent/loomkin`: after the Jido row and the `@spec` fix.
- `leancodepl/marionette_mcp`: after the `mcp_dart` row.
- `simonpcouch/side`: after R value refs.
- `mattt/iMCP`: after the MCP Swift SDK row.
- `Cog-Creators/Red-DiscordBot` (Python, discord.py cogs).
- `simonw/llm` (Python, pluggy).
- `jrnl-org/jrnl` (Python CLI).
- `father-bot/chatgpt_telegram_bot` (Python, telegram bot).
- `BEDOLAGA-DEV/remnawave-bedolaga-telegram-bot` (Python, aiogram).
- `alexta69/metube` (Python).
- `fpganinja/taxi` (Python, pyuvm).
- `me2sy/MYScrcpy` (Python, KivyMD).
- `danny-avila/LibreChat` (JS/TS).
- `darkreader/darkreader` (TS, browser extension).
- `eritislami/evobot` (TS, Discord bot).
- `paperwm/PaperWM` (JS, GNOME Shell).
- `Openpanel-dev/openpanel` (TS).
- `kyantech/Palmr` (TS).
- `louislam/uptime-kuma` (JS).
- `grinev/opencode-telegram-bot` (TS, telegram bot).
- `Shelf-nu/shelf.nu` (TS).
- `aardappel/treesheets` (C++: wxWidgets), with the wx row.
- `JanSeliv/Bomber` (C++: Unreal Engine), with the Unreal row.
- `marty1885/paroli` (C++: Drogon), with the Drogon row.
- `phpredis/phpredis` (C: PHP extension).
- `pgvector/pgvector` (C: PostgreSQL extension).
- `cilium/pwru` (C: eBPF).
- `puma/puma` (C: Ruby C extension).
- `tbamud/tbamud` (C: Unity tests, c-callbacks).
- `Phineas/lanyard` (Elixir: plug-router real-app evidence).
- `helium/router` (Erlang: elli).
- `tonesto7/echo-speaks` (Groovy: Hubitat app).
- `firstBitMarksistskaya/jenkins-lib` (Groovy: Jenkins vars and src, junit).
- `nf-core/rnaseq` (Nextflow), once `.nf` is read.
- `Coffiie/discord_open` (Dart): serverpod.
- `dart-lang/pub-dev` (Dart): shelf, shelf_router.
- `dart-lang/site-www` (Dart): jaspr.
- `laurentlb/shader-minifier` (F#): bolero, elmish, generic bases.
- `iminashi/Rocksmith2014.NET` (F#): avalonia FuncUI, expecto.
- `danne931/akka-dotnet-bank` (F#): akka, aspnet-minimal, signalr, expecto.
- `simonmichael/hledger` (Haskell): yesod.
- `avh4/elm-format` (Haskell): tasty-discover.
- `NorfairKing/smos` (Haskell): sydtest, yesod, servant.
- `unisonweb/share-api` (Haskell): servant generic records.
- `CSCfi/rems` (Clojure): re-frame, secretary, mount, compojure.
- `clojars/clojars-web` (Clojure): a real compojure app, 34 routed entries.
- `puppetlabs/puppetserver` (Clojure): trapperkeeper, clojure-test.
- `bcpierce00/unison` (OCaml): C stubs, `Callback.register`, lablgtk3.
- `janestreet/magic-trace` (OCaml): Jane Street Command, ppx_expect.
- `robur-coop/albatross` (OCaml): cmdliner outside `bin/`, alcotest, C stubs.
- `0install/0install` (OCaml): OUnit2, lablgtk.
- `ocaml-sf/learn-ocaml` (OCaml): cohttp server, js_of_ocaml, cmdliner.
- `ComputerAidedLL/click-and-collect` (OCaml): real Opium `App.get`/`App.post`
  routes.
- `metacpan/metacpan-api` (Perl): moose, catalyst, plack, test-more.
- `rjbs/Dist-Zilla` (Perl): App::Cmd, moose.
- `bugzilla/bugzilla` (Perl): mod_perl, TheSchwartz, Perl lifecycle.
- `imbs-hl/ranger` (R): Rcpp tables, `R_init`, `.Call`.
- `ashbaldry/designer` (R): golem shiny app via NAMESPACE.
- `JuliaRegistries/Registrator.jl` (Julia): HTTP.jl.
- `JuliaPluto/PlutoSliderServer.jl` (Julia): HTTP.jl.
- `MilesCranmer/AirspeedVelocity.jl` (Julia): Comonicon.
- `KelvinTegelaar/CIPP-API` (PowerShell): Azure Functions, module.
- `ChrisTitusTech/winutil` (PowerShell): pester.
- `dataplat/dbatools` (PowerShell): module exports.
- `PowerShell/PSReadLine` (PowerShell): InvokeBuild.
- `demogorgonz/OpenGSMGateway` (PowerShell): Pode.
- `ochi-team/ochi` (Zig): httpz `dispatch`.
- `lightpanda-io/browser` (Zig): `export fn`, zig-build, zig-test.
- `tomasklaen/uosc` (Lua, mpv script).
- `benjames-171/defold-games` (Lua, Defold; after `.script` support).
- `tukui-org/ElvUI` (Lua, WoW Ace3).
- `flayerlabs/flaunchgg-contracts` (Solidity, Uniswap v4 hooks).
- `stargate-protocol/stargate-v2` (Solidity; LayerZero, Hardhat tasks).
- `liquity/bold` (Solidity, Foundry; a real `solidity-public` app).
- `morpho-org/metamorpho` (Solidity; relative `../lib/` imports).
- `wfxr/forgit` (Bash; alias registrations, bashunit).
- `sigoden/llm-functions` (Bash, argc).
- `rcaloras/bashhub-client` (Bash, bash-preexec hooks).
- `78/xiaozhi-esp32` (CMake, ESP-IDF detection).
- `mitchellh/nixos-config` (Nix module system).
- `srid/nixos-config` (Nix, flake-parts).
- `dolphin-emu/sadm` (Nix, colmena).
- `pixie-io/pixie` (Starlark, bazel).
- `tidbyt/community` (Starlark, Pixlet).
- `ethpandaops/ethereum-package` (Starlark, Kurtosis).
- `landaire/wows-toolkit` (Starlark, Buck2).
- `xenia-project/xenia` (Starlark, Drone).
- `kubernetes-sigs/cluster-api` (Starlark, Tilt).
- `ESCOMP/CTSM` (Fortran; ESMF/NUOPC, pFUnit).
- `NCAR/ccpp-physics` (Fortran, CCPP schemes).
- `mdolab/adflow` (Fortran; PETSc, f2py).
- `dftd4/dftd4` (Fortran; `bind(c)` API, test-drive).
- `grimme-lab/xtb` (Fortran; PROGRAM units, test-drive).
- `airhdl/spi-to-axi-bridge` (VHDL; OSVVM TestCtrl and configurations).
- `isentropic-fpga/OpenJLS` (VHDL, OSVVM testbenches).
- `kubeflow/katib` (grpc-python, grpc-go, descriptor linker).
- `lldap/lldap` (Rust, juniper; replaces examples-only evidence).
- `riscv-software-src/opensbi` (assembly extraction).
- `lowRISC/ibex` (SystemVerilog; UVM, DPI-C).
- `torvalds/linux` (C, a sparse checkout; claim `linux-export` on it).

## Docs

- **Stale rule gap text.** Re-check the `gap:` strings of the
  Phoenix, Swift, Dart, C/C++ test, PHP and Rust framework rows: the 0.22.0
  round edited them after the others were re-checked.
