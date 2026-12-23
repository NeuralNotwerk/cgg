# Backlog

Work that is known and deliberately deferred. Nothing here is scheduled.
Each bullet says only what is left; finished items are deleted, and their
record is `CHANGELOG.md` and the git history. When an item ships, delete
its bullet here and describe it in `CHANGELOG.md`.

The last round (0.22.0, 2026-12-22 to 12-23, `integrate/bugstomp`) worked
through every item then listed as P0 or P1. It closed most, narrowed the
rest to what is written below, and added the gaps it found on the way.
Where its stages disagreed, the point was settled on a fixture. Bullets it
did not touch rest on the audit of 2026-12-21 against 0.20.2 (`330d1204`):
code at HEAD plus a pinning test or a fixture run for each. "The P0 round"
in a bullet means the one released in 0.21.0.
Within each section the older bullets come first, most impactful first;
the 0.22.0 round's additions follow them.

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
| 0.22.1 | Python, JavaScript/TypeScript, Java |
| 0.22.2 | C#, Go, C and C++ |
| 0.22.3 | Kotlin, Rust, PHP |
| 0.22.4 | Swift, Dart, Scala |
| 0.22.5 | Ruby, Objective-C, PowerShell |
| later | the other T3 and T4 languages, two or three at a time |

A shared-code fix that also corrects another language ships with it. An
analogue that needs its own work is written down for that language's group.

### P0: wrong or silently missing edges in common code, and safety

None. 0.22.0 fixed the items listed here for 0.21.0, and the one its round
found; what is left of the C++ construction item is P1.

### P1: other core bugs, popular frameworks, wrong opt-in facts

#### Core resolution, T1 and T2

- JS/TS: A plain JavaScript field assigned in the constructor is untyped;
  A capitalised value is not typed
- Java: A static call binds an unrelated nested namesake (a wrong `high`)
- Python: Python dicts of objects still unread; The Python call-operator
  lookup reads types file-wide
- Go: Go locals holding a method's result are untyped; Go `type A B` over a
  struct has no fields
- C#: C# accessors of ordinary classes read `medium` dead
- C++: C++ constructions still without an edge; C++ types named in lower
  case type nothing; C++ smart pointers from a function result have no
  pointee
- Kotlin: A Kotlin interface is reported as a dead constructor; Kotlin
  operator uses on unnamed receivers

#### Core resolution, T3 and T4

- Swift: Swift bare calls to another file's function get no edge; Swift
  module-qualified bases (a wrong `high`)
- Swift, Dart, Scala: Member chains still untyped
- Dart: Dart top-level variables read from another file are untyped; Dart:
  a named constructor without a body is not extracted (a wrong `high`)
- Objective-C: Inherited Objective-C `[self m]` in another file
- Scala: Calls into Scala classes from Java, Kotlin and Groovy
- PowerShell: A PowerShell call on the same line after `param(...)` is lost
- Ruby: Ruby `include` inside a `module` records no bases

#### Frameworks and test runners: false dead code and missing entries

- C#: NUnit `[ValueSource("name")]` providers are dead at `high`
- JS/TS: Vuex actions called by string; Route object leftovers;
  File-convention leftovers
- Rust: Rust route closures mint no handler
- Go: Go function literals and wrapped functions in struct fields
- PHP: Rule rows (PHP), rest; PHP constructors of classes only a container
  finds
- Kotlin and Java: More host-constructed rows
- Swift: Swift attributes on properties, and raw identifiers

#### Wrong facts in the opt-in reports

- `--externals`: Member chains that cross libraries; Kotlin lowercase
  top-level imports name their own library
- cgg-taint-trace misses common JavaScript value flows
- Channels: Mount prefixes not read

### P2: features, long tail, measurement

In this order:

- Core resolution left in T1 and T2, wrong or `high` edges first: PHP
  `$this->m()` is `high` with a subclass override of `m`; A class static is
  reached through a value that hides the class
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
- **Java/C# interface-typed receiver binding a lone in-file implementation.**
  A receiver typed by an interface may bind the one implementation in the
  calling file at `high` rather than the declaration; unmeasured, so check
  on the corpus before deciding it is wrong. Not reproduced on fixtures
  (field, `this.` field, cast, `var`), which bind the interface
  declaration at `high` (P0 round, 2026-12-21); a corpus measurement is
  still to do.
- **Per-file gating left (Scala, C, Ruby lib mixins).** Ruby, PHP, Dart,
  Elixir, Perl, Erlang, Haskell and C# are gated. Scala needs in-tree value
  imports (`import profile.api._` of a self-type) and package objects; C
  rules' verbs are library-prefixed and their headers arrive through SDK
  headers, so C may stay tree-scoped. Ruby still loses callbacks and routes
  written in a module or block that a class mixes in or extends
  (`included do … end` in `lib/` of a non-Rails layout, Padrino's
  `App.controllers do`, grape-swagger's `DocMethods`): a class-chain unit
  would recover them.
- **Durable Objects without `extends`.** JS worker rules enter only the
  default export since 0.19.2; a Durable Object class that does not
  extend `DurableObject` is not entered.
- **Mount prefixes not read.** A routes file mounted at more than one prefix
  keeps its local path, with the router's own prefix, in the entry name. A
  class prefix written as a constant of another file
  (`@RequestMapping(Paths.USERS)`) is not read, nor is a client's base
  imported from another file: such a client links only by two or more
  trailing segments. Rust functions reached through `crate::` or `super::`
  in `.nest`/`.configure` are not followed. FastAPI joins prefix and path as
  text, cgg with a slash: `APIRouter(prefix="/skills")` with
  `@r.post(":upload")` is named `/skills/:upload`, not `/skills:upload`.
  Telling two routers of one file apart at a mount in another file is Python
  only; in other languages the mount covers the whole file. A Python helper
  that mounts its parameter is followed only from calls in its own file. koa
  routes are entries only on receivers named `router`, `api` or `app`.
- **CodeIgniter 3 `routes.php`** (`$route['x'] = 'c/m'`) is not read.
- **devise-omniauth enters every public member** of the callbacks
  controller, not only provider actions.
- **Elixir `@impl` as an override.** `@impl` marks a callback but does
  not cap a dead finding as `implements-external-contract`.
- **Mojolicious test callbacks.** 0.19.2 lost 3 `high` edges into Mojo
  test callbacks (`$t->get_ok` handlers); check whether they were right.
- **Empty-subclass lookup in Ruby and PHP.** With
  `class Mid extends Base {}`, `$m = new Mid(); $m->run()` binds only
  `Base.run`, the right method, but at `medium` (`name-only`); so does
  Ruby's `Mid.new.run`. Scala's is `high`.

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
- **Route constants not read.** A path built by concatenation
  (`routes.Base + "/x"`), and a constant of another file inside a decorator
  or annotation (`@api.get(paths.USERS)`, `@GetMapping(Paths.USERS)`), give
  no route. Neither does any constant of another file in Ruby (Sinatra
  `get P::USERS do`) or Kotlin (Ktor `get(Paths.USERS) { }`). Java
  registrars are unchecked.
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
- **Typed fields: Scala owner-less methods.** Give Scala methods whose class
  header failed to parse an owner, so field-typed calls bind.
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
  Apex externals are 0% attributed (`System.debug` is `unattributed`); F#,
  Julia and PowerShell are not in `OVERLOAD_ARITY_LANGS`; Perl, Fortran, R,
  Bash, PowerShell, Solidity, Nix and CMake record no value references
  outside registrar arguments.
- **Class records are not extended for the new `super` walk.** The
  `class-bases` view refs that 0.19.1 reads for `super` in TS/JS, Dart
  and Swift do not feed `ClassDecl`, so `--dynamic-dispatch` fan-out for
  those languages is unchanged.
- **A module-level call that binds is still listed as unresolved.** It roots
  its target for dead code but gives no edge, so the audit keeps the site
  (seen in Elixir and PowerShell). Elixir `use M` adds about 650 such
  records on app-plausible-phoenix.
- **Two web frameworks in one file label each other's routes** (gin and
  httprouter; Hono and Express in Deno): each registration gets one entry
  per framework.
- **Member chains still untyped (Swift, Dart, Scala).** A chain headed by a
  variable or a field (`a.store.log.put()`, `self.store.log.put()`) fans out
  by name: only one that starts at a type or a construction is read
  (`member_types::Members::settled`). A trailing closure or type arguments
  in the middle stop the reading, and members of all in-tree types of one
  name are pooled, so where they disagree the chain is untyped (`LibIndex`
  could narrow them by the file's imports).
- **Extension methods bind whatever the receiver's type is (Swift, Scala).**
  `s.e1()` on a `String` reaches `Int.e1`, and a Scala implicit class or
  `extension` method likewise, at `medium`.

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
  stay in the library; it is short, so correct sites are lost too (litestar
  `Request.app.emit`, httptest `NewRequest(…).Header.Set`). Naming the
  member's real library needs per-library return types.
- **Receiver-follower gaps** (`externals/receivers.rs`): inherited-method
  attribution through a base chain (Doctrine `findOneBy` on an in-tree
  repository extending a library class); loaders `LIBRARY_LOAD_APIS` does
  not list (`ffi.loadlib`); a C# fluent chain through `global::System`;
  Perl and PowerShell bindings; bluebird/Q `then` is the library's own
  (211 sites given up), Spring `UriComponents.encode()` returns an
  object (13), and libloading/`NewLazyDLL`/koffi handles are no longer
  followed; `r = s.get(u); r.json()` and JVM `toString` on a member chain
  stop the follower, and so does a member of an in-tree class that
  returns a library value. The bindings walk costs time in TS-heavy repos with
  little output (rn-expensify +6.3% under `--externals=all`).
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
  - a hand-off through a typed variable (`x::m`, a C# `x.M` method group)
    is not bound, because type propagation runs before the records exist;
  - Java `X.this::m` and methods of anonymous JS/TS classes;
  - wholesale imports (Dart unprefixed, Python `*`, Rust glob, Scala
    wildcard, C# `using static`, Swift module-wide) are not followed;
  - fields inherited from another file, and C++ fields declared only in a
    header, are not seen as data;
  - same-package Java/Kotlin constructor references bind only at
    `medium`, and Dart cross-file constructor tear-offs not at all
    (a Dart construction resolves to nothing cross-file), so neither is
    listed.

- **DB connection and cursor locals left unattributed after 0.19.4.**
  `with E as conn`, library factories taken out by name
  (`from sqlalchemy import create_engine`) and operator results are
  followed since 0.19.4. What remains (DB-API names on conn/cursor-like
  receivers over the 64 corpus repositories calling them, by binding
  shape): untyped parameters (pytest fixtures, mostly; a deliberate
  stop), Java `Connection`/`Statement` locals whose types come through a
  wildcard `import java.sql.*` (no name binds them), connections made by
  an in-tree wrapper (`from app import db; db.connect()`: the program's
  value), and engines bound twice in one scope. Operator results: a
  name reassigned through its own operator (`p = p / "x"`) is not read
  (self-reassignment covers member calls only); Ruby `Pathname#/`
  needs `Pathname` values followed at all (a `require` binds no name);
  C#/Swift/Dart operators on platform types (`DateTime + TimeSpan`) need
  those platform types followed first. (2026-12-18)
- **Native and process exit gaps left after 0.19.3.** A Haskell or OCaml
  foreign declaration used from another file, and a Kotlin JVM `external` in
  a file with no `loadLibrary` call, keep the placeholder library; OCaml
  `Dl.dlsym` and a JNA `INSTANCE` used from another file are not read; a
  Groovy `c.execute()` on a variable holding the command is not counted;
  bash `eval` of a quoted multi-word assignment stays `<dynamic>`; Julia
  `run(pipeline(…))` adds an extra `<dynamic>` `run`; an HCL `local-exec`
  hangs off its provisioner block. (2026-12-18)
- **Fields of outside types that still bind by name.** A call on a field
  keeps its `medium` in-tree guess when a Swift or Dart file imports several
  modules, none of which names the type (a Dart `show` does), when the tree
  extends the Swift type, or when an inherited field's type is imported only
  by the base class's file.
- **An outside interface implemented through an outside base.** A field
  typed `Resource` keeps its in-tree reading only when an in-tree class
  names `Resource` as a base. With `class R extends AbstractResource`,
  `resource.isReadable()` reaches no `R.isReadable` (java-spring-batch).
- **Swift and C++ receivers under `--externals`.** A Swift `import` is no
  wildcard, and C++ is not in `BINDING_LANGS`, so calls through a field of a
  library type stay unattributed, with and without `this`/`self`.
- **Kotlin lowercase top-level imports name their own library.**
  `import kotlinx.coroutines.launch` gives library
  `kotlinx.coroutines.launch`, not `kotlinx.coroutines`: no capital marks it
  as a name.
- **PHP `STRLEN` is unattributed under `--externals`**, while `strlen` is
  stdlib: PHP function names ignore case.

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
- **Flask-AppBuilder `@expose(…, methods=[…])` listing several methods
  is not read**, so its routes match clients of any method (a single
  method is read).
- **cgg-taint-trace misses common JavaScript value flows.** With `run(x)`
  calling `cp.exec(x)` and `src()` returning `process.env.X`, no flow is
  found for `[src()].forEach(v => run(v))`, `const f = run; f(src())`, a
  promise resolved with `src()` and awaited or `.then`-ed, `tbl.go(src())`
  through an object literal, a node-style callback `cb(null, src())`, or a
  class field set in the constructor and read in a method. Python finds its
  analogues except a module global, a field set in another method, and a
  handler registered in another module's dict.
- **cgg-taint-trace: one origin per source selector and place.** A label
  carries no origin, so where two reads matched by one selector meet at a
  sink only the first the analysis reached is shown, and which one depends
  on pass order (documented in the README). Showing all needs an origin in
  `Label::Real` or a witness list per label.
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
- **cgg-taint-trace SQL sinks inside driver callbacks.** mysql
  `connection.query(…)` inside a `pool.getConnection(cb)` callback is not
  traced (a closure limitation of the tracer, the same with a regex sink).
- **Rolled-up JSON lists no unresolved records.** A rolled-up document
  carries `metrics.unresolved_calls` but not the records, which name
  callables the groups replaced; decide whether to map them onto groups.

### Follow-ups from 0.20.2 (2026-12-21)

- **Objective-C protocols declared only in a `.h`** have no callable, so
  no protocol→implementation edge; and the dead-code `overrides_below`
  evidence still matches Objective-C methods by first keyword only.
- **C++ classes inside `.mm` files are not extracted** (the ObjC grammar
  yields no node for `class A { … }`).
- **Node: a non-object `options` is accepted.** `analyze(dir, 7)` and
  `analyzeSync(dir, 7)` run with defaults instead of failing.

### Requests from a library caller (2026-12-18, against 0.19.2; minor release)

- **Groovy and Scala user registrars.** Neither plugin captures registrar
  arguments, so the `registrars` of a user `[[framework]]` rule match
  nothing there.
- **`--externals`: imported receivers left after 0.19.4.** Kotlin
  `object`/companion members (the grammar reads a top-level `object` as an
  expression, so its `val`s are no bindings, even within one file); C#,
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
- **Rust tuple results of free functions are untyped.**
  `let (a, b) = pair()`; tuple types, tuple expressions and method chains
  are typed. A unit-struct value (`let b = B;`) is untyped too.
- **A private `use` of a type does not settle the type for the modules below
  it.** `use self::field::FieldElement;` in `arithmetic.rs`, then
  `use super::FieldElement; FieldElement::new()` in `arithmetic/x.rs`,
  reaches the right type only by name, at `medium`. Private `use`s enter the
  re-export map for modules only.
- **A Rust macro and function of one name are not told apart.** With
  `pub fn reply()` beside `macro_rules! reply`, an imported `reply(…)` and
  `reply!(…)` each bind both, at `medium`. The call record does not say
  which form was written.
- **A Rust `Vec<T>` receiver binds a cross-file trait's declaration**, not
  the impl for `Vec<T>` (`medium`; app-salvo-examples).
- **`Node::kind()` binds to an in-tree `kind`.** On cgg itself, `n.kind()`
  on a tree-sitter `Node` gets a `medium` edge to `cs_project::Using::kind`,
  the only in-tree `kind`.

## Performance

- **0.22.0 takes 12.5% longer than 0.21.0 over the corpus** (median +12.2%;
  repos whose edge count hardly moved, +11.5%). The cost is spread over many
  small additions; no single cause is left.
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

## Languages and frameworks

### Python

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
- **Python dicts of objects still unread.**
  `for a in AGENTS.values(): a.run()`, a dict re-exported through a package
  `__init__`, a dict of bound methods, and a call inside the subscript of a
  registrar argument (`add_node("x", AGENTS[pick()].run)`). A plain untyped
  parameter (`agent.run`) stays unbound by design.
- **SSM API steps.** `aws:invokeLambdaFunction`, `aws:executeAwsApi` and
  `aws:executeAutomation` steps should become externals or links to the in-tree
  Lambda/automation; API-only SSM documents are not read at all.
- **Queue route labels take any literal.** Take only a first positional literal,
  or no route for Queue/Schedule rules (huey `crontab(minute="0")`, rq
  `enqueue(f, "http://…")`, Airflow `@task.virtualenv(requirements=…)`).
- **kivy ignores KivyMD.** Add `kivymd` detect, MD and `*Behavior` bases, and
  `insert_text`/`build_config`/`build_settings`/`register_event_type`
  (app-pywallet-kivy `textfields.py:13`; MYScrcpy).
- **marimo over-roots.** Keep only `cell`.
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
- **The Python call-operator lookup reads types file-wide.** `x()` on an
  untyped `x` binds `Foo.__call__` (`medium`) because another function's `x`
  is a `Foo` (`cross_file` `var_types`).
- **Robyn's own source tree loses two route handlers** (2026-12-23). Since
  0.22.0 a scan of the framework's repository misses two handlers passed to
  `add_route` that 0.21.0 entered; the same file scanned alone is right.
- **A callable held in a field is external.** Python `self.check()`, where
  `__init__` stores a passed function in `self.check`, reads as
  `<external>::self::check` and reaches no candidate.
- **A bare call to a name never imported binds at `medium`** in a Python
  file that has some import.

### JavaScript and TypeScript

- **Copied JS libraries outside vendor directories still root by name.**
  `public/js/jquery.js`, `debug/simplemde.js` and other copies outside
  `vendors/`/`third_party/` credit project callables by name from their
  top-level code. Gating minified names was tried and surfaced hundreds of
  noise findings inside the bundles; License-file evidence alone was tried
  and is noise too (about 370 new findings, nearly all inside other copied
  libraries that ship no license): findings inside copied libraries must be
  suppressed or downranked first.
- **Route object leftovers.** A Fastify/hapi plugin function registered
  under two prefixes gets neither; AdonisJS `resource(…).only()/.except()`
  is not read, so every resource action the controller has is entered.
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
- **File-convention leftovers.** Nitro handlers outside Nitro's server
  directories (a bare h3 `app.use(defineEventHandler(...))`) get no route.
  Nitro/Nuxt auto-imported `server/utils` functions are unresolved, so their
  callers do not link. An arrow-valued SvelteKit action
  (`login: async (e) => {}`) and the `routes` function of `remix.config` are
  not entered. Nuxt `pages/`, `layouts/` and `components/` are `.vue` files
  and stay invisible; `.svelte`/`.vue`/`.astro` parsing is a minor release.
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
- **Worker module paths.** Take the last literal of `new
  Worker(path.join(__dirname,'w.js'))`, `new URL('./w.mjs', …)`, Piscina
  `filename`, Bull `process(path)`; a `parentPort.on` worker is an entry.
- **react-native listeners.** Rows for
  `AppState`/`Linking`/`BackHandler.addEventListener`, `Keyboard.addListener`,
  expo `TaskManager.defineTask`; `registerComponent` gets an edge to `App`.
- **APPS claims (JS/TS).** app-edrys-oak claims `~deno-http` not `~oak`;
  app-calcom-nextjs lacks `~nextjs`; recheck ghostfolio `express`; no vue/svelte
  claim; need apps for polka, restify, hono, bullmq, electron.
- **Tagged-template value refs.** Record `${this._onClick}` inside `html` tagged
  templates (Lit, lit-html, FAST) as value refs.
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
- **JS objects reached another way stay by-name or unresolved.**
  `const { list } = nest.users; list()` is refused as `shadowed-by-local`;
  `require('./m').api.save()` in one expression has no edge; a member that
  comes only from a spread (`{ ...base }`, `x.shared()`) is a `medium` guess.
- **Functions nested in the module's own export are no callables.** In
  `module.exports = { api: { save: () => {…} } }` only names and objects are
  read, because the same shape holds a framework's options (`methods`,
  `computed`). Shorthand methods there are callables as before.
- **Function values held in another language's namespace are no
  callables** (fixtures, 2026-12-23; Lua tables and Python class attributes
  already work, apart from Lua's `M = { g = dep }; M.g()`). Kotlin
  `object Api { val save = { … } }`, Scala `object Api { val save = () => … }`,
  Swift `enum Api { static let save = { … } }` and a Go struct literal's
  `Save: func() {…}`: no node, no edge from `Api.save()`, and the calls in the
  body have no caller. Python `Api.alias = dep`, `SimpleNamespace(load=dep)` and
  `{"load": dep}["load"]()` make no edge.
- **A plain JavaScript field assigned in the constructor is untyped.**
  `this.a = new A()` leaves `this.a.run()` a `medium` fan-out (`a = new A()`
  in the class body is typed). Typing it was tried and taken out: a typed
  receiver whose class lacks the member gets no by-name fallback, and true
  edges went where the class comes from a function-local `require`, a
  bundler's `x.default`, or gets its methods from other files through its
  prototype (191 more edges lost over four of 18 repos). It needs the class
  resolved first and the hint dropped when it is not found.
- **A capitalised value is not typed.** `function g(Q: Other) { Q.f() }`
  stays unresolved in JS/TS (`q: Other` binds): the propagator takes a
  capitalised receiver for a type. Done only where the name also names a
  TypeScript namespace; `FileFacts::ts_hiding` tells the two apart.
- **A Rust function passed by its path to another crate's caller has
  no edge.** `.for_each(cgg_resolve::js_objects::settle)` in `cgg` leaves
  `settle` an unreferenced `medium` finding (cgg on itself, 2026-12-23).
- **A class static is reached through a value that hides the class.**
  `class N { static f() {} }` nested in one function is bound at `high` by
  `N.f()` in another whose parameter is `N` (JS/TS).
- **TypeScript namespace-qualified local types.** `const x: A.B` through a
  `namespace` is not looked up, so `x.m()` fans out by name.
- **TS/JS default imports and re-exports of a base stay unknown**, so the
  edges through them are `medium`.
- **A namespace member used only as a value is reported dead.**
  `export const toMarkdown = Parser.to;` at file or namespace level credits
  nothing, so `Parser.to` and what it calls are findings unless something
  else names them.
- **Vuex actions called by string.**
  `store.dispatch("permission/generateRoutes")` does not link to the action,
  so it reads dead (`medium`; 7 functions in app-kubepi-iris).
- **Unused Vue component members read as live.** `.vue` templates are not
  parsed, so `vue-options` roots every `methods`/`computed`/`watch` member
  (`debounce` in app-edrys-oak has no caller). Needs `.vue` parsing to tell
  them apart.
- **Storybook `beforeEach` in a story object** has no rule. The 26 in
  app-kestra-langchain4j are live only through a same-name top-level call.

### Java

- **`guice`, `dagger`, `jackson`, Gradle rows.** Guice
  `configure`/`configureServlets`, dagger `AssistedInject`, jackson `JsonKey`
  and serializers, Gradle `@Option`/`@OptionValues`, `WorkAction`/`ValueSource`.
- **A provider with no written constructor in `module-info.java`** is an
  unresolved site (as `new X()` of such a class is anywhere). Scala
  providers named in `META-INF/services` are not looked up.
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
- **A static call binds an unrelated nested namesake (Java, Groovy).**
  `C.st()` in a file that also declares `Outer.C`, unrelated to the caller,
  binds `Outer.C.st` at `high` instead of the package's `C.st`, which then
  reads dead (the intra-file pass; constructions are right).
- **A same-package qualified type stays `medium` (Java, Kotlin).** `E.X x`
  binds to the right class, but not `high` as an imported one does.
- **A Java class extending a Scala class loses the chain.** Members a Java
  grandparent declares are not found through a Scala class (scala-play
  documentation controllers: `ok(…)`, `badRequest(…)`).
- **Copies of a JVM class tie by two rules.** A tie gives a construction
  every copy at `medium`, and a static call whatever the receiver rules say
  (refused, or every copy). One rule would be simpler.

### Kotlin

- **Kotlin operator uses on unnamed receivers.** `a.b() + c` draws no edge,
  and `==` (`equals`) is not recorded. Every `operator` and `infix` function
  is a dead-code root for that reason.
- **Kotest and Spek specs written as an `object`.** cgg mints no callable
  for a Kotlin object, so the calls of such a spec's tests have no caller.
- **Kotlin positional arguments are not typed for overloads.** `f(1)` and
  `f { }` are told apart; `f(1)` and `f(handler)` (a named lambda value) are
  not.
- **Kotlin `Outer.NamedCompanion.m()` is unresolved.** A companion member
  used by its bare name from a nested class that is not `inner` stays
  `medium`.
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
- **More host-constructed rows.** Split `ViewModel`, `JavaPlugin` and the
  IntelliJ extension classes into rows of their own and add them to
  `rules::host_constructs`.
- **A Kotlin interface is reported as a dead constructor.** `interface Port`
  gets a class node like a class, and `--dead-code` lists it at `medium`.
- **A Kotlin extension on an in-tree interface takes an outside receiver.**
  With `fun Tmpl.exists()` in the file, `f.exists()` on a `java.io.File`
  binds it at `medium`.
- **Kotlin calls in a lambda with a receiver.** cgg does not know the
  lambda's receiver type, so `dependencies { project(":x") }` binds the
  enclosing receiver's member (`Project.project`) at `medium`, not the
  extension on the lambda's receiver (6 sites in groovy-gradle).
- **A Kotlin extension on an outside type** (`fun View.x()`, `v: View`) in
  another file of the package is unresolved unless imported.
- **Kotlin import precedence.** An explicit import whose function cannot
  take the arguments is still taken before the package's; an extension
  imported by name is taken before a Java member of the receiver's type
  (`p.deps(c)`), though the member should win.
- **Kotlin values of outside or inferred type.** `val c = connect()` with an
  outside `connect`, and a class property set from a bare call, stay
  by-name; a property chain (`b.g.open()`) fans out.
- **Kotlin class headers the grammar misparses** (okio `Timeout`,
  `ByteString`) give their members the wrong owner.
- **Kotlin `super.f()` to an inherited method through an import** is
  `medium`; the class is settled, so it could be `high`.
- **`@file:JvmName` is not honoured** when `application.conf` names a Ktor
  module by it.

### C\#

- **Serialization and MVVM rows.** Add System.Text.Json/Newtonsoft/XML hooks,
  `IRecipient<T>.Receive`, `ObservableRecipient` `OnActivated`/`OnDeactivated`,
  and `[ObservableProperty]` `On<Name>Changed`/`Changing` partial hooks.
- **Razor `@code` blocks.** Parse `.razor` `@code` (eShop);
  `blazor-lifecycle` states the gap in its coverage text meanwhile.
- **Serverless and messaging rows (C#).** aws-lambda, azure-functions
  Durable/middleware, masstransit, quartz listeners, hangfire filters, Godot 3
  `godot-rpc`, DNNE `Export`.
- **`wcf` can enumerate.** Set `attributes = ["OperationContract"]`
  (implementations reached via `inheritance_fanout` under `--dead-code`; client
  proxies carry it too); do F# too (orleans-samples `wcf` 0 → 20).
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
- **C# accessors of ordinary classes read `medium` dead.** Property reads
  are not recorded in the default graph, so an accessor nobody calls and one
  read everywhere look alike (about 17,000 findings in one ABP repository).
- **NUnit `[ValueSource("name")]` providers are dead at `high`.** The
  attribute sits on a parameter and names the member by string; other
  sources (`TestCaseSource`, `TestFixtureSource`) are read.
- **C# type arity is ignored.** `T` and `T<U>` of one namespace are one
  name; a call on either binds both, at `medium`.
- **C# inherited bare calls ignore a `using` inside a namespace body.**
  `class_scope.rs` reads the file's `using`s without their scope: the base
  stays unresolved and the call gets no edge (no wrong edge).
- **C# `new C(1)` in the caller's own namespace is `medium`** when the
  caller's namespace declares `C` in another file and a `using` namespace
  has a `C` too. `cs_types` keeps the other class because it may differ in
  generic arity.
- **C# bases of an outside namespace.** A simple base name with only a
  `using` of an outside namespace is unknown, not outside.
  `frameworks::outside_overrides` still reads C# bases by bare name.
- **A C# attribute inside `#if`/`#else` is not recorded.**
  `[UnmanagedCallersOnly]` under `#if … #else … #endif` neither roots nor
  caps the method (six in the .NET interop samples).
- **NuGet-provided usings (C#).** `<Using>` items a package's own props
  bring are read for Orleans and MAUI only (`PACKAGE_USINGS`); MSTest's,
  TUnit's and Aspire's AppHost SDK are not, nor are those that arrive
  through a `ProjectReference`. A `_Imports.razor`/`_ViewImports.cshtml`
  `@using` does not reach the views below it.

### Go

- **Go function literals and wrapped functions in struct fields.**
  `RunE: func(…) {…}` stays part of the enclosing function and
  `RunE: wrap(run)` is not entered; most Cobra commands are written the
  first way. A command's entry could also carry its `Use` string as the
  route.
- **iris and machinery can enumerate.** iris verbs/`Party`/`Done`/`OnErrorCode`
  (app-kubepi-iris: 199); machinery `RegisterTask`/`RegisterPeriodicTask` with
  `literal_value` descent; Buffalo `Resource` later.
- **APPS claims (Go).** Fix photoprism and kubepi-iris gorilla-mux/chi false
  claims; claim go-testing, grpc-go, urfave-cli, grpc-gateway on real apps; move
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
- **Go locals holding a method's result are untyped.**
  `x := s.c.Copy(); x.M()` still fans out, as do a chained call's result,
  elements (`s.items[i].M()`, `range s.items`) and fields of an anonymous
  struct.
- **Go `type A B` over a struct has no fields.** Only structs and aliases
  are indexed, so `a.field.M()` on such an `A` stays by name.
- **Go inline closures with a leading method string keep the method as their
  route.** `r.Method("GET", "/x", func…)` is keyed `"GET"`, while the same
  call with a named handler is keyed `"/x"` (`registrar::route_string_of`
  against `is_registration_shape`).
- **Go route groups on one line.** `r.GET("/a", ha); g := r.Group("/v1")`
  written on one source line gives `/a` the `/v1` prefix: group prefixes are
  tied to lines, not positions.
- **robfig/cron: a custom schedule's `Next`.** `c.Schedule(Sch{}, J{})`
  enters `J.Run`, but `Sch.Next`, which cron calls, reads dead.

### Rust

- **`extern crate` as Rust evidence.** `use` and paths count;
  `extern crate x;` does not.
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
- **Rust route closures mint no handler.**
  `get(|req| async move { users() })` (axum, tide) leaves the closure's
  calls on the registering function, with no entry. app-realworld-tide
  registers every route so and enumerates nothing.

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
- **Ruby `include` inside a `module` records no bases.** A helper reached
  only through `module A; include B; end` gets no edge (Rails view helpers,
  app-rails-mastodon).
- **Unrouted Rails actions.** The base-typed row still enters a REST-named
  action no route reaches, unless a `resources` leaves it out by
  `only:`/`except:`; a private one too.
- **Rails routes: two paths.** A gem macro's `api_version path:` prefix is
  not joined, and a `namespace` inside `resources … do` joins in the wrong
  order.
- **Ruby methods only tests used to name.** Names written in a spec at top
  level credited every method so called. Ten `Stream::*` findings appeared
  in diaspora (`title`) and one in html2rss (`InFlight#wait`, which is
  called as `in_flight[key].wait`). They need typed receivers.

### PHP

- **PHP constructors of classes only a container finds.** `__construct` of a
  class discovered through a vendor contract or attribute, with no detected
  framework entry on any of its members, still reads dead.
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
- **Class-level docblock annotations.** Only docblocks above methods are
  read, so a class's `@Route("/prefix")` is not joined to its methods'
  routes.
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
- **Unrecognised attributes do not cap dead findings.** 0.19.1 caps Java,
  Kotlin, Scala, Groovy and C# findings carrying an unrecognised framework
  annotation at `medium`; PHP attributes are not read for it.
- **PHP `$this->m()` is `high` with a subclass override of `m`.** The
  caller's own class is bound alone; Python, Java and Objective-C lower the
  edge to `medium` in that case.
- **PHP untyped receivers and vendor classes.** The one in-tree method of a
  name also catches calls on a vendor object whose class cgg cannot see
  (`$response->getStatusCode()`); 3 of 48 sampled edges.

### Scala

- **`heads::scala_import_binding` drops backquoted paths.** An import from
  outside the tree with a backquoted segment binds no external head.
  Dropping the quotes in the plugin is not enough: definitions keep theirs,
  so both must change together.
- **Effect-app `run` is unrooted.** Add cli rows for cats-effect
  `IOApp`/`IOApp.Simple`/`ResourceApp` and ZIO `ZIOAppDefault`/`ZIOApp` (`run`),
  and feral `IOLambda` in `aws-lambda` (watchlistarr: 98 to 43 candidates).
- **Detect-only Scala rules a row can enumerate.** akka classic actor bases and
  hooks, play-mvc controllers/filters/modules (record Scala visibility), specs2
  `def is`, ScalaTest fixtures, Spark listeners `on*`.
- **Extractor `unapply` is dead.** Root user-written extractor-object
  `unapply`/`unapplySeq` (http4s `object UserVar`), or record a pattern-site
  reference from `case … / UserVar(id)`.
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
- **Calls into Scala classes from Java, Kotlin and Groovy.** Scala qualified
  names carry no package, so `jvm_calls` only reads Scala as a caller:
  `S s; s.run()` in Java stays unresolved.
- **Two Scala classes on one line lose the second.**
  `class A { def go() = 1 } class B { … }` gives `B`'s members to `A`.
- **Scala pattern variables with a constructor pattern are untyped.**
  `case u @ UpCast(…) => u.dataType` and `case (a, b) =>` give no type (a
  bare `case p =>` has the type of the value matched). An extractor object
  of the name must not be taken for the class.
- **Scala nested `object`s of one name** (test suites'
  `object Optimize extends RuleExecutor`): `Optimize.execute` is `medium`,
  since a type nested in the file is not looked up by where it is nested
  (`LibIndex::scala_package_member` returns none).
- **Scala bases are chained by bare name**, an `object`'s members included,
  so a member another ancestor's companion also declares makes an inherited
  call `medium`.
- **Scala package-qualified chains** (`p.Config.db.get()`) are untyped and
  fan out by name.
- **tree-sitter-scala misreads `$"col"` interpolators** followed by a
  chained call (Spark column syntax) and can swallow the rest of the class
  into the method. Report it upstream with the fixture in `value_types.rs`
  (`misread`).
- **SAM template: a Scala Lambda handler (`p.A::go`) is not bound.**

### Swift

- **UIKit, AppKit and WatchKit hooks.** Scene/view-controller hooks
  (`scene(_:willConnectTo:)`, `viewIsAppearing`, `prepare(for:sender:)`),
  WatchKit `awake`, delegate names (`windowWillClose`) in base-typed rows.
- **Swift attributes on properties, and raw identifiers.** Attributes on
  functions, initializers and types are recorded; those on properties are
  not. A test named by a raw identifier with spaces (``@Test func `a b`()``)
  is not parsed by the grammar, so about 1,280 of vernissage's tests get no
  entry.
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
- **Swift bare calls to another file's function get no edge** without
  `--guess-unique-names` (`candidates-in-other-files`), though a module's
  internal functions are all in scope in it.
- **Swift module-qualified bases.** `swift_bases` drops the qualifier of
  `class Base: Ext.Widget`, so an in-tree `Widget` is bound at `high`. Keep
  the qualifier in extraction; the resolver then treats it as the other
  languages.
- **Swift `G()` on a `typealias G = F` makes no edge to `F.init`.**

### Objective-C

- **UIKit and Cocoa delegate rows.** Add the UIScene set, view-controller hooks
  and delegate keywords, requiring a `:` for short keywords (prototype: Monal
  1,123 to 986, Hammerspoon 3,759 to 3,532).
- **`cocoa-delegate` is not gated on a base.** `xctest` now needs an
  `XCTestCase` base and short delegate keywords need a `:`. A class wired to
  its delegate in a nib adopts no protocol (app-sequelace-appkit
  `SPTableInfo`), so gating the delegate row on one makes false dead code.
- **ObjC function-defining macros.** `c_macro` recording and expansion run for C
  and C++ only (`lib.rs` ~881); extend to ObjC so a file-scope `MKFN(one)`
  neither breaks the parse nor loses the function.
- **ObjC `RCT_EXPORT_METHOD` files record a parse error.** Methods and calls
  in the macro body are recovered, but the audit still marks the file as
  parsed with an error; rewrite the macro head in `parse_source` so it parses
  clean.
- **NSObject runtime methods.** Foundation row: `+load` (class method only),
  `description`, `debugDescription`, `hash`, `isEqual:`, KVO hooks; move
  `dealloc` there (Hammerspoon: load 37, description 22).
- **`@import UIKit;` records no import.** Record `@import X;` module paths as
  imports.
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
- **P3 ObjC rows.** Metal/SpriteKit, Mantle/YYModel/MJExtension/JSONModel hooks.
- **Inherited Objective-C `[self m]` in another file.** The method of a
  superclass declared elsewhere stays unresolved
  (`candidates-in-other-files`).
- **Objective-C `[self init]`** in a class declaring no `init` binds an
  unrelated class's `init` of the same file, at `medium`.

### C++

- **`internal::` namespace functions** are not checked for visibility.
- **Macro-made free-function callers** (`TEST_F` bodies) are not judged
  for member scope.
- **libcxx → libcxxabi `std::terminate` lost.** Component scoping (0.17.1)
  refuses the by-name binding between the two separately licensed libraries
  (0.17.1 A/B); decide whether to recognise the pair or accept the loss.
- **`GENERATED_BODY()` recorded as an attribute.** `AMy::Fire` carries
  `GENERATED_BODY()` as an attribute; only `UFUNCTION`/`UPROPERTY` should.
- **C++ namespaces a macro opens.** Recognise macros that open or close a
  namespace (`FMT_BEGIN_NAMESPACE`, libcxx's `_LIBCPP_BEGIN_NAMESPACE_STD`,
  nlohmann's `*_NAMESPACE_BEGIN/END`). They are missing from the paths, so a
  call between two such scopes finds its function in no scope around it and
  is `medium` (75 edges in spdlog), and 337 names of json.hpp carry
  `(anonymous)::`.
- **C++ field chains.** Typed field receivers through chains (`a.b.c()`,
  `p->a.b.c()`) resolve, but no test pins more than one level
  (`field_receivers.rs`, `type_hints.rs` cover one).
- **C++ constructions still without an edge.** Arrays, `while (T y{…})`,
  implicit and inherited constructors, and class members. A copy or move
  constructor stays among the candidates of a one-argument construction, so
  those are `medium`.
- **doctest `TEST_CASE_CLASS`** is not entered.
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
- **C++ types named in lower case type nothing.**
  `details::backtracer tracer_;` leaves the receiver untyped, so its calls
  stay by-name guesses (`nominal_type` wants a capital). A declaration
  misread around `LIB_NAMESPACE_BEGIN namespace n {` gives its fields that
  macro as type.
- **C++ bases and members matched by bare name.** A free function's bare
  call with only one member to choose from still binds it (`out-of-scope`,
  `medium`), and a base that is a template parameter sharing an in-tree
  class's name counts as that class. A base named through a namespace alias
  or a template parameter (`Traits::Base`) is not placed.
- **C++ smart pointers from a function result have no pointee.** With
  `SharedPtr<T> made();`, `auto p = made(); p->f()` stays a by-name guess;
  the declared return type names `T`.
- **C++ `auto x = this->d` is not read as a copy** of the field, so `x.m()`
  fans out by name.
- **A C++ lambda init-capture has no type.** `[n = Name(n)] { n.str(); }`
  leaves `n` untyped and drops the call.
- **C++ alias and class of one name are contested tree-wide.** An alias in a
  header the caller never includes still makes the class's calls `medium`;
  the include closure would settle it.
- **Two copies of a C++ class in one tree** at equal include depth give
  `medium` constructor edges to both.
- **doctest.h's `getContextOptions()->…`** (6 sites) lost its edge when the
  header became C++; not investigated.
- **Criterion in C++ files.** The `criterion-c` row covers C only.

### C

- **musl `weak_alias` is not modelled.** `weak_alias(__f, f)` defines `f`;
  record it as an alias definition so calls to `f` reach `__f` instead of
  binding nothing (or, before 0.17.1, a sibling libc's copy).
- **musl header-macro edges.** About 17 musl edges through header macros are
  still open after 0.17.1 (A/B); find whether each is a missing expansion
  or a wrong binding.
- **FFI-to-asm into musl `libc.S`.** The C → asm edges into musl's `libc.S`
  are open after 0.17.1 (A/B); check the asm pass's symbol naming there.
- **Include ranking's program-directory rule.** `nearest_include_root`
  (`cross_file.rs`) treats any directory holding a non-header file that defines
  `main` as a program, and for an includer in a program directory ranks a
  header copy in another program directory below every other copy. A library
  whose sources carry an unguarded `main` (a self-test) counts as a program,
  so its own copy of a header can lose to one elsewhere. Only at `medium`: the
  rule only reorders copies below the includer, and such a pick is never
  `high`. Recognise a guarded or test-only `main` before applying it.
- **PostgreSQL extensions.** Root C functions taking `PG_FUNCTION_ARGS` (detect
  `fmgr.h`) and stop `PG_FUNCTION_INFO_V1(f)` parsing as a declaration
  (pgvector: 99 of 105 SQL functions dead).
- **Flipper Zero apps.** Read `application.fam` `entry_point="x"` or add a gated
  row (flipperzero-firmware: 137 of 161 entry points dead).
- **eBPF and in-tree registration macros.** Record `SEC("…")` before a
  definition as an attribute (pwru: 67), and read an ALL-CAPS macro's argument
  as a value when its `#define` puts it in an initializer (zmk).
- **PHP, Ruby, MicroPython extensions.** ffi rows reading
  `PHP_FE`/`ZEND_FE`/`PHP_ME`, `PHP_MINIT`/`PHP_MINFO` (phpredis),
  `rb_define_method*` (puma) and `MP_DEFINE_CONST_FUN_OBJ_*` arguments.
- **Clang `__attribute__((overloadable))` C functions.** Bind them as one
  arity-narrowed overload set, as in C++, instead of `ambiguous-in-file`
  (bundled SIMD headers of one repo).
- **APPS claims.** Claim `~c-runtime` on c-jq and c-redis; add a real CUDA app
  once `.cu`/`.cuh` are read.
- **P3 C rows.** `DriverEntry`, SDL3 app callbacks, `GST_PLUGIN_DEFINE`,
  `NAPI_MODULE`, LVGL, Mongoose, libevent, libuv.
- **`assert(INNER())` links under `NDEBUG` too.** cgg does not know which
  macros a build defines, so the edge stays `medium`/`preprocessor`, as does
  one to each `#if` branch's definition of a macro or function. A logging
  macro of five branches makes five edges per call.
- **A C object-like macro alias is not followed.** With
  `#define alias helper`, `alias()` resolves to `<external>::alias` and
  `helper` reads dead.
- **A macro named in another macro's body has no edge** once cgg sees it is
  a macro (`#define micros() (GET_TIMESTAMP())`).

### Elixir

- **Elixir `use MyAppWeb, :live_view`.** Expand through `MyAppWeb.live_view/0`'s
  quoted `use`/`import`s for ordinary modules (only templates do, `eex.rs`
  `settle_views`), so Phoenix rows match by evidence, not by name tree-wide.
- **Missing callbacks.** Add `render/1`, LiveComponent
  `update/2`/`update_many/1`, `on_mount/4`, Socket `id/1` (with arity), and read
  `plug :name` as a value ref to the module's own `name/2`.
- **`defimpl` bodies of outside protocols are dead.** Scope `defimpl` defs as
  `<Protocol>.<For>` and root defs of protocols the tree does not declare, like
  `clojure:external-contract`.
- **HEEx components in `.ex`.** Scan `~H` sigils for `<.name`/`<Mod.name`
  component calls, and add a detect-only `use Phoenix.Component` row.
- **gen_statem/GenStateMachine.** Row with arity for `handle_event/4`, kept
  apart from LiveView `handle_event/3` (teslamate).
- **Absinthe, WebSock, elixir-grpc.** Accept `resolve &M.f/3` past the
  leading-string gate (glific: 444 lines), root callbacks of the module passed
  to `WebSockAdapter.upgrade`, and public defs of a `use GRPC.Server` module.
- **Anubis/Hermes MCP, Jido.** Add rows for `execute/2`, `read/2`, `run/2` and
  `on_*`.
- **MFA tuples.** Record a `{Mod, :fun}` atom pair (ReqLLM `callback:`) as a
  value ref of `Mod.fun`; only `&f/N` captures are value refs today.
- **APPS claims.** Claim `plug-router` from a real app (Phineas/lanyard).
- **PromEx, WebSockex.** Rows for PromEx
  `event_metrics`/`polling_metrics`/`manual_metrics`/dashboards (realtime) and
  WebSockex `handle_frame`/`handle_connect`/`handle_disconnect` (teslamate).
- **P3 Elixir rows.** Tortoise MQTT, Swoosh adapters, LiveDashboard pages, Ash,
  Commanded, Quantum, Membrane.
- **Elixir LangChain.** Add an entry-only row for closures in
  `Function.new!(%{function: …})` (brainlid/langchain); Ash AI stays out of
  reach.
- **Elixir `use M, live: opts`.** The keyword-list form credits no function
  of `M` beyond `__using__`.

### Erlang

- **Module/function argument pairs.** Read `?MODULE, fun_atom` argument pairs
  naming a local exported function (ejabberd: 168 of 189 `ejabberd_hooks:add`,
  34 of 35 IQ handlers dead).
- **Common Test.** Add `group/1` and `ct_hooks` callbacks, and read the literal
  lists of `all/0`/`groups/0` (skipping `{group, G}`) as value refs to local
  `Name/1`.
- **State functions and in-tree behaviours.** Record `{next_state, S, …}` atoms
  as value refs in `state_functions` modules; root same name/arity functions of
  modules declaring an in-tree `-callback` behaviour (Elixir `@callback` too).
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
- **Dynamic OTP callback modules.** Since 0.19.1 OTP callbacks are roots
  only in behaviour modules or modules that start themselves
  (`rules::OTP_BEHAVIOUR_STARTERS`); a callback module named only at run
  time (passed as a variable) is not found.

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
- **Groovy class records could type inherited fields.** The plugin records
  each class's bases, but type propagation ignores them; on groovy-gradle,
  reading them adds 2 `high` edges (both right) and drops 9 `medium` ones
  (not judged). Remove the `groovy` test in `type_hints::class_base_index`
  and judge the difference.
- **Groovy static imports and extensions reach too far.**
  `import static b.B.dup` opens all of `B`'s file, and an extension on
  another type binds a typed receiver (`s.e1()` on a `String`), at `medium`.

### Dart

- **Dart/Python mixin delegatees for anonymous receivers.** A delegatee
  reached through `super` (a Dart mixin, a Python base) stays only when
  another class inherits it unchanged *and* the receiver names the mixin
  or that heir. Receivers that name neither (`thing.dispose()`) still
  lose it. An unconditional exemption would add about 540 more
  dart-flutter edges, mostly wrong (`pointer.move()` →
  `ContainerRenderObjectMixin.move`). It needs typed receivers rather
  than a wider exemption.
- **Dart bases declaring no methods.** 393 `medium` findings are capped because
  the class has a base with no methods; walk the base chain so the cap applies
  only when an outside contract could call the member.
- **`@pragma('vm:entry-point')` roots.** After Dart annotation capture, root
  functions whose only use is that pragma (`overlayMain`, background handlers).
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
- **Dart top-level variables read from another file are untyped**, so calls
  through them fan out by name (Swift's and Kotlin's are typed).
- **Dart: a named constructor without a body is not extracted**
  (`Sub.named();`), so `Sub.named()` binds a base's method `named` at `high`
  when there is one.
- **Dart: a call through an import prefix (`bb.mk()`) and an awaited
  `Future<T>`** do not type what they are assigned to.
- **`flutter_hooks` and Jaspr rows.** `HookWidget`/`HookState` and Jaspr's
  `StatelessComponent`/`State` (site-www) have no row, so their callbacks
  read as dead.
- **Dart primary constructors.** `class const X(…)` is misparsed (the owner
  reads as `const`), so lichess's widgets written that way are not entered.

### F\#

- **F# xUnit and FsCheck tests never entered.** Add `fsharp-xunit` (`Fact`,
  `Theory`, `Property`), drop `Fact`/`Theory` from `fsharp-nunit`, add
  `TestCaseSource`/`MemberData`/`ClassData` to `member_sources_for`.
- **F# module header after a parse error.** When an F# file fails to parse, its
  `module X.Y` header should still enclose the later declarations; today they
  keep bare names and module-qualified calls fall back to by-name
  (app-grace-orleans lost 22 `high` edges to this in the 0.17.1 A/B).
- **F# dotted module abbreviations and `open` scope.** Resolve `module U =
  A.B.C` with a dotted target, and limit bare calls after `open` to the modules
  actually opened plus the file's own.
- **Type attributes land on the primary constructor.** Record attributes above
  an F# type as container attributes; needed before any F# `Route`/`aspnet-mvc`
  row.
- **`fsharp-entrypoint` and expecto.** `[<EntryPoint>]` functions are
  dead-code roots, but the rule mints no entry for them: add
  `attributes = ["EntryPoint"]` and narrow detect. Root attributed expecto
  value bindings (`Tests`, `FTests`, `PTests`).
- **Avalonia FuncUI and SignalR (F#).** Add F# rows for FuncUI
  `HostWindow`/`HostControl` (Rocksmith2014.NET) and SignalR `inherit Hub<T>()`.
- **FsCheck and Hedgehog properties.** An F# test row (and C# twin) for
  `[<Property>]`/`[<Properties>]`, FsCheck.NUnit and Hedgehog.Xunit.
- **Bolero and WebSharper.** Network rows for
  `ProgramComponent`/`RemoteHandler`/`Component` bases plus `Rpc` and
  `SPAEntryPoint` (shader-minifier detects 4 files, 0 entries).
- **APPS claims (F#).** Claim `fsharp-nunit` on fsharp-paket if it fires; find
  an F# Azure Functions app and a non-example Giraffe app; `fsharp-entrypoint`
  has no real claimant.
- **Falco, Oxpecker, Elmish, aspnet-minimal (F#).** Detect-only rows now;
  enumerating needs curried registrar capture and lambda callables for
  `.MapGet(p, Func<_>(fun …))` (akka-dotnet-bank: 75 calls).
- **Niche F# rows.** TickSpec, Fabulous, Fable.Remoting, FAKE, and F# twins of
  Quartz and MassTransit.

### Haskell

- **Argument-less bindings read as values are dead.** Credit them without a
  `Via::Reference` edge: scotty `routes`, servant `server = a :<|> b`, tasty
  `unitTests` (app-realworld-scotty); check OCaml too.
- **tasty and hspec.** tasty-discover prefixes (`unit_*`, `prop_*`, `test_*`,
  `spec_*`); match a top-level signature's result type (`Spec`, `TestTree`,
  `Application`, `Server API`, `ScottyM ()`) (concordium-gotham).
- **Instance methods carry no class.** 0.19.2 marks them
  `typeclass-member` (never `high`) but records no class; record `instance C
  T where`'s class on its methods; give yesod `base_types` (`approot`/`makeLogger`,
  app-stackage-yesod) so `ToJSON`/`Show` methods get the external-contract cap.
- **servant handler sets.** Tag `:<|>` chain operands (already value refs) with
  context `:<|>` and enter them as handlers; depends on the
  argument-less-binding fix.
- **Quasi-quote splices.** Record calls inside `[hsx|{f x}|]` and hamlet
  `#{}`/`^{}` splices (predimarkt: 329 of 661 findings); `.hamlet` files are
  minor.
- **sydtest and Servant generic records.** Add a sydtest row (`spec`, smos 142)
  and enter field values of Servant `NamedRoutes` records (share-api: 14 of 134
  handlers dead).
- **APPS claims (Haskell).** Find a real scotty application to replace the
  RealWorld demo as scotty evidence.
- **Niche Haskell.** Detect-only rows for Happstack, Spock, Snap, HUnit,
  criterion/gauge/tasty-bench; GHC plugins; Template Haskell `'f` quotes
  (distributed-process `remotable`).

### Clojure

- **`:gen-class`, `with-let`.** Root the `-name` defns of a `:gen-class`
  namespace; add `with-let` to `CLOJURE_BINDING_FORMS` (Reagent, rems
  `rems.app/page`).
- **`deftest`/`defspec` are no definitions.** Record them as test callables,
  give `clojure-test` a matcher, add `use-fixtures` as a registrar; today
  functions called from tests are production `TopLevelInvocation` roots.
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
- **Clojure `letfn` body values.** Read a `letfn` body's forms as value
  positions, as `let` does (`value_forms(&items[2..])`), so a `letfn` function
  used only as a map value or vector element is credited (1 finding).
- **APPS claims (Clojure).** Add a real compojure app (clojars-web) and fix the
  alias item so metabase's entries are real.
- **`shadow-cljs.edn` entries.** Read `:init-fn`/`:main` as entries (a
  config-file read).
- **Niche Clojure rows.** sente, lacinia, chime, langohr, jackdaw, cljfx,
  electric.
- **clojure-mcp.** Add entry nodes for `defmethod`s on bhauman/clojure-mcp's
  multimethods (dead code is already right via `clojure:external-contract`).

### OCaml

- **ppx_inline_test and ppx_expect.** Tag
  `let%test`/`let%test_unit`/`let%expect_test` bindings as callables (not `_`)
  and add a test rule (ocaml-dune: 119 files).
- **cohttp, `Callback.register`, QCheck, OUnit2.** `Server.make ~callback` row
  (learn-ocaml); link C `caml_named_value("n")` to `Callback.register`
  (unison: 47); QCheck `Test.make`; OUnit2 `"n" >:: f` (0install ~80).
- **alcotest variants and sihl.** Add `Alcotest_lwt`/`_async`/`_mirage` to
  alcotest detect (ocaml-ci, zpool) and a detect-only `sihl` row.
- **APPS claims (OCaml).** Claim dream/alcotest/cmdliner on apps that detect
  them; find an Opium app registering `App.get` routes (click-and-collect).
- **Niche OCaml.** Crowbar; lablgtk3 `#connect#clicked ~callback:f` (unison
  `uigtk3.ml`, 653 findings); js_of_ocaml `Js.export`; `.eliom` files.
- **OCaml calls through a functor's parameter bind nothing.** `X.g ()` in
  the body of `Make (X : S)` has no edge to the `g` of the modules `Make` is
  applied to, nor has a call through `(val m : S)`. A functor's result
  (`module S = Make (A)`, `S.f ()`) does resolve.

### Perl

- **Parse errors swallow routes.** Blank `-flag` import words and anonymous-sub
  signatures in `parse_source`; rescan route lines on parse error (perlmaven 6
  of 23 routes; Ravada fails 78 of 237 files).
- **Catalyst sub attributes.** Parse `:Local`, `:Path(...)`, `:Chained(...)`
  from `signature_hint` (also in files that fail to parse); add attribute rows
  with tree-wide detection (app-metacpan-catalyst: 116 of 128 subs).
- **Perl locals collector.** Add `locals::collect_perl` (`my`/`our`/`local`,
  signature and `@_` parameters) so Perl locals shadow function names; WS27 left
  Perl out.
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
- **Perl `&Foo::bar(1)` binds nothing.** The name keeps its `&`. `&log(1)`
  is stripped; stripping the qualified form adds edges, so A/B it.
  `Foo::bar;` with no arguments is recorded as a call of `Foo`.

### R

- **R definitions missed or misnamed.** Strip quotes/backticks from names, mint
  `Type.m` for R6Class/setRefClass methods, mint `handler_at_<line>` for
  top-level anonymous functions (plumber handlers, `server.R`).
- **`r-package-hooks` gated on 15 packages.** Empty `detect` so the fixed-symbol
  branch fires on the definition; drop defunct `.First.lib`. Same for Julia
  `julia-module-init` (`__init__`).
- **R detection forms.** Imports from `requireNamespace`, `p_load`,
  `box::use(x[...])`, bare `pkg::fn()`, roxygen `@import(From)`; `detect_calls`
  `shinyApp`, `moduleServer`, `pr`, `plumb`, `test_that`; `plumber2`.
- **shiny and S3 dispatch enumerate nothing.** shiny `server`/`app_server` row;
  S3 patterns `print.*`, `format.*`, `summary.*`, `as.data.frame.*`,
  `as.list.*`, `widthDetails.*` (not `is.*`); `UseMethod("g")` → `g.*` fan-out.
- **R value references.** Record function arguments of `lapply`,
  `purrr::map`/`partial`, `do.call`, `future_lapply`, `later::later` as value
  refs (CDC `save_figure` via `purrr::partial`).
- **R package exports.** Read roxygen `#' @export` (shared with plumber `#*`)
  and NAMESPACE `export()` as public roots; also covers OpenCPU.
- **R value refs (ellmer / mcptools).** r.rs records no value refs; add them so
  `tool(impl)` keeps `impl` live (side: 9 of 9 dead). No rule needed.
- **APPS claims (R).** Add a golem or rhino shiny app (e.g. ashbaldry/designer)
  and a plumber2 app.
- **Niche R rows.** RUnit (`inst/unitTests/runit*.R` as tests), tinytest (needs
  the top-level fix), `box` modules, RestRserve, ambiorix, fiery, httpuv.

### Julia

- **Julia `include("x.jl")` drops the module prefix.** Calls between a
  module and its included files resolve, but the included functions are
  named `g`, not `M.g`.
- **Callable-struct methods (`flux`).** Record `function (m::T)(x)` and
  `(m::T)(x) = …` as methods of `T` with a call-operator marker so step 7 binds
  `model(x)`.
- **`julia-base-dispatch` sees few Base methods.** Name `function Base.:(==)(a,
  b)` from its head node; root bare `function show(…)` in a file doing `import
  Base: show`; optionally allow `Base.*`.
- **Julia detection prefixes.** `GenieFramework`, `Stipple`, `StippleUI` for
  genie, `SafeTestsets` for julia-test; remove the stdlib-only gate on
  module-init/base-dispatch.
- **`flux` protocol extensions.** Node-false row for `ChainRulesCore.rrule`,
  `Functors.functor`, `LuxCore.*`, `Optimisers.apply!`, `Adapt.adapt_structure`,
  or confirm `julia:external-generic` covers them.
- **APPS claims (Julia).** Claim `genie` on app-alphapem-genie and `flux` on
  app-crnn-flux if they detect; find a Bukdu app or list Bukdu as unverified.
- **Comonicon and `(@main)`.** Record a wrapping `@main`/`@cast` (and Oxygen
  `@get "/p" function h`) as an attribute; name `function (@main)(args)` `main`
  (AirspeedVelocity: 3).
- **Niche Julia rows.** Gtk4.jl `signal_connect`, BenchmarkTools suites,
  JSONRPC.jl dispatch.
- **PromptingTools.jl.** Julia value refs and capture exist; verify its tool
  functions stay live, or add a row if they need entries.
- **ModelContextProtocol.jl.** Add a plain row for `MCPTool(handler = f)`; Julia
  value refs and capture exist.
- **Julia calls are not narrowed by arity or argument type.** A settled call
  reaches every method of its function at `medium`: Genie's
  `error(resource, response_mime(), Val(401))` reaches the `Val{500}` and
  `Val{404}` methods too. Argument count alone would cut many of these
  edges, given default and keyword arguments and varargs.

### PowerShell

- **PowerShell native commands under `--externals`.** Give a native command
  a non-empty symbol (not `git::`).
- **PowerShell import extraction.** Record quoted `Import-Module 'X'`, each of
  `Import-Module A, B`, `#Requires -Modules X`; match imports case-insensitively
  (app-importexcel-pester, 15 files).
- **Detection by the DSL.** `detect_calls` `Describe`/`Invoke-Pester`,
  `Import-DscResource`, `Export-ModuleMember`; Pode/InvokeBuild/psake via
  `Start-PodeServer`/`Invoke-Build`/`Invoke-psake`, `*.build.ps1`.
- **DSC resources.** DscResource.Base hook row; class `[DscResource()]`
  `Get`/`Set`/`Test`; fix `parse_source` for a backtick before `)` in `@( … )`
  (NetworkingDsc); disclose `Configuration X { }`.
- **Pode, InvokeBuild, psake.** Rows for Pode routes/schedules/timers
  (`-ScriptBlock { }`, OpenGSMGateway) and `task Name deps { }` (PSReadLine),
  with ScriptBlock callables.
- **Azure Functions `function.json`.** Read `scriptFile`/`entryPoint` to name
  the handler (CIPP-API: 5 dead); serves PowerShell, Python v1 and JS v3 models.
- **APPS claims (PowerShell).** Corpus apps with `function.json` PowerShell
  Azure Functions and with class-based `[DscResource()]` resources.
- **Niche PowerShell rows.** `IArgumentCompleter.CompleteArgument`,
  `IValidateSetValuesGenerator.GetValidValues`, PoshBot, PowerShell Universal.
- **PSAI / PSMCP.** Read `Register-Tool F` as a string target.
- **A PowerShell call on the same line after `param(...)` is lost**, so its
  target reads as dead.

### Zig

- **Zig builtin arguments dropped.** Walk builtin arguments
  (`@intCast(compute())` records `compute`) and read `@export`'s first argument
  as a value ref (ghostty: 207 sites).
- **`build.zig` `build` dead in every Zig repo.** Root `build` in `build.zig`
  only (path-gated or `build(Build)` signature) without entering `Builder.build`
  in `src/pool.zig` (zls, libxev).
- **std-invoked hooks dead.** A node-false `zig-std-hooks` row (`format`,
  `jsonStringify`, `jsonParse`, `jsonParseFromValue`) limited to container
  members (zls, ghostty).
- **A legacy Zig root-file `pub fn panic` is no root**: cgg does not know
  which file is the root.
- **Every Zig rule detects on `std`.** Detect `zig-build` by `build.zig`,
  `zig-export` by recorded `export` visibility, `zig-test` by a test declaration
  or `_test.zig` (zls lists all four as seen).
- **APPS claims (Zig).** Claim `~zig-export` on app-ghostty-zig (119 `export
  fn`, 207 `@export(`).
- **jetzig.** Path-gated or signature-form row for views `index`/`get`/`post`…
  under `src/app/views`; needs a real app.
- **Niche Zig rows.** ziggy-pydust (needs visibility), mach systems (enum
  literals), zap (archived 2026), zigler `~Z` sigils.
- **Zig build-module aliases are not followed to a certain type.** A type
  reached through a module `build.zig` names under another name (`stdx`,
  `vsr`), or a local `self` with no written type
  (`const self = try arena.create(Elf)`), leaves its member call `medium` or
  unbound; a chain through such a module makes no edge (`t.vtStream()` of
  `@import("ghostty-vt")`).
- **A Zig function handed a type is not typed by it.** `gpa.create(App)` and
  `prng.enum_uniform(Operation)` return that type; calls on the result are
  left to the by-name lookup.

### Lua

- **Lua copies narrow by distance only.** As for PHP: no package is read for
  Lua, so copies of a module are settled by directory distance.
- **String-keyed and returned table fields are not callables.** Mint them for
  `["/x"] = { GET = function … }` and returned-table fields (Kong Admin API,
  Lapis `respond_to`), then a path-gated kong row.
- **`pcall(require, "mod")` is not an import.** Treat `pcall`/`xpcall(require,
  "lit")` as a `require` (42 files in apisix and lua-kong).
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

### Solidity

- **Pre-0.5 Solidity.** Read contract-named functions before 0.4.22 as
  constructors, and treat empty visibility as public before 0.5.
- **OpenZeppelin hook overrides.** Node-false row on `@openzeppelin/contracts`
  for `_update`, `_authorizeUpgrade`, `_beforeTokenTransfer`, `_msgSender`,
  ERC4626/Governor hooks; read `override_specifier`.
- **Relative imports into `lib/` never match detection.** Also record the key
  after a `lib/` or `node_modules/` segment so `../lib/forge-std/src/Test.sol`
  detects (morpho-blue, metamorpho).
- **Uniswap v4, LayerZero, ERC-4337 rows.** BaseHook
  `_beforeSwap`…`_afterDonate`; `_lzReceive`, OFT `_debit`/`_credit`; ERC-4337
  `_validateSignature`/`_validateNonce`/`_validatePaymasterUserOp`/`_postOp`.
- **Hardhat tasks.** TS/JS row detected on `hardhat/config` for `task`,
  `subtask`, `setAction` (stargate-v2 95, kleros 7).
- **Solidity Yul.** Record calls inside `assembly { … }` blocks; Yul is not read
  at all today.
- **Axelar, Hyperlane, Echidna/Medusa/Halmos.** Rows for Axelar
  `_execute`/`_executeWithToken`, Hyperlane `_handle`, and fuzz-property
  prefixes `echidna_*`/`property_*`/`optimize_*`/`check_*`.
- **Solidity `using L for T` applies to every contract of the file.**
  `contract M { using A for uint; … x.f() } contract N { using B for uint; …
  x.f() }` binds each call to `A.f` and `B.f` at `medium`. Scoping the
  record to its contract needs the contracts derived from it kept in scope
  (inherited before Solidity 0.7).

### Bash

- **Affix-built command names.** A Bash dynuse taking the literal affixes of a
  string assigned to a `$var` command word and screening same-affix functions
  (bash-acme: 435 of 471 findings are `${root}_add` hooks).
- **argc, interactive hooks, APKBUILD, ebuild.** `# @cmd` comments as attributes
  (llm-functions); `export -f`, `PROMPT_COMMAND`, `preexec_functions+=`,
  `add-zsh-hook`, `zle -N`; ebuild `src_*`/`pkg_*` phases.
- **APPS claim for bash-acme.** bash-acme still claims no rule (e.g.
  `~bash-dispatch`).
- **bashunit, bash_unit, OpenRC, ShellSpec.** Rows for bashunit (`*.test.sh`),
  bash_unit, OpenRC and ShellSpec.
- **mcp-server-bash-sdk.** Add a Bash rule matching `tool_*` functions
  (muthuishere/mcp-server-bash-sdk).
- **Bats `load helper`** is not read as an include, so a test's calls into
  the helper file stay unresolved.

### CMake

- **Callbacks named as arguments.** In `plugins/cmake.rs` read
  `cmake_language(CALL f)` (after `DEFER` options) as a call of `f`; record
  `variable_watch(V f)` / `SET_DEPENDENCY_PROVIDER f` as values or roots.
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

### Nix

- **Import-free flakes are undetected.** Add `detect_paths: ["flake.nix"]` to
  `nix` and read `imports = [ … ]` elements (paths, `<home-manager/nixos>`) as
  import records, so `import inputs.nixpkgs {}` trees are seen.
- **`nix` can enumerate flake outputs.** Methods row: `outputs`, `overlay(s).*`,
  `nixosModule(s).*`, `homeManagerModules.*`, `darwinModules.*`,
  `flakeModules.*`, `apply`, `check`/`merge`; nested `overlays`.
- **Module system.** Mint a file callable for a top-level lambda (modules,
  `callPackage` packages, overlays) and read `imports`, `callPackage ./p.nix`,
  `import ./m` as entries (mitchellh/nixos-config: 21 files, 2 callables).
- **hercules-ci and colmena.** Rows for hercules-ci `herculesCI` and colmena
  `makeHive` hosts, after nested attribute names and the module-system item.

### Starlark

- **`bazel` can enumerate.** Functions named as values are references now;
  add registrars `rule`, `aspect`, `repository_rule`, `module_extension`,
  `macro`, `provider`…; a test rule for
  `unittest.make`/`analysistest.make`/`analysis_test`.
- **Starlark `load` imports the whole file.** Every definition of the loaded
  file becomes visible, not just the listed names; aliased names
  (`h2 = "f"`) are lost. Bind the listed names under their local names.
- **`@own-repo` labels are external.** A label naming the tree's own
  repository by name (`@myrepo//pkg:f.bzl`) binds nothing; read the
  repository's name from `MODULE.bazel`/`WORKSPACE`.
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
  (ethereum-package 378 -> 147), and make `import_module()` an import record.
- **Starlark `load`ed name vs nested function.** A name brought in by `load()`
  should beat a same-named function nested in another function of the calling
  file.
- **APPS claim for `bazel`.** Add `~bazel` to lua-kong if it still detects the
  rule (re-run cgg on it to confirm).
- **Tilt.** cli row (`ext://`), after the Tiltfile file-name fix.
- **Drone, Copybara, envd, lucicfg, ytt.** Drone `.drone.star` entry node,
  Copybara transforms, envd and lucicfg rows, and a detect-only ytt gap row.

### Fortran

- **PROGRAM units are never entries.** They are dead-code roots; let
  `fortran-program` enumerate them (app-fpm-fortran: 47).
- **FINAL, type-bound procedures, procedure values.** Root FINAL targets, credit
  `procedure :: area => circle_area`, record `x%m()` with a receiver, and
  argument identifiers and `p => square` as value refs.
- **test-drive.** A test rule (detect `testdrive`, `mctc_env_testing`;
  registrars `new_unittest`, `new_testsuite`) once procedure values are recorded
  (app-fpm-fortran: 314 lines); pFUnit `.pf` is minor.
- **`include 'mpif.h'` is not detection evidence.** Record Fortran `include 'x'`
  as an import record so MPI-via-include trees detect.
- **CCPP physics schemes.** Record `\section arg_table_<name>` comments as an
  attribute and root those schemes (ccpp-physics prototype: 216 roots, 174
  true).
- **pFUnit, f2py `.pyf`.** Read pFUnit `.pf` files (`@Test`; CTSM 75 files, 621
  tests) and f2py `.pyf` signatures (adflow: 95 of 120 procedures dead).
- **Fortran arrays brought in with `use`.** An array imported from a module is
  still read as a call (1 site); treat it as data when the used module declares
  it as a variable.
- **Fortran interface body vs same-named function.** Let the concrete function
  beat the interface body intra-file, as other `abstract` declarations lose to a
  concrete candidate, instead of `ambiguous-in-file`.
- **PETSc callbacks.** C/C++ lifecycle row with the PETSc callback registrars
  plus Fortran value refs (adflow: 9 of 9 dead).
- **MATLAB MEX and gtk-fortran.** Root `mexFunction` (Fortran and C/C++) and
  treat `c_funloc(f)` arguments as callback values.

### VHDL

- **VHDL overloads and bare function names.** Overloads are narrowed by
  argument count and formal names, not by type, so a large set (UVVM
  `to_string`) exceeds the fan-out cap, makes no edge and its members read
  as dead. A parameterless function called without parentheses is not
  recorded, nor is a resolution function named in a subtype. Verilog
  function calls in expressions (`b = f(a)`) and `always` blocks are not
  recorded.
- **VHDL design tops.** A top entity with ports is still reported dead
  (microwatt's `fpga/top-*.vhdl`); read the project or constraint file.
  `attribute foreign` is not read.
- **OSVVM.** A test row plus `configuration_declaration` extraction so TestCtrl
  architectures bound by `use entity work.TestCtrl(arch)` are entered; avoid a
  tree-wide `attributes ["architecture"]` row.
- **UVVM.** Test row detecting `uvvm_util` and `uvvm_vvc_framework` with the
  OSVVM harness patterns.
- **FuseSoC and VUnit.** Read FuseSoC `.core` `toplevel:` and root VUnit
  `run.py` `pre_config`/`post_check` callbacks.

### Apex

Found writing `dev_docs/languages/apex.md` (2026-12-04).

- **Apex resolution leftovers.** Overloads of one argument count bind
  together at `medium`. A parameter whose type is spelled in another case
  than its class (`void m(util u)`) is not typed (3 of 1,076 in
  app-npsp-apex), and a name several declarations spell differently
  (`getId`, `getID`) binds only as written. A platform receiver still fans
  out by name at `medium` (`Contact.SObjectType.getDescribe()` reaches an
  in-tree `getDescribe`).
- **Apex extraction and roots.** Property getters are not callables (a call
  inside one becomes a top-level root); `testMethod` is not a test marker; no
  stdlib table or reflection screen.
- **Aura helper binds an LWC method.** `helper.load()` in an Aura controller
  binds the LWC `List.load` at `medium`.

### SQL

- **SQL has only a trigger root rule.** Triggers are roots (`sql:trigger`);
  a tree of procedures without one still reports `no-roots-found`.
- **SQL `CALL SYSPROC.ADMIN_CMD`.** Only the `f(…)` form sets `admin-command`
  (`sql.rs` ~537); add a tSQLt rule (test names with spaces are reported
  dead).
- **Shell callers of SQL.** `db2 -tvf f.sql`, `db2 "CALL p"`, `psql -f` and
  `sqlcmd -i` are `--externals` sites but name neither the SQL file nor the
  procedure they run (`db2` has no symbol, `psql`/`sqlcmd` read `SCRIPT`):
  point them at it, or link them to it.
- **SQL migration histories trip the fan-out cap.** A call to a function
  redefined in more than `--fanout-cap` migrations with different signatures
  binds nothing from a file that does not define it (`hot_rank` in a corpus
  repo, 12 versions). Migration order would pick the version in force.

### Interface languages (Protobuf, GraphQL, OpenAPI, AsyncAPI, Smithy)

- **oapi-codegen, lighthouse, ariadne.** oapi-codegen PascalCase(`operationId`)
  methods on the handed-in server type; lighthouse `@field(resolver:)` /
  `Queries\X::__invoke`; ariadne `@query.field("x")` (verb `field`; Misago).
- **GraphQL and gRPC server rows still missing.** Ruby gruf, Elixir Absinthe and
  elixir-grpc (`use GRPC.Server`), and Swift grpc-swift server rows.
- **smithy-rs operation -> handler edge.** Link `ns#Op` to its Rust handler in
  the descriptor linker (handlers are already live by value ref).
- **Smithy `@http` operations as entries (downstream request, 2026-12-04).**
  An operation carrying `@http(method: "GET", uri: "/x/{id}")` is a
  `network` entry routed `GET /x/{id}`, reached by HTTP clients through the
  existing `frameworks::http` matcher, and linked to the generated
  server-SDK handler of the operation in every language Smithy generates
  servers for (smithy-rs, smithy-typescript `*Handler`/`Operation`
  implementations, smithy-java, smithy-kotlin). The smithy-rs edge above
  is one case of it. Routes declared in an IDL rather than in code are
  otherwise invisible.

### Assembly, HCL, Kivy, Lean and Verilog

- **Verilog task roots, Lean visibility, Swift capabilities.** Verilog tasks are
  falsely rooted via the `task` attribute; Lean `private`/`protected` never
  reach the DefRecord; Swift needs a `signals()` override.
- **Assembly function macros.** A builtin table of function-defining macros
  (`SYM_FUNC_START(x)`, `ENTRY(x)`, LK `FUNCTION(x)`, x86inc `cglobal x`) that
  define a callable, so their bodies' calls are kept.
- **HDL top and testbench modules.** Portless modules (`tb_top`) are roots;
  read cocotb runner `toplevel=`/`hdl_toplevel=` to name the DUT (taxi: 135
  of 293 dead Verilog names).
- **UVM.** Extract SystemVerilog classes with owner, bases and imports, then a
  `uvm_pkg` test row on `uvm_test`/`env`/`agent`/`driver`/`sequence`… with
  `*_phase`, `body`, `write` (ibex: 12 `build_phase` dead).
- **Lean tactic-database attributes.** Node-false lifecycle row for `@[simp]`
  (batteries 676), `@[ext]`, `@[norm_cast]` and `instance`.
- **KV in `Builder.load_string`.** Read Kivy KV embedded in
  `Builder.load_string("…")` Python strings (3 of 7 corpus Kivy apps, 40 files).
- **Kivy `<A,B>:` after another rule.** A multi-class selector rule that follows
  another rule links nothing; link its handlers to both classes.
- **Lean APPS row.** app-pfr-lean is a formalization, not an app: pick a real
  Lean application for `APPS`, or record the exclusion in `APPS_UNVERIFIED`.
- **Lake files, Lean `elab`/`macro`, KV entries, `ENTRY()`.** `lakefile.lean`
  callables (`lean_exe`, `script`, `@[test_driver]`), Lean
  `elab`/`macro`/`syntax` (158 in batteries), KV entry nodes, linker `ENTRY()`.

### QL

- **`DataFlow::Node` re-export gap.** Names a module re-exports through its
  own imports (`DataFlow::Node`) are not always reached.
- **QL module aliases are per file, and nested ones are ignored.** A
  `module N = M<…>;` is read only in its file, and one written inside a
  module is not recorded.
- **Predicate-parameter shadowing ignores arity.** A predicate parameter
  (`pick/1 q`) shadows every `q(…)` in its module, of any arity.

## Client ↔ server links

- **Flutter channel handler on one line.** A Kotlin handler written
  `when (call.method) { "m" -> … }` on one line links nothing; `if
  (call.method == "m")` and a multi-line `when` both link.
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

- **Stale rule gap text.** Re-check the `gap:` strings of the Rails,
  Phoenix, Swift, Dart, C/C++ test, PHP and Rust framework rows: the 0.22.0
  round edited them after the others were re-checked. `fsharp-entrypoint`
  still says an `[<EntryPoint>]` function not named `main` reads as dead; it
  no longer does.
