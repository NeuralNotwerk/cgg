# Backlog

Work that is known and deliberately deferred. Nothing here is scheduled.
Each bullet says what is left as of 0.15.1 (audited 2026-12-04 against
`a2eda0af`); finished items were removed and live in the git history and
`CHANGELOG.md`. Items 0.16.1 and 0.17.0 finished were removed or narrowed,
and the bullets those releases left open added, on 2026-12-08 against
`3f20d070`; the 0.17.1 fixes on `integrate/0171` (`859e89af`) removed
or narrowed theirs and added the gaps they left, the same day. When an
item ships, delete its bullet here and describe it in `CHANGELOG.md`.
Within each section the most impactful items come first.

Versioning: a new grammar, parse mechanism or language is a minor release
(`0.x.0`); a fix to an existing parser or resolver is a patch.

Rule rows live in `crates/cgg-core/src/frameworks/rules.rs`; corpus repos
and `APPS` claims in `scripts/benchmark.sh`.

## Wrong or overconfident edges (fix first)

- **Rust: `let x = self.m()` is untyped, so `x` falls back to the
  file-wide type of another function's `let x`.** cgg does not read the
  declared return type of a `self.m()` call; the site then takes the
  file-wide reading (the WS13 trade-off). ntex_bytes
  `SharedVec::is_unique` became a `high` dead finding in 0.19.0 this way
  (`let inner = self.as_inner()` typed as another function's
  `Storage{…}`), once its test sites were correctly bound. Type the local
  from `m`'s declared return type.
- **C# 14 `extension(T x) { … }` blocks are extracted as constructors**
  named `extension` (ql-codeql test fixtures). Read them as extension
  members of `T`.
- **Handler-factory qualifier by name.** `router.use("/", auth.routes())`:
  the qualifier `auth` binds by name to an unrelated in-tree function
  `auth`, which then gets a framework entry. A qualifier is a value, not
  a call of that name.
- **Koa and restify claim Express-only files' routes** where the tree
  has all three (ql-codeql `notes-api.js`: express+restify on 89
  handlers, express+koa+restify on 5, express+koa on 3). Have Koa and
  restify yield to Express through `rules::yields_in_files_importing`,
  checked over every JS/TS repo.
- **Rust facade narrowing and newtype delegation.** With facade
  narrowing on for Rust (0.19.0), a wrapper that delegates to its inner
  type takes the call: `store.core_starting()` loses
  `RunStateStore::core_starting`. Of 403 facade drops scored on the
  corpus, 68 were right and 43 wrong. Exempt a candidate whose owner is a
  field type of the facade's owner.
- **Cypress custom commands are matched by name.** A `cy.x()` naming a
  command some file registers keeps the by-name reading (~67 false edges
  over the corpus: page objects, generated clients), and inline command
  closures and `overwrite` wrappers are never reached. The exact link is
  a bridge from `Cypress.Commands.add("x", f)` to `f` or its minted
  closure.
- **Bare calls binding an unrelated type's member, other languages.**
  0.19.0 scoped C#, Swift and C++ bare calls to what the calling scope
  reaches. The all-language version (local branch
  `wip/0191-bare-scope-all-langs`) measured, on the 0.18.1 corpus: Scala
  541 intra-file highs, QL 117, Ruby 101, Dart 90 (exempt a constructor
  matched by name and the `const::` misparse owner), Java 80 (a few
  anonymous-class initializer losses), Solidity 49; Kotlin and Groovy need
  the extension-receiver lambda parse; Zig decl literals (`.init()`) are
  recorded as bare calls and bound `high` by name; Lua a `require`d module
  called through `__call`; Fortran, F#, Elixir, PowerShell and OCaml
  (qualified names carry no module path) unmeasured.
- **By-name `high` through an import that names something else.** Python
  is fixed in 0.19.0 (`import_names_callee`); the same path gives false
  `high` in TypeScript, Rust, Kotlin, Groovy and JavaScript.
- **Java/C# interface-typed receiver binding a lone in-file implementation.**
  A receiver typed by an interface may bind the one implementation in the
  calling file at `high` rather than the declaration; unmeasured, so check
  on the corpus before deciding it is wrong.
- **Go `n := NewServer()` typed by name.** The `New*` heuristic (`go.rs` ~983)
  wins over the declared result; prefer `NewServer`'s result type via
  `ReturnTypeIndex::with_go_results` so `n.Zap()` binds the right owner.
- **JS/TS parameter vs same-named import.** A parameter does not shadow an
  import of the same name, so a call through the parameter binds the import at a
  wrong `high`.
- **Python `import a, b` and loop variables.** `parse_import` keeps `os, flask`
  as one path, hiding flask from detection; split it. Comprehension and `for`
  targets do not shadow module functions, which bind at a wrong `high`.
- **Per-file gating for the remaining languages.** In Ruby, PHP, C#, Dart,
  Scala, Elixir, Perl, Erlang, Haskell and C, one import enables a rule
  language-wide (rails takes Sinatra routes); prefer the most specific rule.
- **Network routes minted from test files.** Only
  express/koa/fastify/hapi/restify/polka skip test files; Rails request specs
  (lobsters) and Laravel feature tests (monica) still mint routes.
- **Route-string gate.** No URL-scheme rejection (`$ua->get('https://…')`,
  `Cache::get('x')`, `.on('SIGTERM')` pass); path-less `use(fn)` (polka, hono,
  Socket.IO, Go routers), Bull `process(fn)`, Swift `get(use:)` are dropped.
- **Builtin root tables bypass rules.** `CONVENTIONAL_METHODS` roots `describe`
  everywhere; `LIFECYCLE` roots every Java/Kotlin `run`/`onCreate` and
  Erlang/Elixir `handle_*` with no base check. Drop `describe`, scope the rest.
- **Name-only JS `methods` match any callable.** Bind only on the
  default-exported object or a Durable Object subclass (`User.tail` is a network
  entry); stop JS `aws-lambda` taking Next.js `export default handler`.
- **Bare `on`/`process` claim every emitter.** Drop `on` from bullmq; hono `on`
  only with an HTTP-method string; keep `process.on('SIGTERM')`/`$(document).on`
  out; admit Bull `process(fn)` only when corroborated.
- **`swing` roots any listener-named method.** Move listener interfaces and
  adapters into `base_types` so `drop`/`valueChanged` stop rooting in any
  `javax.swing` file; add models, renderers, `SwingWorker` (Java, Kotlin).
- **Declarative HTTP clients become server entries.** Skip
  spring/micronaut/jakarta-rs matches inside `@FeignClient`, `@Client`,
  `@RegisterRestClient`, `@HttpExchange`; server interfaces stay entries.
- **`@Async` is a schedule entry.** Drop `Async` from `spring-jobs` (Java,
  Kotlin).
- **`compose` roots every `@Composable`.** Narrow the row to the `@Preview`
  family plus an `AbstractComposeView`/`Content` base row, then run a corpus
  A/B.
- **`mediatr` names one application's types.** Remove the three app-specific
  names from the row and check eShop's bus handlers stay live through
  `inheritance_fanout`.
- **go-testing roots `Test*` outside `_test.go`.** Require the test role in
  `match_methods` (update the pinning test, frameworks/mod.rs ~L4851); accept
  bare `Test`/`Benchmark`/`Fuzz`; enter bare `Example`.
- **Package-function registrars bind any receiver.** Accept aws-lambda-go
  `Start`, robfig `Schedule` and gcp-functions `HTTP` only through an import
  alias of the detect prefix.
- **Router setup closures and handler factories become entries.** Skip a closure
  taking a Router parameter; prefer the factory's result type (`ProcessTask`)
  over the constructor.
- **actix-web roots `main` as a network entry.** Drop `main` from the actix-web
  attributes (`main` is already a root).
- **`rtic` claims non-RTIC `#[task]`s.** Match RTIC's bare
  `#[task]`/`#[init]`/`#[idle]` only under `#[rtic::app]`, never
  `embassy_executor::task` or adk-graph `#[task]` (RS-Key: 19 false entries).
- **Rails route verbs leak.** Gate them to `config/routes*`; container verbs
  neither mint nor bind (`resources :x` may reach `XController`); read `"path"
  => "c#a"`, `to:`/`controller:`/`action:`, never `as:` (lobsters).
- **Hanami routes claimed by `rails`.** Require rails/action_controller evidence
  besides the path; limit the Lambda `module.function` dotted decode
  (frameworks/mod.rs) to rules that need it (app-terminus-hanami).
- **`laravel` ambiguous verbs mint false routes.** Drop `view`/`redirect`,
  qualify verbs (`Route::get`), never decode the route string; same hazard in
  `codeigniter` (app-monica-laravel).
- **symfony mints two entries per handler.** Drop `AsMessageHandler` from
  `symfony`; move console to a `cli` row also detecting standalone
  `Symfony\Component\Console` (`AsCommand`, `execute`; shlink 33).
- **codeigniter enters every member.** Record PHP visibility so privates and
  `initController` are not entries; add `BaseCommand::run`, `FilterInterface`,
  `$routes->cli()`, `'Ctrl::m/$1'`, CI3 `routes.php`.
- **`cpp-callbacks`/`c-callbacks` verbs match member calls.** Accept the verbs
  only bare or `std::`/`::`-qualified, in detection and capture (`bus.signal(3,
  on_event)` false root; app-smoothieware-cpp false detection).
- **Phoenix route arguments bind unrelated defs.** Skip the `live` action slot
  and keyword options in `registrar_arg`; refuse a receiver-qualified verb right
  of `|>` (Plausible: 9 `live`, 6 piped `Map.put`).
- **Elixir `@spec`/`@callback` heads read as calls.** Skip them so they neither
  call nor root same-named defs (218 `change`, loomkin 83 `run/2`); record
  `@impl`; an ExUnit `test` body roots `execute/2` (sanbase2).
- **Spock `string-named` enters production methods.** Require a test file or a
  `Specification` base before `string-named` makes a Groovy `def "…"()` a test
  case.
- **Clojure `compojure` verbs through any alias mint entries.** Keep the written
  operator in `context`; admit a route-less capture only via a `compojure.*`
  refer or alias (metabase: 18 of 32); check Elixir, Perl.
- **Lua host-global receivers bind in-tree functions by name.** Treat calls
  through `ngx`, `ndk`, `kong`, `love`, `vim` as external unless the tree
  assigns into that table (~240 wrong edges, app-apisix-openresty).
- **Foundry tests are entered as attack surface.** Add a `foundry` test rule
  (`test*`, `invariant*`, `statefulFuzz*`, `table*`, `setUp`) and skip test
  files in `match_visibility` (morpho-blue: 229 of 365).
- **Unrecognised framework annotations read `high` dead.** In Java, Kotlin and
  C#, cap a dead finding at `medium` when the method carries an unrecognised
  annotation from a detected framework (`@Tool`).
- **`.d.ts` ambient declarations reported dead.** Exclude or cap dead findings
  for ambient declarations in `.d.ts` files (5,231 of 5,295 findings on
  mcp-server-cloudflare are in `worker-configuration.d.ts`).
- **JAXB factories read `high` dead.** Root `@XmlRegistry` factory methods and
  the method `@XmlType(factoryClass = R.class, factoryMethod = "newX")` names
  (kapua `DeviceKeystoreXmlRegistry.new*`).
- **Perl `$handler` registrar values.** `get "/x" => $handler` binds an
  unrelated `sub handler` (`perl.rs::value_ref_name` strips `$`); drop scalar
  registrar values or bind only a scalar assigned `\&sub`.
- **Solidity bare calls across contracts in one file.** A bare call in contract
  A binds a same-named function of unrelated contract B; candidates should be
  the contract's own functions and its `is` bases only.
- **Nix bare name binds an imported file's attribute.** A bare name binds an
  attribute of a file merely `import`ed, wrongly `high`; such attributes are
  reached only as `x.attr` or through `with`/`inherit`.
- **R nested functions as bare-name candidates.** A function nested in another R
  function is a candidate everywhere; add R to `NESTED_SCOPE_LANGS` lexical
  narrowing, intra-file and cross-file.
- **Clojure `(comment …)` bodies.** Calls, callables and values inside `(comment
  …)` make edges; skip them as `#_` already is (`CLOJURE_NON_VALUE_FORMS` gates
  only value refs).
- **Erlang `Mod:f()` through a variable.** A remote call through a variable
  module binds the local `f` (the `m:f` arm handles atoms only); leave it
  unresolved or dynamic.
- **Erlang/Elixir wrong-arity calls.** A call whose arity matches no clause
  binds the only same-named candidate; arity is part of identity there, so
  refuse it.
- **CMake include arm tries every `CMakeLists.txt`.** `cross_file.rs` (~2286)
  pushes a literal `CMakeLists.txt` try-path for every `include`/`find_package`;
  try it only for `add_subdirectory(dir)` as `dir/CMakeLists.txt`.
- **Lua `local function` reached from requiring files.** CLAUDE.md says never,
  but `lua.rs` (~197) records it as a plain free function and a requiring file's
  bare call binds it at `medium`. Mark it file-private.
- **Haskell `hiding` and qualified imports.** `import C hiding (h)` still binds
  `h` at `high`; exclude hidden names. Resolve `import qualified … as U` /
  `U.helper` to the in-tree module (no edge today).
- **Base-type rows root private helpers.** netty, grpc-java/kotlin/dotnet,
  slick, abp-appservice, graphql-ruby and thor root every member; use
  `public_members_are_entries` or method lists; honour Thor `no_commands`.
- **Registrar values bind through locals.** Apply value-ref scope rules to
  captures: a parameter `handler` in `router.get('/x', handler)`, Clojure `(fn
  [node] …)` entering `util/node`, Rails `resources :reports`.
- **Base-type rules root private members.** Empty `methods` roots every member,
  privates too (`ItemProcessor` `validate`, Storm, signalr/orleans, actioncable,
  codeigniter); Ruby/PHP/Scala/Dart visibility is not captured.
- **Abstract declarations get entries.** Skip bodiless `abstract` declarations
  in matchers (Swift protocol requirements as `aws-lambda`, Solidity
  interfaces); enter in-tree overrides of an abstract match (`PetsApi.getPet`).
- **`super` into an out-of-tree base.** Record class declarations or refuse
  out-of-tree `super` in Dart, TS/JS, Swift and ObjC: immich `super.dispose()`,
  ObjC `[super setUp]` reaching an unrelated test class.
- **A class's own registrar-named method is taken for the framework's.**
  In a file importing FastAPI, `self.add_route("/p", self.h)` inside a class
  that declares `add_route` itself mints a `fastapi` entry for `h`
  (checked on 0.19.0; 0.19.0 fixed the cross-framework case and
  jupyterhub's proxy). A `self`/`this` registrar whose class (or an in-tree
  base) declares the verb is the class's own call.
- **`#[graphql(skip)]` members become entries.** Make
  `match_container_attributes` skip `graphql(skip)` (async-graphql) and
  `graphql(ignore)` (juniper) members.
- **ActiveJob jobs labelled `sidekiq`.** Split an `activejob` row out of
  `sidekiq` so GoodJob and Solid Queue apps are not labelled sidekiq.
- **ObjC `xctest` takes `test…:` methods with arguments.** Reject a `test*`
  match whose selector has a `:`; add `setUpWithError:`/`tearDownWithError:`.
- **OCaml data bindings and `let … in` locals become callables.** Keep
  non-function `let`s as data members only and skip `let … in` locals (Cmdliner
  `count`/`msg`/`cmd`; a bare `info` gets a `?` edge to `cmd`'s local).
- **PowerShell `azure-functions` fires on any `run.ps1`.** Gate it on a sibling
  `function.json` or `detect_calls: ["Push-OutputBinding"]`
  (app-orleans-samples' `docker build` wrapper detects today).
- **Dash `@app.server.route`.** Let `dash` count as Flask evidence for
  attributes through `.server`, or add `server.route`/`server.errorhandler` to a
  dash row (py-dash has one false high).

### Found in the 0.15.1 matrix re-check (2026-12-04)

Fixtures are under `target/scratch/matrix-audit/` (local, not committed).
Some may duplicate a language bullet below in other words; merge on
first touch.

- **Python inherited `self.m()` across files.** With `S(Base)`, `Base.inh` in
  another file and an unrelated class in the caller's file declaring `inh`,
  `self.inh()` binds the unrelated method at `high` (intra-file).
- **ObjC function-pointer parameter.** ObjC has no locals table for calls
  (`locals::collect` has no objc arm), so `void run(void (*cb)(void)){ cb(); }`
  binds a global `cb` at `high`.
- **Same-file cross-owner bare calls.** Still `high` in Ruby (a reopened class
  binds a subclass method), PHP (cross-class), Solidity (cross-contract),
  Groovy (cross-class) and Scala (cross-object).
- **Import scoping.** Still `high`: Fortran `use … only: a => b` renames
  ignored, Haskell `hiding` and instance selection, Julia unimported nested
  modules and self-constructors, Lean an unimported `B.foo`, Perl a function
  not in `@EXPORT`, PowerShell a module-private `Get-Private`.
- **Other confirmed false highs.** Lua a call before its `local` declaration,
  Nix `self.x` and out-of-scope bindings, an HCL label read as a call target.

## Engine and cross-cutting

- **Review the contributor recall stack (PR #42 and eight stacked
  branches).** Nine draft branches, `draft/recall-01` … `recall-09`, add
  C call-graph recall: macro invocation sites, receiver dispatch, indirect
  registries, field wrappers, callback parameters, tokenizer tables, build
  profiles and encoding conversion, plus a Python precision step. They
  were opened 2026-12-13 and acknowledged unreviewed for 0.19.0. Judge
  each one on its own, against the closure model and the
  all-languages rule, and run a full-corpus A/B for false edges.
- **Foreign-receiver registrar refusal for PHP and Rust.** 0.19.0's
  `ImportHeads::foreign` (a registrar through a receiver bound to an
  unrelated library is not the rule's) covers Python, JS/TS, Go, Java,
  Kotlin, Scala and C#; PHP and Rust need their `use` bindings read the
  same way.
- **Runtime HTTP servers not yet read**: JDK `createContext` handlers
  written as lambdas, `Deno.serve`/`Bun.serve`, Erlang `inets` `httpd`.
  Third-party Django signals are matched by name only.
- **Include-suffix sites still read the walked path, not
  `FileFacts::root_path`/`tree_path`**: `cross_file::collect_include_defs`
  and `nearest_include_root`, `c_macro::Includes::resolve`,
  `ql_import_targets`, `narrow_copies`, and `frameworks::deploy`
  `resolve`/`resolve_ssm`. A root literally named `tests` gives no role
  (only paths below the root count since 0.19.0), so `cgg tests` alone
  loses directory roles (file-name rules still apply).
- **The doc comment above `stdlib::TS_MEMBER_PRESERVING_TYPES` is
  misplaced** (it describes another table).
- **Partly recognised frameworks in the coverage table (downstream report,
  2026-12-04).** A framework whose routes are recognised shows no gap even
  when a second shape of the same framework (middleware, guards, filters)
  has no rule, so a machine consumer reading `seen, no rules` sees none.
  Give a rule family a list of the shapes it does not read, and report a
  framework as `recognised (partial: …)` while any is unread. NestJS's
  request pipeline (the case reported) now has a rule.

- **`base_types` never match in Go.** Key Go methods by receiver type through
  `ClassDecl` embeds so base rows match; unblocks beego, revel, iris MVC,
  grpc-go/connect-go `Unimplemented*` embeds, photoview.
- **Curried registrars.** When a registrar's callee is itself a call
  (`mcp.tool()(f)`, `register_for_llm(d)(f)`, `app.route("/x")(view)`, Slack
  `app.action(x)(fn)`), capture the outer arguments; Python first.
- **Constructed handler objects.** Expand a construction in a registrar slot
  like a type (Go `RegisterActivity(&Acts{})`, Java `SyncToolSpecification`,
  `FunctionToolCallback`, C# `MapHub<T>()`); keep overrides live.
- **Closures and lambdas belong to the enclosing function (decision,
  2026-12-08).** A call inside a closure or lambda is the enclosing function's
  call; only a callback handed to a registrar gets a minted node
  (`handler_at_<line>`). PRs #34 (JS/TS callbacks) and #35 (C++ lambdas), which
  give every closure its own node, are declined as written. Reopen only with
  one model for every language and a corpus A/B of what it costs mermaid
  readers.
- **Nested functions in Scala, Kotlin, Swift, Dart, Rust.** Add them to
  `NESTED_SCOPE_LANGS` (`nested_function_ids`), after a nesting test that
  survives parse recovery so type members are not taken for nested functions.
- **`--externals` attribution errors.** A glob `use x::prelude::*` must not
  claim std `Vec` methods; PowerShell `Start-Process` should be kind `process`,
  not `stdlib`; `--include-external` leaves must not embed receiver expressions.
- **`--externals` guesses grow surer with fewer visible imports.** Since
  0.17.1 a site sees only the imports visible at it, so the sole-wildcard and
  sole-header guesses fire more often and at higher confidence than the
  evidence warrants; discount them when scoped imports narrowed the set.
- **`--externals` tree-name matching.** Scala `io.*` packages count as
  internal when the tree has a directory of that name; read declared
  packages, not path segments. An OCaml module nested in a file and reached
  through `open` is attributed third-party; index nested modules.
- **cgg-node lacks six `RunOptions`.** No docs-check covers Node (or the C
  ABI) the way check 8 covers Python keywords; add the missing options and a
  parity check.
- **Path gates for registrars.** Ungated: Rails `config/routes*`,
  Next.js/Remix/SvelteKit/Astro route files, Jenkins `vars/*.groovy`,
  `build.zig`, Dash `layout`, GMod `GM:`, Rack/Sidekiq middleware, Grails.
- **Route extraction in `route_for`.** Package consts and `""` routes are
  lost; chained `.route("/x")` and tide `app.at`/actix `web::resource` give
  nothing.
- **Registrar capture in more plugins.** Scala, Dart, Groovy, F#, OCaml,
  Haskell, Zig, R, Starlark, PowerShell, CMake capture nothing; Kotlin only
  lambdas; also Java `Ctl::m`, C# `MapGet` lambdas, PHP `[$this,'m']`.
- **Bases split across declarations.** Union bases per type: Swift `extension X`
  and C# partial parts (EF `*.Designer.cs`, Blazor) match nothing; Kotlin
  `object : Base {}` takes the enclosing bases; first record wins.
- **`<init>` for attribute rows.** `<init>` works only on base/method rows, so
  Kotlin `init {}`, WorkManager `Worker`, Vaadin `@Route`, Kotest specs, Spring
  beans, JPA and AutoMapper constructors stay medium findings.
- **Detection engine.** `detect_calls` count everywhere (`describe` enables
  `js-test-globals`); `detect_paths` sees only parsed files of the rule's
  language; JS/TS twins share no evidence; `import_matches` is case-sensitive.
- **Client-only and sibling detect prefixes.** Narrow
  `com.amazonaws.services.lambda`, `aws-sdk*`, `org.http4s`, `socket.io-client`,
  `gorilla/*`, `Microsoft.AspNetCore`: false "seen, no rules" in 29 apps.
- **Includes through variables.** Resolve `$PSScriptRoot` dot-sources, `source
  "$DIR/x.sh"`, R `source(file.path(…))`; else bind a unique name at `medium` in
  files with no literal include (acme.sh: 0 cross-file edges).
- **Top-level cross-file calls credit nothing.** A module-level
  `no-candidate-in-file` call credits nothing in C# (eShop `MapCatalogApi`),
  Python, F# Expecto, OCaml, Perl `.t`, Lua specs, R/Bash `source()`, ScalaTest.
- **`bin/` deny dir.** Deny `bin` only when it holds no registered source, so
  Cargo `src/bin`, Dart `bin/`, dune `bin/` (ocaml.org `main.ml`) and script
  dirs are analysed.
- **Foreign-export markers.** Record cgo `//export`/`//go:wasmexport`, Swift
  `@_cdecl`, Haskell `foreign export`, Fortran `bind(c)`, Zig `export fn`,
  Erlang `-on_load`, Lean `@[export]`, Rust `unsafe(export_name=…)`.
- **Native-extension init rows.** Add a family detected by host header for
  `R_init_*` (ranger), `PyInit_*`, Ruby `Init_*` (puma), `luaopen_*`
  (Hammerspoon: 105 dead), `JNI_OnLoad`, `ERL_NIF_INIT` `load`/`upgrade`.
- **Attribute capture gaps.** Swift/Dart record only `override`/`abstract`; none
  for C/ObjC `[[…]]`, `__attribute__((constructor))`, PHP `#[\A\B]`, JVM class
  annotations as containers, C# field/param attributes, Perl `:Path`.
- **C-family value references.** `(DL_FUNC) &f` parses as `T & f` and
  `value_ref_in` has no `binary_expression` arm (method tables read dead); ObjC
  message args and ALL-CAPS macro args (`RUN_TEST`) record no values.
- **Twin rows drift.** Scala lacks 69 and Groovy 70 of 74 Java/Kotlin ids, F#
  lacks aspnet-mvc, xunit, signalr; copy rows, add groovy to
  `IMPORT_SCOPED_ATTRIBUTES`, add a twin-comparison test (JVM, .NET, JS/TS).
- **Coverage disclosure.** A language whose rules never detect counts as covered
  (acme.sh); Unreal, Drogon, AVA, bun:test, QUnit, Kotest, Lapis lack rows;
  "detected, no entry" fires on client imports; parse errors unnoted.
- **Interface-satisfaction matcher (Go).** Root a type's methods when its method
  set covers a listed interface (ebitengine `Update`/`Draw`/`Layout`, go-flags
  `Commander.Execute`, fyne renderers, river `Work`).
- **Class-level markers naming members.** Add a member filter to
  `container_attributes_for`: Haystack `@component` (`run`/`warm_up`), Swift
  attribute macros, C# `[GenerateJsonSchema]`, Rust `#[derive(Tool)]`.
- **String-named members.** Root members a string names: LlamaIndex
  `spec_functions = ["m"]`, Langroid `request = "m"`, langchainrb
  `define_function :m`, `this.schedule(60, "cleanup")` (Mail-0/Zero).
- **Registrar wrapper propagation.** When a helper's function parameter reaches
  a registrar argument, treat the helper's call sites as registrations
  (github-mcp-server `NewTool[In,Out]`, mcp-grafana `MustTool`); Go, TS, Python.
- **Facade narrowing drops `EntityManager.save`.** Re-examine facade/delegatee
  narrowing in `RECEIVER_METHOD_LANGS`, which drops `EntityManager.save` in
  typeorm.
- **Typed fields: Swift extensions, Scala owner-less methods.** Index owner-less
  Swift extension members under the extended type, and give Scala methods whose
  class header failed to parse an owner, so field-typed calls bind.
- **Duplicate external bucket records for alias calls.** Under
  `--include-external` a call through an alias in Zig, Dart, PHP or Clojure
  lands twice in the external/stdlib buckets; record it once.
- **Stdlib table gaps.** Add `strcontains` and the other Terraform 1.5+
  functions to `stdlib/hcl.txt`, and `get_class_methods` to `stdlib/php.txt`.
- **Misleading labels.** Withheld `only-used-by-tests` rows say "signal not
  extracted" (`deadcode/report.rs`); give them their own label. The stderr "N
  unresolved call(s)" counts external calls; count only unresolved or relabel.
- **`scripts/framework-coverage.py` has no `CGG_TOTAL_BUDGET`.** Add the
  whole-run cap every other corpus script has.
- **Kotlin capability `max_confidence`.** `deadcode/mod.rs` reports `high` from
  `signals_complete()` while every Kotlin finding is capped at `medium`; report
  the cap actually applied.
- **Detect-only or partial rows.** `jane-street-command`, `targets` sourced
  scripts, `zig-httpz`, Room migrations, Hubitat `runIn`, Temporal Java, Forge
  `addListener`, Vapor closures, `BOOST_AUTO_TEST_CASE`, ESMF, `.ino`.
- **`RootKind::ManifestEntry` is never constructed.** The variant in
  `cgg-core/src/deadcode.rs` has no producer; remove it, or construct it for
  build-manifest roots.
- **DSL block callables.** No callable is minted for Zig `test` blocks, R
  testthat `test_that`, Pester `It`, Dart `test()` or gMock `MATCHER`.
- **Duplicate `handler_at_N`.** Name minted closures by line and column in every
  minting plugin (JS/TS, Swift, Go, PHP, Ruby, Lua, Kotlin, Perl, Clojure) so
  two one-line blocks on one line (nested `it(…)`, Clojure nested routes) stop
  colliding.
- **Generic and aliased bases.** Pin Python `Base[int | str]`, multi-line
  `Base[...]` (proxmoxve coordinators) and TS `Base<A | B>` with tests; resolve
  Kotlin `typealias` bases (mihon Paging sources).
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
- **Member-less bases.** A base type with no members of its own (`EmptyBase:
  XCTestCase` in Swift, Dart and C#; Ombi jobs) still needs its subclasses'
  members matched.
- **Provider-SDK gap rows.** Add detection-only rows with gap text for `openai`,
  `anthropic`, `google.genai` and boto3 Bedrock action groups; let a rule with
  matchers print a partial gap in the coverage table.
- **`registered_by` on tool entries.** Record the registration site's enclosing
  callable as `registered_by` on the JSON framework entry so tools group by
  agent; no default edge.
- **Path and config entry points for agents.** Default-export entries for
  `src/tools/*.ts` (xmcp, Raycast); read `langgraph.json` `graphs` and
  `auth.path` `file.py:attr` entries.
- **One site, two rules.** `frameworks::dedup` keys on `(target, framework,
  route)`, so two rule ids matching one site and target mint two entries; dedup
  per site and target across framework ids.

- **Gaps the 0.15.1 matrix re-check found.** Build-output directories
  (`_build`, `.lake`, `zig-cache`, …) are not in the walker's deny list;
  PowerShell `& "git"` makes no externals site though `&` is in
  `PROCESS_SPAWN_APIS`; Apex externals are 0% attributed (`System.debug` is
  `unattributed`); Fortran folds case only for names a local binds, so `FOO()`
  never reaches `subroutine Foo`; Solidity, F#, Julia and PowerShell are not in
  `OVERLOAD_ARITY_LANGS`; Perl, Fortran, R, Bash, PowerShell, Solidity, Nix,
  Starlark and CMake record no value references outside registrar arguments.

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

- **TS/JS arrow functions passed at module scope get no callable node.**
  `hub.register((e: any) => e)` at module level produces no closure, so
  its body is outside the graph (inside a function the closure exists).
  Graph completeness, independent of externals. Separately, consider
  listing a hand-off for an inline closure when its node exists
  (`bus.on('tick', (e) => e.id)`); today inline closures are excluded by
  design.
- **Member chains that cross libraries** are named after the head's
  library: rxjs `subscribe` after Angular `MatDialog.open()`, std
  `Iterator::find` after `Url::query_pairs()`, vert.x core vs ext, gin
  `c.Request.Context`. Needs return-type knowledge per library (the
  chain-head rung has had this since 0.18.1, the 0.19.0 receiver follower
  too).
- **Receiver-follower gaps** (`externals/receivers.rs`): inherited-method
  attribution through a base chain (Doctrine `findOneBy` on an in-tree
  repository extending a library class); loaders `LIBRARY_LOAD_APIS` does
  not list (`ffi.loadlib`); a C# fluent chain through `global::System`;
  Perl and PowerShell bindings; bluebird/Q `then` is the library's own
  (211 sites given up), Spring `UriComponents.encode()` returns an
  object (13), and libloading/`NewLazyDLL`/koffi handles are no longer
  followed; `r = s.get(u); r.json()` and JVM `toString` on a member chain
  stop the follower. The bindings walk costs time in TS-heavy repos with
  little output (rn-expensify +6.3% under `--externals=all`).
- **Externals classification nits.** Java/Kotlin head-segment
  classification (`com`/`org` through `knows(head)`) is coarse; Zig
  constructed symbols repeat `Ast.Ast` (`symbol_for`); PHP library names
  differ in case (`GuzzleHttp\Client` vs `guzzlehttp\client`).
- **Hand-off gaps left by 0.19.0** (`cgg_resolve::handoffs::bind` lists
  a callable only for one certain in-tree target):
  - a hand-off through a typed variable (`x::m`, a C# `x.M` method group)
    is not bound, because type propagation runs before the records exist;
  - Java `X.this::m` and methods of anonymous JS/TS classes;
  - wholesale imports (Dart unprefixed, Python `*`, Rust glob, Scala
    wildcard, C# `using static`, Swift module-wide) are not followed;
  - fields inherited from another file, and C++ fields declared only in a
    header, are not seen as data;
  - namespaced PHP callable strings;
  - same-package Java/Kotlin constructor references bind only at
    `medium`, and Dart cross-file constructor tear-offs not at all
    (a Dart construction resolves to nothing cross-file), so neither is
    listed;
  - a C# top-level local function in top-level statements reads as
    shadowed by its own block binding (`value_refs::binding_is_a_value`;
    `--reference-edges` too).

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
- **cgg-taint-trace: untyped fan-out chains** are the main precision gap
  left. An untyped receiver still fans out to every same-named method
  (cap 64), and the hops chain across unrelated classes: on netbox, 286
  of 303 request → `exec` findings go `instance.save()` → 57 `save`
  candidates → … → a custom script's `exec` (cgg itself refused that site
  at its cap). Honour cgg's candidate count, or stop a same-name hop into
  another class.
- **cgg-taint-trace: receiver sources can pull in giant slices.** With
  `--source receiver:…`, pygpt-llamaindex went from 43 s to 520 s CPU (0
  findings) and scala-spark from 72.7 s to a timeout: seeds in nested
  callback or socketserver handlers activate a huge component. Helper
  methods outside a set's method patterns can also carry the receiver's
  taint through unknown `self` calls.
- **cgg binds a dict's `params.get` to an in-tree `get` method**, which
  the tracer then follows.
- **cgg-taint-trace: `response_targets` and `site_claimed` match a shared
  chain site by span only** (the edges themselves are split by callee
  name since 0.19.0); no wrong result seen.
- **Handler factories returning a method value.** A factory returning a
  function declared elsewhere (`return ctrl.handleX`, `return
  this.handle`) is not entered: the reference has an edge only under
  `--reference-edges`/`--dead-code` (homebox lost 3 entries in 0.19.0).
  Factories are N/A for C and Fortran (no closures); Kotlin, Scala and
  Dart need registrar-argument capture first.
- **HTTP linker suffix matches count targets, not routes.** A client
  matched by path suffix may reach only one handler; a route that now
  also enters a middleware factory has several, so 11 low client edges
  dropped in 0.19.0 (ghost, gitea, revel, outline). Count one route.
- **Go `x := &T{}` locals do not type their receiver** (same package):
  `x.Run()` over two `Run` methods is `candidates-in-other-files`, and a
  handler factory reached that way stays undecided.

### Rust: left after the 0.19.0 crate-scope work

- **zbus `#[proxy]` generated types.** `let Some(proxy) =
  self.proxy.as_ref()` now types `proxy` as the macro-generated
  `…ProxyBlocking`, which is not in the tree, so the lookup is refused
  (260 edges in app-opengamepadui-gdext). Map `{Trait}Proxy` /
  `{Trait}ProxyBlocking` to the trait.
- **Typed owner lookup should prefer the type the calling file
  declares**: `BrotliEncoder<Writer>` reaches another crate's
  `Writer::flush` at `medium`.
- **Impl-level generic bounds** (`impl<B: Backend> S<B>` with a field of
  type `B`) are not read; function-level ones are.
- **A trait whose only members are async default methods** is not seen
  as declared by the dead-code contract check.
- **Analogues in other languages.** Crate scope: Go multi-module
  `go.mod` require/replace, JS/TS workspace `package.json`
  dependencies, Maven/Gradle modules, .NET `ProjectReference`. Variant
  and optional payloads: Scala case-class patterns and `Option[T]`,
  Kotlin `when (x) { is Foo -> }`, Swift `case .foo(let x)`,
  OCaml/F#/Haskell constructors, TS discriminated unions, Java
  `Optional<T>`. Generic bounds: verify TS `<T extends Foo>`,
  Java/Kotlin `<T extends/: Foo>`, C# `where T : IFoo`, Swift `<T: P>`,
  Scala `[T <: Foo]`, Go constraints.

## Performance

- **The handler-factory pass re-parses minified bundles, serially (0.19.0).**
  `read_factory_bodies` (`crates/cgg/src/lib.rs`) parses again each file that
  defines a function called as a registrar argument, one file at a time. In
  app-kori-ktorclient (three 2.7 MB `mermaid.min.js` copies) the pass
  (`--profile` span `resolve::handler-factories`) costs 3.4 s and the run goes
  3.9 → 7.3 s with an identical graph. app-salvo-examples, app-aiproxy-hangfire
  and app-gochoria-nats are over max(10%, 1 s) for the same reason. Skip files
  over `MINIFIED_LINE_BYTES` (the factory stays undecided and keeps its by-name
  reading), read the rest under rayon (the answer is a map), and dedupe
  `pending` with a set. Check that the full-corpus A/B shows no change outside
  minified files.
- **zig-zig and deer-flow near the corpus cap.** zig-zig ran ~38 s and deer-flow
  21–45 s under load against the 60 s `CGG_REPO_TIMEOUT`; at 0.17.0 zig-zig
  still took 44.9 s (default `--jobs`, load average 14.5, 2026-12-08). On
  2026-12-15 zig-zig took 58.3 s on 0.18.0 and 55.6 s on 0.18.1 and tripped the
  cap in the 0.18.1 framework-coverage gate (load average 8). Fixed for
  zig-zig in 0.18.1 (the FFI linker's per-site callable scan; 28.8 s).
  deer-flow is still to profile.
- **`channels::clients_for` byte-window scan.** Replace the per-table
  `src.windows(r.len()).any(…)` with one memmem or Aho-Corasick pass over all
  receivers.
- **`graphql_ops::applies`/`graphql_minded`.** Replace up to nine `contains_ci`
  window scans with one precompiled `(?i-u)` regex per function.
- **One shared collector walk.** Bridges, grpc, http, trpc and graphql_ops each
  walk the tree; share one walk, and gate TypeScript `http::collect` on
  decorators or client imports (`http::applies` is true for every TS file).
- **Child `Vec` per node in collector walks.** Push children onto the walk stack
  in place (http, channels, graphql_ops, queues, trpc, grpc) and reuse one
  cursor in graphql_ops.

## Languages and frameworks

### Python

- **A Sphinx `app.connect("event", f)` is labelled `django-hooks`.** A
  receiver-qualified `connect` needs no Django evidence in its file, so
  the `setup(app)` hooks in py-falcon's `docs/ext/*.py` are Django
  lifecycle entries. They are real run-time hooks, so they are right as
  roots, but the framework is wrong. Require the rule's evidence for
  `connect` in the file, or add a `sphinx-extension` row.
- **Python member alias through a `self.` field.** `f = self.loader.load; f()`
  stays untyped; resolve the alias head through the field's type so `f()` binds
  `Loader.load`.
- **`from aiohttp import web` records `aiohttp`.** Record one path per imported
  name so an `aiohttp.web` prefix fires, or detect
  `web.Application(`/`RouteTableDef(`.
- **Web rule rows (Python).** fastapi `on_event`; flask/quart Blueprint `app_*`,
  `teardown_appcontext`, `context_processor`, `register_error_handler`,
  `@app.cli.command`; falcon `on_get_*`; robyn `on_connect`/`on_close`.
- **django CBV/DRF hooks.** Root `get_queryset`, `get_context_data`,
  `form_valid`, `get_success_url`, `dispatch`, `get_serializer_class`,
  `perform_*`, `require_GET`/`_POST`, DRF `action`, `handler404 = "…"` strings.
- **Cloud rule rows (Python).** azure-functions
  `generic_`/`kafka_`/`sql_`/`warm_up_`/dapr triggers; firebase v2 decorators;
  powertools `resolver`/`idempotent*`; dash `layout` in `register_page` modules.
- **celery signals and Task hooks.** Per-signal `*.<signal>.connect` patterns
  (`worker_ready`) and Task `on_failure`/`on_success`/`on_retry`/`after_return`
  hooks (app-hypothesis-pyramid).
- **Library rule rows (Python).** `atexit.register`, `Thread`/`Process.run`,
  sqlalchemy `@validates`/`event.listen`, django-admin, Lightning, scrapy
  callbacks, dramatiq, huey, apscheduler `add_listener`, `typer.run`.
- **pytest and unittest gaps.** pytest `pytest_*` hooks and a `conftest.py`
  detect path; unittest `setUpModule`, `tearDownModule`, `load_tests`,
  `setUpTestData`, bases `SimpleTestCase`/`TransactionTestCase`/`APITestCase`.
- **Detect-only Python rules.** Rows for sanic, pyramid (`includeme`,
  `@view_defaults`), bottle, gradio, nicegui, panel, streamlit, airflow,
  prefect, dagster; Tornado route tuples.
- **Google ADK.** Add a `google.adk` row: `Agent(tools=,
  before_model_callback=)` keyword slots and `_run_async_impl`.
- **Microsoft Agent Framework (Python).** Add `agent_framework` rows:
  `@ai_function`/`@tool`, `Executor` + `@handler`, `@executor`, middleware
  `process` (the existing rows are C# only).
- **AG2 / AutoGen 0.2.** Add a row for `register_function`, `register_for_llm`
  and `register_reply`; needs curried registrars.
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
- **Bound methods through untyped receivers.** Bind a bound-method registrar
  value through an untyped or subscript receiver (`add_node("p",
  agents["e"].plan)`); 7 of 11 nodes unbound on app-gpt-researcher-langgraph.
- **SSM API steps.** `aws:invokeLambdaFunction`, `aws:executeAwsApi` and
  `aws:executeAutomation` steps should become externals or links to the in-tree
  Lambda/automation; API-only SSM documents are not read at all.
- **A decorator entry evicts the `path()` route.** Keep or merge the `path()`
  route when a decorator also matches; stop listing aws-lambda under "seen, no
  rules" when powertools claimed `lambda_handler`.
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
- **Keyword values credit by name.** A top-level `on_handoff=on_handoff` should
  credit only the bound function, not the same-named `MyAgentHooks.on_handoff`.

### JavaScript and TypeScript

- **An in-tree instance imported from another module keeps its by-name
  reading** (`import { store } from "./db"` where `db` builds
  `new Store()`); an external one is `external-module` since 0.19.0. Make
  it a typed lookup (Python and Go the same).
- **Computed TS types on function locals and `this.` fields**
  (`ReturnType<…>`, `InstanceType<…>`, `Awaited<…>`) are typed as the
  operator name; 0.19.0 refuses them only for module bindings
  (`stdlib::TS_TYPE_OPERATORS`). Applying the refusal everywhere added
  199 by-name edges, so it needs the declared-return reading first.
- **TS locals assigned from a bare call are not typed from its declared
  return type** (superset `const channel = getChannel()`).
- **`new ns.T()` fans out.** A construction through a namespace import is not
  read as the module's `T`, so the call fans out by name; bind it like
  `ns.f()`.
- **TS `namespace` `import x = A.B`.** The `import =` alias inside a
  `namespace` is not resolved; read it as an alias of `A.B`.
- **JS/TS coincidental roots in vendored code.** Some JS/TS root rules match by
  coincidence in vendored files and hide findings there; identify them and gate
  by file evidence or by excluding vendored files.
- **JS/TS registrar shapes.** Root the method `schedule(…, "method")` names
  (Cloudflare Agents); read slots two levels deep; Vercel AI tool names from
  object keys; credit a renamed import used only as a module-level value.
- **Route objects and controller tuples.** Read `path`/`url` from hapi
  `server.route({…})` (arrays too) and fastify `route({ url, handler })`; pair
  AdonisJS `router.get('/x', [Controller, 'index'])` like PHP.
- **Object-literal handlers are not callables.** Mint key-path callables
  (`'tasks.insert'`, `Query.author`); rows for `Meteor.methods`/`publish`,
  Feathers services, `Bun.serve({ fetch })`, `createSlice` reducers.
- **Cloud rule rows (JS/TS).** azure-functions v4 (verbs, `generic`, `sql`,
  `warmup`, `mcpTool`, `app.hook`) behind per-file gating; firebase v2
  (`onCallGenkit`, `onTaskDispatched`, `before*`, `onObject*`, alerts).
- **React.** Add a base-typed row (`Component`, `PureComponent`; node false)
  with `render` and class hooks; `react-hooks` has no methods; consider
  `useReducer`, `useSyncExternalStore`, `useImperativeHandle` callbacks.
- **Vue and Svelte.** Behind per-file gating: Options-API members (`setup`,
  `mounted`, …), `onMounted`/`watch`/Svelte `onMount`/`onDestroy`; detect Svelte
  5 `*.svelte.js`; `.vue` parsing is a minor release.
- **electron main process.** Add `webContents.on`, `win.on`,
  `globalShortcut.register`, `protocol.handle`, `autoUpdater.on`, Menu `click:`,
  `app.whenReady().then(fn)` with correct kinds (repro app-insights-feathers).
- **NestJS.** `Search`, WebDAV verbs, `GrpcMethod`/`GrpcStream*`,
  `ResolveReference`; a lifecycle row (`onModuleInit`: ghostfolio 11 dead) plus
  guard/pipe/filter hooks; new `nestjs-events`, `nestjs-bull`, `nestjs-cqrs`.
- **Angular.** Split the `ng*` hooks into a methods-only row (ghostfolio 9
  dead); `container_attributes_for` `@Component`/`@Injectable`/`@Pipe` so DI
  constructors root; read inline `template:`/`host:`.
- **Detect-only JS/TS rules.** Rows for fastify (verbs, `addHook`, `register`,
  `setErrorHandler`), hapi `ext`, oak (app-edrys-oak 14 routes), meteor
  `publish`, hono `openapi`, loopback `@operation`.
- **File-convention frameworks.** Next.js `generateViewport` and layouts; file
  routers for Remix, SvelteKit, Astro (gap-only now); Nuxt `defineEventHandler`
  registrar and `h3` detect; `.svelte`/`.vue`/`.astro` parsing is a minor.
- **Test harness shapes.** Admit `test.each(t)(…)`, `describe.each`, `it.for`,
  `test.skipIf(c)(…)`, node:test `t.test`, Playwright `test.extend`; root
  `globalSetup`/`mochaHooks`; classify `.cy.*`, `.e2e-spec.ts` as tests.
- **AVA, bun:test, node-tap, QUnit, Deno.test.** Add rows, with a receiver
  allowance in `admits` for `QUnit.test`, `t.test`, `Deno.test`.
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
- **TS module augmentation (0.15.0 regression).** A `this.<field>` typed with an
  external `T` should reach the in-tree `declare module` augmentation's `m`.
- **Express route-less `use` through other receivers.** Recognise `use` on other
  receiver names (`membersApp.use`) and factory-returned middleware.
- **`.bind` handlers.** Make `app.get(p, ctl.m.bind(ctl))` an entry for `m`
  (Palmr fastify controllers; today dead-code credit only); confirm by test that
  `new CronJob(e, function hourly(){})` roots `hourly`.
- **Deno and import specifiers.** Add `Deno.serve` to deno-http `detect_calls`;
  normalise `npm:express@4`, `jsr:@hono/hono`, `https://deno.land/x/…`
  specifiers once before prefix matching.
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
- **Web extensions, Redux Toolkit, Capacitor.** Detect `chrome.*.addListener` by
  callee head (darkreader); `createSlice` reducers (needs object handlers);
  Capacitor `App.addListener('backButton', fn)`.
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
- **zod `.describe()` detects `js-test-globals`.** Let its bare `detect_calls`
  entries match only receiver-less calls or test files; today
  `z.string().describe()` makes a non-test file report "seen, no rules".

### Java

- **Typed fields through `this.`.** Java and C# type a bare field receiver
  (`zq.m()` binds `high`), but `this.zq.m()` still fans out by name, and C#
  properties are untyped; read `this.<field>` like the bare name.
- **Java generic `new Box<>()` never binds.** `java.rs` (~347) records the
  construction under `Box<>`; record a `generic_type` creation under its bare
  class name.
- **Android rows miss callbacks.** Activity: `ReactActivity` base, menus,
  `onSupportNavigateUp`, `onKeyDown`; Fragment: `onCreatePreferences`,
  `onActivityResult`; Service: TileService, `onInterrupt`, Wear tiles.
- **No rows for Android adapters, listeners, ViewModel, FCM.** Node-false rows
  for `RecyclerView.Adapter`, `BaseAdapter`, `OnClickListener`, `TextWatcher`,
  `ViewModel.onCleared`, lifecycle observers, FCM.
- **`spring-context` misses container callbacks.** Bases `ApplicationListener`,
  `*Runner`, `InitializingBean`, `DisposableBean`, `SmartLifecycle`,
  `BeanPostProcessor`, `*Aware`; root stereotype constructors.
- **Non-Spring server annotations.** Quarkus, Micronaut, EJB
  `Schedule`/`Timeout`, MicroProfile `@Incoming`/`@Outgoing`, `@ServerEndpoint`
  hooks, JAX-RS `ExceptionMapper`/filters, `SchedulingConfigurer`.
- **Lombok `onConstructor`.** `@AllArgsConstructor(onConstructor =
  @__(@Inject))` / `onConstructor_` should put the injection marker on the
  generated constructor so JSR-330/Spring DI rules root it.
- **Spring implicit single-constructor injection.** `spring-di` roots
  `@Autowired` only; a class's sole constructor, injected implicitly, is not
  rooted.
- **`java-concurrent` misses executor callbacks.** Add
  `RecursiveTask`/`RecursiveAction`/`CountedCompleter.compute`, `newThread`,
  `uncaughtException`, `rejectedExecution`; drop the `java.lang.Thread` prefix.
- **`guice`, `dagger`, `jackson`, Gradle rows.** Guice
  `configure`/`configureServlets`, dagger `AssistedInject`, jackson `JsonKey`
  and serializers, Gradle `@Option`/`@OptionValues`, `WorkAction`/`ValueSource`.
- **JVM test rules miss documented shapes.** JUnit 5.13 class hooks,
  `DataPoints`, `suite`, JUnit 5 extensions, JUnit 4 `TestRule`, testng
  listeners, cucumber `Default*Transformer`.
- **Persistence and service loading.** Move `AttributeConverter` to
  `jpa-lifecycle`; add `readExternal`/`writeExternal`, `@Serial`; read
  `module-info.java` `provides` (patch) and `META-INF/services` (minor).
- **Spring messaging and GraphQL.** Add `ConnectMapping`,
  `MessageExceptionHandler`, `GraphQlExceptionHandler`,
  `@SqsListener`/`@PulsarListener`/`@DltHandler`, Spring Cloud Stream.
- **Container callbacks (`servlet`, `spring`).** Servlet `init`/`destroy`,
  `ServletContainerInitializer`/`WebApplicationInitializer.onStartup`, attribute
  listeners, `HandlerInterceptor` hooks, `HealthIndicator`.
- **Class-level route prefixes and double nodes.** Fold `@Path` into the verb so
  a JAX-RS method mints one entry; join the class
  `@Path`/`@RequestMapping`/`@Controller` prefix into the entry's route.
- **Detect-only JVM rules.** Give rows to spring-integration, camel
  (`RouteBuilder.configure`), dropwizard, vaadin, kafka-streams, vertx
  (`AbstractVerticle` `start`/`stop`) and struts (Java, Kotlin).
- **APPS claims (Java).** Move JabRef's `swing` claim to freeplane, drop
  thingsboard's `~aws-lambda`, claim `vertx`; find apps for akka, spring-batch,
  aws-lambda, azure/gcp functions, android-worker.
- **Jakarta CDI observers.** Extract `@Observes`/`@Disposes` from parameters and
  add a `@Produces` row (geopulse: 16 findings).
- **Quarkus MCP server.** Add an `io.quarkiverse.mcp` row for
  `@Tool`/`@Prompt`/`@Resource`/`@Complete*` (EDDI: 14 dead → 2).
- **Google ADK Java.** Add a `com.google.adk` row plus class-literal and string
  capture for `FunctionTool.create(X.class, "m")`.
- **Embabel, AgentScope.** Add rows for GOAP
  `@Action`/`@AchievesGoal`/`@Condition` and `toolkit.registerTool(obj)`
  `@Tool`s.
- **Java registrar arguments.** Capture `object_creation_expression`,
  `class_literal` and method references as registrar arguments
  (`VALUE_REF_REGISTRAR_LANGS` is Rust only), so `.tools(new X())` can be a row.
- **CDI observer methods.** Capture Java parameter annotations so a rule can
  enter `void m(@Observes T)` / `@ObservesAsync` (3 high dead on
  app-eddi-quarkus).
- **Inherited field types.** Type a `protected` field a subclass inherits
  (`BaseResource.datasetService`) through the in-tree base chain;
  `record_member_fields` types own fields only (app-marquez-dropwizard: 34).
- **Typed receiver to an inherited method.** `Group parent; parent.isVisible()`
  inside `Gizmo.isVisible` (`Group extends Gizmo`) gets no edge, for locals and
  fields (shatteredpd).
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

### Kotlin

- **Top-level `val` instances used from another file are by-name.** A
  top-level `val c = Lib()` is external in its own file, but a use from
  another file still fans out by name (Swift globals the same).
- **`fun f() = 1 fun g()` on one line.** 0.17.1 separates a declaration
  after a `}`, not after an expression body, so the second member is still
  lost.
- **`operator fun` members have no caller.** Bind operator syntax (`by` →
  `getValue`, `p()` → `invoke`, `+` → `plus`), or root an `operator` marker in
  `kotlin-runtime` exempt from `IMPORT_SCOPED_ATTRIBUTES`.
- **Kotest and Spek are silent.** Add a detect-only `kotest` row (`io.kotest`,
  `org.spekframework`), then base types over `FunSpec`, `StringSpec`, … rooting
  the spec constructor as a test entry (ort: 342 spec files).
- **Kotlin `typealias`.** Record `typealias A = B` in the Kotlin plugin and read
  it in `type_hints::type_alias_index` (C++ only today), so aliased return types
  and locals type their receivers (2 edges lost in WS35).
- **Kotlin trailing lambda in arity narrowing.** `accepts_arity` only counts;
  bind a trailing lambda to the last function-typed parameter so overloads
  ending in a defaulted lambda narrow to one (12 edges back to `high`).
- **Kotlin getters, enclosing members, companions.** Read a `get()` on the line
  after the property; prefer an enclosing-class member over unrelated same-named
  ones; keep the owner of a one-line `companion object Name { … }`.
- **General Kotlin lambdas and coroutine bodies.** Only registrar trailing
  lambdas are minted; other lambdas and coroutine bodies are still not callables
  (disclosed limitation).
- **Ktor modules named in `application.conf`.** Root top-level `Application.*`
  extension functions (via `signature_hint`) so `EngineMain` modules are live
  (app-kotlinconf-ktor); reading the conf is a minor.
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
- **`Foo()::m` bound references.** `record_callable_reference` should type a
  construction receiver as `Foo`; today it is `candidates-in-other-files`.
- **Glance widgets.** Add a `GlanceAppWidget` `provideGlance`/`providePreview`
  row (app-kori-ktorclient).
- **P3 Kotlin rows.** Vert.x CoroutineVerticle, Koin annotations, Kobweb,
  http4k, Javalin Kotlin DSL, Kord; the last three need registrar and lambda
  capture.

### C\#

- **`global using` hides frameworks.** Strip `global` in `record_using` and
  apply it project-wide for detection; add `CreateBuilder`/`CreateSlimBuilder`
  detect calls; csproj `<Using>` and SDK implicit usings are a minor.
- **C# `global using static`.** `record_using` checks `starts_with("using static
  ")`; treat `global using static N.T;` as static, T's members visible
  unqualified below the declaring file.
- **C# lambdas in field initializers.** Record calls inside a lambda in a field
  initializer (`static readonly … = Register(…, (o, x) => o.M(x))`);
  app-openkh-mcmaster `SetDebugLayoutRenderer` is a false high until then.
- **C# harness attributes and fixtures.** `*Fact`/`*Theory`/`*TestMethod`
  patterns, Unity tests, xUnit `IAsyncLifetime`/fixture constructors, NUnit
  `TestFixtureSource`, MSTest `DynamicData(nameof(M))`.
- **Unity callbacks.** Add `AssetPostprocessor`/`EditorWindow` callbacks
  (app-unity-boat), and a "first string is the handler" flag for
  `Invoke`/`InvokeRepeating`/`SendMessage`/`StartCoroutine("M")`.
- **App-model rows (C#).** Add `IHostedLifecycleService` hooks,
  `ModelSnapshot.BuildModel`, Reactive* bases, a Godot underscore-name
  companion, WPF/MAUI `OnStartup`/`OnPaint`/`OnAppearing`, finalizers.
- **Serialization and MVVM rows.** Add System.Text.Json/Newtonsoft/XML hooks,
  `IRecipient<T>.Receive`, `ObservableRecipient` `OnActivated`/`OnDeactivated`,
  and `[ObservableProperty]` `On<Name>Changed`/`Changing` partial hooks.
- **Markup and code-behind.** Accept `Click="{x:Bind Go}"` without `(sender,
  args)`; imply `ComponentBase` for a `.razor.cs` beside a `.razor`; parse
  `.razor` `@code` (eShop), meanwhile gap `blazor-lifecycle`.
- **ASP.NET pipeline members.** Base rows for MVC filters, `IEndpointFilter`,
  `IMiddleware`, `ViewComponent`; capture `UseMiddleware<T>`,
  `Startup.Configure*`; `MapFallback`, route-gated `Map` in `aspnet-minimal`.
- **Serverless and messaging rows (C#).** aws-lambda, azure-functions
  Durable/middleware, masstransit, quartz listeners, hangfire filters, Godot 3
  `godot-rpc`, DNNE `Export`.
- **`wcf` can enumerate.** Set `attributes = ["OperationContract"]`
  (implementations reached via `inheritance_fanout` under `--dead-code`; client
  proxies carry it too); do F# too (orleans-samples `wcf` 0 → 20).
- **APPS claims (C#).** Real apps for `wcf`, `azure-functions`,
  `blazor-jsinterop`, `dotnet-ffi-export`, `godot-rpc`, `aws-lambda`, UI rules,
  `gcp-functions`; move serialization/benchmark/xunit-data claims to apps.
- **WinUI 3/UWP.** Add a lifecycle row (Files: 49 entries) together with the
  `{x:Bind}` markup fix.
- **GraphQL.NET, Hot Chocolate.** Add GraphQL.NET (`ObjectGraphType`
  constructors hold resolvers; Squidex 56) and Hot Chocolate
  `[QueryType]`/`[ExtendObjectType]` containers and `ObjectType<T>.Configure`.
- **Discord bots (C#).** Detect-gated network row for
  `Discord.Interactions`/`Discord.Commands`/`DSharpPlus`
  `[SlashCommand]`/`[Command]` (SysBot.NET: 81).
- **Microsoft 365 Agents SDK.** Add `Microsoft.Agents.Builder` rows for
  `[MessageRoute]`, `*Route` and `OnActivity`.
- **Collection-expression value refs.** Registrar capture reads
  `collection_expression`, but elsewhere csharp.rs records none: a private tool
  passed only in `[GetWeather]` under an unnamed verb is still dead at `high`.
- **`global using` scope in the resolver.** `heads.rs` applies
  `cs_global_usings` run-wide; make it per project directory, as the externals
  pass does.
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
- **Top-level statements have no default callable.** `Program.cs` top-level
  statements get a `<module>` caller only under `--module-scope-calls`; decide
  whether the default graph gets a callable or root node.
- **EF fluent chains and untyped lambdas (externals).** Attribute C# EF fluent
  chains and untyped lambda parameters under `--externals`.

### Go

- **Go struct-field function values carry no context.** Record the composite
  literal's type and key (or selector) on value refs so rows can name `RunE:
  run`, `Handler: h`, `e.HTTPErrorHandler = f` (cobra, echo).
- **Router and job rows (Go).** Listed router rows; temporal
  `*WithOptions`/child/query/update; gcp `funcframework.Register*Function*`;
  go-encoding `AppendText`/`AppendBinary` in `GO_STDLIB_INTERFACES`.
- **robfig `Schedule(spec, cron.FuncJob(f))` is not entered.** Let the wrapper
  descent in `collect_value_refs` (registrar.rs) run for non-ambiguous verbs
  without a route string.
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
- **LangChainGo.** Add a framework interface table checked through `go_iface`
  for `tools.Tool` (Name/Description/Call) and `callbacks.Handler`.
- **Genkit Go, ADK Go.** Add rows for `DefineTool`/`DefineFlow` and
  `functiontool.New` (needs a built-in path verb).
- **Same-package composite-literal typing.** Type `x := &T{}` / `T{}` for a
  same-package type (only imported `pkg.T{}` is typed), so `mcp.Use(y.B)` binds
  and `x.A()` stops fanning out.
- **kong, mage.** Add kong `cmd:""` tagged fields and `Run`/`Before*`/`After*`
  (crossplane), and exported functions of `//go:build mage` files.
- **connect-go, twirp, go-zero, gogf, kitex.** Network rows for type-handed
  services and struct-field routes, after the Go base-type and struct-field
  items land.
- **P3 Go rows.** uber-fx/dig, godog, cloudevents, gofr, Encore `//encore:api`,
  telebot, Dapr, Cadence.
- **Small Go tool APIs.** Add rows for anthropic-sdk-go toolrunner,
  trpc-agent-go, mcp-golang, go-mcp, openai-agents-go and langgraphgo.

### Rust

- **`use` inside an inline `mod`.** A `use` written inside `mod m { … }` is
  not read as that module's import; scope it to the module.
- **Rust detection reads only `use`.** Count the first segment of a scoped
  attribute or path (`tauri::`, `shuttle_runtime::`, `cortex_m_rt::`) as
  evidence; move `interrupt`/`exception`/`pre_init` to a marker-only row.
- **tonic matches only the qualified spelling.** Root service impl methods of a
  `#[tonic::async_trait]` or bare `#[async_trait] impl Greeter for S` (qdrant:
  98 gRPC findings).
- **Rust functions in attribute arguments.** Record bare paths in attribute
  arguments (`value_parser = f`, `default_value_t = f()`) as name mentions or
  value refs; cgg's own `cli::parse_externals` reads dead at `high`.
- **rocket misses `#[launch]`, fairings and guards.** Add `launch`, a node-false
  `Fairing` base row (`on_ignite`, `on_request`, …) and
  `FromRequest`/`FromData`/`FromParam`/`FromSegments`/`FromFormField` methods.
- **ffi-export misses module and NIF markers.** Add `pymodule`/`pymodule_init`,
  rustler `nif` (supavisor), neon `export`/`main`, mlua `lua_module`,
  `proc_macro*`, and a `ctor`/`dtor` marker row.
- **Rule rows (Rust).** cloudflare-workers Router verbs and `DurableObject`
  hooks, actix-actor hooks, std traits (`IMPLICIT_RUST_TRAITS`), axum
  fallback/middleware registrars, actix-web `configure`/`from_fn`.
- **Rust test harness shapes.** Add test-strategy `#[proptest]` to cargo-test,
  make rstest `#[fixture]` a test root rather than a production root, add
  iai-callgrind `#[library_benchmark]` to cargo-bench.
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
- **clap `default_value_t = f()`.** With the clap `value_parser = f` item, read
  calls in clap field attributes as well as paths.
- **sea-orm, loco-rs, apalis, kameo, ractor.** Add sea-orm hooks/migrations
  (svix), loco-rs `BackgroundWorker`/`Task`/`Hooks`/`Initializer`
  (connect-killer), apalis `build_fn` (stump), kameo/ractor actor hooks.
- **linkme, inventory, nih-plug, Zed extensions, cucumber-rs.** Add rows
  (superposition for Zed).
- **P3 Rust rows.** relm4, ggez, extism-pdk, googletest, spin, matrix-sdk,
  socketioxide, `proptest!`/`fuzz_target!` bodies.
- **AutoAgents, langchain-rust, ollama-rs, swarms-rs, turbomcp.** Add rows.

### Ruby

- **Gemfile evidence.** Treat Gemfile `gem "x"` and `.gemspec` `add_dependency`
  as detect hits outside the import table (fixes grape/barong, sidekiq, padrino,
  puma, rake).
- **Detect-only Ruby rules a row can enumerate.** hanami `Hanami::Action`
  (terminus 130), rake `task`/`multitask`, rspec `it`/`let`/hooks (rank vs
  minitest), roda `r.get`/`hash_branch`, padrino blocks.
- **Rule rows (Ruby).** minitest declarative blocks and `SystemTestCase`,
  sinatra `before`/`after`/`not_found`/`error`, a padrino row, `helper_method`,
  an `actionmailer` row; block forms need DSL block callables.
- **APPS claims (Ruby).** Move grape to barong once Gemfile detection lands;
  drop terminus's rails claim after the Hanami fix; find a Ruby gcp-functions
  app and claims for rspec, rake, puma, rack.
- **Queue consumers and schedulers (Ruby).** Shoryuken/SuckerPunch/Faktory
  `perform`, Hutch/Racecar `process`, Que `run`, Resque `self.perform`, Karafka
  `consume`, Sneakers `work`, rufus/clockwork `every` (huginn).
- **Ruby file names.** Add Fastfile, Dangerfile, Podfile, Vagrantfile, Capfile,
  Guardfile, Thorfile, `.thor`, `.jbuilder` to the plugin table (patch), then a
  fastlane `lane` rule.
- **fast-mcp, ai-agents, ActiveAgent, langchainrb.** Add rows for `Tool#call`,
  `Resource#content`, `perform` and `define_function :m`.
- **`class << self` loses bases.** Methods inside `class << self` should inherit
  the enclosing class's bases (mcp-ruby tools).
- **gRPC Ruby and gruf.** Row over generated `X::Service` subclasses once
  qualified bases work (ubicloud csi: 42 entries).
- **Cucumber Ruby, dry-cli, Sequel.** `Given`/`When`/`Then`/`Before` in
  `features/step_definitions/`, `Dry::CLI::Command#call`, `Sequel::Model` hooks
  (ubicloud).
- **P3 Ruby rows.** Liquid tags, maintenance_tasks, Avo, RuboCop cops,
  discordrb, Lita, Gosu, AASM, GLI.
- **Raix.** Add a node-only row.

### PHP

- **PHP copies narrow by distance only.** `qn_copies_near` (0.17.1) reads
  packages before distance, but not PHP namespaces, so copies are settled
  by directory distance; read the namespace as the package.
- **Registrar arguments (PHP).** Emit the class for `X::class` arguments
  (Laravel `Route::get/resource`, Slim), add `__invoke` to `laravel.methods`; in
  keyed arrays read only `=>` values (`'callback' => 'f'`, `'uses' => …`).
- **PHP magic methods are never roots.** Add a root list (`__construct`,
  `__destruct`, `__toString`, `__call`, `__get`, …).
- **PHP `call_user_func`.** Add `("call_user_func", 0)` and
  `("call_user_func_array", 0)` to `PHP_CALLABLE_ARG_FUNCS`.
- **PHP/Ruby/C# tool registrations.** Route a PHP tool by the name set earlier
  in a chain (Prism `Tool::as('w')->…->using(fn)`); enter mcp-ruby `class <<
  self` methods; enter C# `Create(_svc.M)`, `MapGrpcService<T>()`.
- **Rule rows (PHP).** symfony, laravel queued-job/resource/model/factory,
  wordpress admin/settings/block/widget (handler string not the route), Bref,
  gcp `FunctionsFramework::typed`, phpunit vendor bases (humhub, open_social).
- **Drupal files are skipped (minor).** Read `.module`, `.install`, `.theme`,
  `.profile`, `.engine` and `<?php` `.inc` files as PHP so procedural Drupal
  hooks enter the graph.
- **Detect-only PHP rules a row can enumerate.** drupal `#[Hook]` and
  form/block/queue bases, yii `action*`/`run`, slim verbs with `'C:m'` decode,
  cakephp bases, magento `execute`, swoole `on`/`tick`/`after`.
- **APPS claims (PHP).** Find real apps for `symfony-messenger`, `codeigniter`,
  `magento`, Bref, Functions Framework; claim `laravel-events` on monica; drop
  the `~wordpress`/`~cakephp`/`~phpunit` false-detection claims.
- **Docblock annotations.** Record docblock `@Tag(...)` above a method as
  attributes so rows match `@Route`, `@ORM\PrePersist`, `@test`, `@Given`.
- **Neuron AI.** Add a `NeuronAI` row, and confirm `mcp-php`
  `withTool([C::class, 'm'])` mints an edge, not only a node.
- **laminas-mvc/mezzio, typo3 extbase, ratchet, drush.** Add the four rows.
- **Temporal PHP.** Queue row for `WorkflowMethod`, `SignalMethod`,
  `QueryMethod`, `UpdateMethod`, `ActivityMethod` (needs class attributes).
- **codeception, behat.** Class-name suffix matcher for `*Cest` (humhub) and
  behat `#[Given]`/`#[When]`/`#[Then]`/`#[BeforeScenario]`.
- **P3 PHP rows.** phpbench, joomla, php-amqplib/enqueue, spiral, phalcon,
  prestashop, moodle, mediawiki, lighthouse, phpstan/psalm rules.
- **LLPhant.** Add a matcher for `new FunctionInfo('m', $obj)`.
- **Trait methods of tool classes.** Root trait methods a tool class uses when
  the using class matches a base-type rule (relaticle).

### Scala

- **No local typing**: a call through a local or `object` `val` of a
  library class fans out by name.
- **`heads::scala_import_bindings` drops backquoted paths.** An import with a
  backquoted segment (``a.`type`.{B}``) binds nothing in the resolver, though
  the externals pass reads it since 0.17.1.
- **Effect-app `run` is unrooted.** Add cli rows for cats-effect
  `IOApp`/`IOApp.Simple`/`ResourceApp` and ZIO `ZIOAppDefault`/`ZIOApp` (`run`),
  and feral `IOLambda` in `aws-lambda` (watchlistarr: 98 to 43 candidates).
- **Imports are not split.** `scala.rs::record_import` pushes one record for the
  whole text: emit one `ImportRecord` per selector (`a.{B, C}`, `import a.B,
  c.D`, renames `{mvc => m}`) and strip `_root_.`.
- **Detect-only Scala rules a row can enumerate.** akka classic actor bases and
  hooks, play-mvc controllers/filters/modules (record Scala visibility), specs2
  `def is`, ScalaTest fixtures, Spark listeners `on*`.
- **Scala companion `apply`.** With a companion object declaring `apply`,
  `Square(3.0)` should bind `Square.apply` (with or instead of the
  constructors).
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

### Swift

- **Globals used from another file are by-name**, as Kotlin top-level
  `val`s are (JS/TS, Go and Python module instances are typed since
  0.19.0).
- **Swift call-result locals.** `let x = mk()` (or `Engine.shared()`) leaves
  `x` untyped; annotated and constructed locals are typed since 0.17.1. Type
  it from the callee's declared return type.
- **UIKit, AppKit and WatchKit hooks.** Scene/view-controller hooks
  (`scene(_:willConnectTo:)`, `viewIsAppearing`, `prepare(for:sender:)`),
  WatchKit `awake`, delegate names (`windowWillClose`) in base-typed rows.
- **Swift attributes are not captured.** Record them, then add `swift-testing`
  (`Test`, `Suite`), `@IBAction`/`@IBSegueAction`, `@main` and `@_cdecl` rows.
- **`vapor` route verbs.** Accept `get`/`post`/… only with a `use:` argument or
  trailing closure, never on a capitalised receiver (Feather: 298 calls, 275
  dead handlers; cache `put(app:…)` false entries).
- **`aws-lambda` misses Swift runtime 2.x.** Add bare `LambdaRuntime` (trailing
  closure or `body:`); move `handle` to a base-typed row (`LambdaHandler`,
  `StreamingLambdaHandler`…) once extension conformances count.
- **`xctest` and Quick.** Add `invokeTest` and `record(_:)` to Swift and ObjC
  xctest, and a `quick` row (`QuickSpec`, `AsyncSpec`; `spec`).
- **`combine` and `swiftui` hook rows.** Combine `receive`/`request`/`cancel`
  (node false); SwiftUI representables, `ViewModifier`, `ButtonStyle`, `Layout`…
  (CodeEdit ~70); `var body` needs bases in `property_reads.rs`.
- **Stdlib protocol witnesses are dead.** Add a Swift stdlib-witness row (`==`,
  `hash(into:)`, `encode(to:)`; CodeEdit 17/12/12) with a detect gate that works
  without an import.
- **gRPC Swift servers.** Rows for v2 `registerMethods` and v1 `*AsyncProvider`
  (base patterns).
- **swift-openapi-generator, service-lifecycle, Hummingbird.** After extension
  bases: `APIProtocol` handlers (not generated `Client`), `Service.run`,
  `RouterMiddleware.handle`, `ResponseGenerator.response`.
- **SwiftMCP, Swarm.** Capture Swift attributes and macros (swift.rs records
  only `override`/`abstract`/`synthetic`), then add SwiftMCP and Swarm rows.
- **APPS claims.** Add a Swift Lambda app; claim `~swiftui` on
  app-codeedit-combine; move UIKit claims off swift-alamofire (a library) and
  rust-bat.
- **SpriteKit/GameplayKit/SceneKit.** Lifecycle row (`didMove`, `update`,
  `didBegin`, `GKState.didEnter`) with an ObjC twin.
- **Composable Architecture.** Row for legacy `: Reducer` with `reduce(into:)`;
  the `@Reducer` macro conformance and `var body` need more.
- **P3 Swift rows.** GRDB record hooks, SwiftPM plugins and macro plugins.
- **MCP Swift SDK.** Add an entries-only row (iMCP).

### Objective-C

- **UIKit and Cocoa delegate rows.** Add the UIScene set, view-controller hooks
  and delegate keywords, requiring a `:` for short keywords (prototype: Monal
  1,123 to 986, Hammerspoon 3,759 to 3,532).
- **No class bases or adopted protocols.** Record `@interface X : Base <P>`
  (implementations, class extensions, headers), then base-gate `xctest`
  (`XCTestCase`) and `cocoa-delegate`.
- **ObjC function-defining macros.** `c_macro` recording and expansion run for C
  and C++ only (`lib.rs` ~881); extend to ObjC so a file-scope `MKFN(one)`
  neither breaks the parse nor loses the function.
- **ObjC `RCT_EXPORT_METHOD` bodies.** Calls inside an `RCT_EXPORT_METHOD(…) { …
  }` body are not recorded and the file parses with an error; rewrite the macro
  head in `parse_source` so the body parses as a method.
- **ObjC methods after `RCT_EXPORT_MODULE();` are lost.** Every method
  declared after the macro line is missing from the callables.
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

### C++

- **Unqualified lookup in a member body.** When a candidate is a member
  of the caller's class or its in-tree bases (`c_member_in_scope`),
  narrow to those before the fan-out cap, as C++ name lookup does. It
  would recover zrythm's `wait()` (6 candidates once
  `Condition::wait(int us=0)` accepts 0 arguments) and pdns `getLogger`
  (7 sites), refused at the cap in 0.19.0.
- **Typed lookups fall back to by-name `guessed-type` for external
  types**, function locals and module instances alike.
- **`internal::` namespace functions** are not checked for visibility.
- **No `ClassDecl` for C++**, so a methodless intermediate class, or a
  macro class head (`class API Base : …`), breaks a base chain; the
  0.19.0 `out-of-scope` demotion is then conservative.
- **Macro-made free-function callers** (`TEST_F` bodies) are not judged
  for member scope.
- **libcxx → libcxxabi `std::terminate` lost.** Component scoping (0.17.1)
  refuses the by-name binding between the two separately licensed libraries
  (0.17.1 A/B); decide whether to recognise the pair or accept the loss.
- **`GENERATED_BODY()` recorded as an attribute.** `AMy::Fire` carries
  `GENERATED_BODY()` as an attribute; only `UFUNCTION`/`UPROPERTY` should.
- **gtest and gMock gaps.** `GTEST_TEST`/`GTEST_TEST_F`, `testing::Environment`
  and `TestEventListener` rows, `: public Test` after `using ::testing::Test`,
  `ACTION*`/`MOCK_*` macros (node false), a block callable for `MATCHER`.
- **C++ namespace macros.** Recognise macros that open or close a namespace
  (`*_NAMESPACE_BEGIN/END`), so nlohmann json.hpp's 337 qualified names stop
  carrying `(anonymous)::`.
- **Catch2 `TEMPLATE_TEST_CASE`.** Make `TEMPLATE_TEST_CASE` and
  `TEMPLATE_PRODUCT_TEST_CASE` bodies callables, as doctest's forms already are.
- **C++ field chains.** Typed field receivers through chains (`a.b.c()`) have no
  support or test (`field_receivers.rs` covers one level).
- **`T x;` makes no constructor edge.** Emit a typed constructor call for
  class-typed `T x;` and `T x(args);` (cmake-kitware `Source/QtDialog`).
- **Catch2 and doctest cases do not enter.** Give `cpp-test-macros` methods
  matching the `*_at_<line>` callables, and read Catch2 `TEMPLATE_TEST_CASE`.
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

### C

- **Include-copy edge cases.** `c_body_elsewhere` is checked per
  language, not per C family; bodies beside the caller can make a bodiless
  sibling prototype `high` (the memcpy/malloc pattern); `unify_declarations`
  can merge a caller's libc-style prototype into a far, text-identical
  body.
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
- **C `wmain` / `wWinMain` roots.** `WinMain`/`DllMain` are roots; add `wmain`
  and `wWinMain` to the C/C++ `LANG_ENTRY` roots in `deadcode/roots.rs` (an
  `erl.c` chain hangs off a `wmain`).
- **C/C++ type names read as function values.** 29 `medium` corpus edges remain;
  find which shapes escape `value_refs::prune` (`C_TYPE_NAMES`,
  `FileFacts::type_names`) and drop them.
- **C file-scope initializers naming another file's function.** `static ops_t
  ops = { .f = other_file_fn };` should credit the function in the other file,
  so it is not reported dead.
- **Criterion and Unity cases do not enter.** Add a C `criterion` test row
  matching the `Test(…)` attribute and a `unity` row (`RUN_TEST`,
  `RUN_TEST_CASE`, `setUp`, `tearDown`) for cases without a `test_` prefix.
- **No Linux `EXPORT_SYMBOL` rule.** Node-false `public` row detecting
  `linux/module.h`/`linux/export.h` with registrars `EXPORT_SYMBOL`, `_GPL`,
  `_NS`, `_NS_GPL`.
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
- **C macros redefined after `#undef`.** Bind the definition in effect at the
  call site by byte order instead of `ambiguous-in-file`; nothing in
  `c_macro.rs`, `preproc.rs` or the resolver reads `#undef`.
- **APPS claims.** Claim `~c-runtime` on c-jq and c-redis; add a real CUDA app
  once `.cu`/`.cuh` are read.
- **P3 C rows.** `DriverEntry`, SDL3 app callbacks, `GST_PLUGIN_DEFINE`,
  `NAPI_MODULE`, LVGL, Mongoose, libevent, libuv.

### Elixir

- **Elixir `use MyAppWeb, :live_view`.** Expand through `MyAppWeb.live_view/0`'s
  quoted `use`/`import`s for ordinary modules (only templates do, `eex.rs`
  `settle_views`), so Phoenix rows match by evidence, not by name tree-wide.
- **`resources`, `forward` and `to:` are not expanded.** Expand `resources "/c",
  Ctrl` to the seven REST actions (`only:`/`except:`), `forward`/`to: Mod` to
  plug `init` plus `call`; Rails `resources :users` is the Ruby twin.
- **Missing callbacks.** Add `render/1`, LiveComponent
  `update/2`/`update_many/1`, `on_mount/4`, Socket `id/1` (with arity), and read
  `plug :name` as a value ref to the module's own `name/2`.
- **`use M` never credits `M.__using__/1`.** Emit a call to `M.__using__` for
  `use M`, plus `M.atom/0` for `use M, :atom` (Plausible: 25 dead
  `__using__`/`router/0`/`controller/0`/`live_view/0`).
- **Phoenix routes to non-unique actions get no entry.** After the argument fix,
  set `string_targets` on `phoenix` so `PostController::index` pairs bind
  non-unique actions.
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

### Erlang

- **Scope OTP callbacks by `-behaviour`.** Stamp defs with the module's
  `-behaviour` atoms (and `gen_server:start_link(…, ?MODULE, …)`) as
  `base_types`, so OTP rules enumerate `init`, `terminate`, `handle_event`….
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

- **Jenkins shared-library steps.** Root `vars/<name>.groovy` `def call(…)`
  behind a path gate (so `template/` `call` stays out); app-saplib-jenkins has
  179 dead `call` findings.
- **Groovy imports and constructions.** Honour `import a.B as C`, read `import
  a.b.*` as a package import, add Groovy to the `heads.rs` external refusal;
  `new X()` with no declared constructor leaves no unresolved record.
- **Spock features with identifier names are missed.** Mark a method with a
  top-level `given:`/`when:`/`then:`/`expect:`/`where:` block as a feature in
  groovy.rs and add the mark to `spock` (groovy-gradle: 60).
- **`grails` detection and rows.** Add prefixes and `detect_paths =
  ["grails-app/"]`, a node-false GORM hooks row (`beforeInsert`,
  `afterUpdate`…), gated controller actions and `*Interceptor` `before`/`after`.
- **`Jenkinsfile` is not read as Groovy.** Measure the dekobon grammar's parse
  rate on Jenkinsfiles, then add the file name.
- **Nextflow `.nf`.** New parse mechanism for `process`/`workflow` blocks and
  `include { A } from './m'` (nf-core/rnaseq: 10 of 928 files analyzed).
- **Spock `ProviderSpec` fixtures.** Root the fixtures of `ProviderSpec`-derived
  specs (20 `medium` findings), or prove with a fixture that 0.14.0's
  `BaseTypeIndex` base-chain walk already does.
- **Groovy `gradle-task` prints a false gap.** Fold the annotation list into one
  `gradle-task` list for Java, Kotlin and Groovy, and update the claims.
- **APPS claims.** Add a pipeline repo that consumes a shared library, and check
  that the gradle claimants exercise the Groovy rows rather than Java/Kotlin
  ones.
- **Geb specs.** Reach `setup`/`cleanup` of `GebReportingSpec`/`GebSpec`
  subclasses (openboxes 5).
- **P3 Groovy rows.** AST transformation `visit`, Ratpack `Handler.handle`,
  Spock `IGlobalExtension`/`IAnnotationDrivenExtension`.

### Dart

- **Constructions are untyped and there is no external-head refusal**, so
  a call through a local or module-level instance of a library class fans
  out by name.
- **Dart facade narrowing drops mixin delegatees.** Exempt a delegatee that is a
  mixin member from facade/delegatee narrowing for untyped receivers
  (dart-flutter loses 398 edges).
- **`flutter` and `flame` enumerate nothing.** Base-typed node-false rows
  (`State`, `StatelessWidget`, `CustomPainter` lifecycles incl. `activate`;
  Flame `load`/`onHotReload`), a `bonfire` row; immich: 683.
- **`toJson()` for `dart:convert`.** A `signature_methods_for` row for
  parameterless `toJson()`, called by `jsonEncode` (SkyBridge 253, pub-dev 100,
  lichess 21 findings).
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
- **Jaspr, bloc, go_router, shelf_router.** Jaspr components (site-www),
  bloc/hydrated_bloc overrides, `GoRouteData` `build`/`redirect`/`onExit`,
  shelf_router `@Route.get` after annotation capture (pub-dev: 69).
- **mcp_dart (dart_agent_core, dartantic).** Add Dart registrar capture, then a
  `registerTool('name', callback: …)` row.
- **APPS claims (Dart).** Claim `~flutter`/`~flutter-test` on app-immich-nestjs
  and find a non-bonfire Flame claimant.
- **Niche Dart rows.** Hive `TypeAdapter`, auto_route guards, flutter_modular,
  stacked, benchmark_harness, mason hooks, relic/alfred routers.
- **langchain_dart.** Add a `package:langchain` `invokeInternal` base row.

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
- **`fsharp-entrypoint` and expecto.** Add `attributes = ["EntryPoint"]` and
  narrow detect (FsAutoComplete `Program.fs` `entry` still dead); root
  attributed expecto value bindings (`Tests`, `FTests`, `PTests`).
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
- **Instance methods carry no class.** Record `instance C T where`'s class on
  its methods; give yesod `base_types` (`approot`/`makeLogger`,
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

- **`-main`, `:gen-class`, `with-let`.** Root `-main` and the `-name` defns of a
  `:gen-class` namespace; add `with-let` to `CLOJURE_BINDING_FORMS` (Reagent,
  rems `rems.app/page`).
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

- **`Mod.f` into a workspace module never resolves.** Map a capitalised head
  (`Util.helper`, `Handler.x`, `Router.router ()`) to `m.ml`/`m.mli` as `open`
  does (ocaml.org: 84 `Handler.<x>` in `router.ml` dead).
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

### Perl

- **Subs after a `package P { … }` block get the wrong name.** The plugin
  never pops the block's package, so a later `sub f` is `P::f` instead of the
  outer package's (scoped imports already read the block correctly).
- **Parse errors swallow routes.** Blank `-flag` import words and anonymous-sub
  signatures in `parse_source`; rescan route lines on parse error (perlmaven 6
  of 23 routes; Ravada fails 78 of 237 files).
- **Perl definitions carry no `base_types`.** Stamp subs with their package's
  `@ISA`/`parent`/`base` bases so base rows fire (Plack::Middleware `call`,
  Mojolicious::Plugin `register`, Catalyst `begin`/`end`).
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
- **Perl `Pkg::f()` external sites.** `POSIX::floor` records an extra `POSIX`
  external site; record one.
- **APPS claims (Perl).** `~plack,~test-more` on app-metacpan-catalyst,
  `~test-more` on app-ravada-mojolicious, `~plack` on app-perlmaven-dancer2.
- **TheSchwartz, Gearman, Dist::Zilla roles, CGI::Application.** Rows, plus a
  hash-of-handlers registrar mode for `run_modes` (would also serve POE and
  Irssi).
- **CPAN `MCP` (mojo-mcp).** Add a row with registrar slot `tool:code` and the
  route from `name`.

### R

- **R package files never bind each other.** Drop the import gate for R, or
  scope bare calls to the DESCRIPTION root, so `R/*.R` files of one package bind
  (`app_server` → `mod_table_server`).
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

- **Julia `include("x.jl")`.** Follow it so included files keep the module
  prefix (selected, aliased and relative imports are recorded since 0.17.1).
- **Julia `Foo.f()` qualified calls are unresolved.** Bind a module-qualified
  call to the function of that module (in the file, or through `using`/
  `import`); today it never binds.
- **Julia `export` lists are not tracked.** `using M` brings every name M
  declares into scope; read `export` so only exported names come in.
- **Julia `import Foo` still reaches the by-name fallback.** `import M` binds
  only `M`, but a bare call after it still binds by name at `medium` through
  step 1d; refuse it when the name is not imported.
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

### PowerShell

- **Scope-qualified function names.** Strip
  `script:`/`global:`/`local:`/`private:` from simple names so `Get-X` binds
  `function script:Get-X` (chocolatey-packages 746, CIPP-API 82, winutil 62).
- **Module exports.** Root `Export-ModuleMember -Function 'X'` and `.psd1`
  `FunctionsToExport` names (importexcel 63 of 71 exports dead; dbatools 694
  of 737).
- **PowerShell dot-source paths and native commands.** Normalise `\` to `/` and
  strip `.\` in dot-source paths; give a native command in `--externals` a
  non-empty symbol (not `git::`).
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
- **PSAI / PSMCP.** Strip `Global:`/`script:` scope prefixes from function names
  and read `Register-Tool F` as a string target.

### Zig

- **Zig builtin arguments dropped.** Walk builtin arguments
  (`@intCast(compute())` records `compute`) and read `@export`'s first argument
  as a value ref (ghostty: 207 sites).
- **`build.zig` `build` dead in every Zig repo.** Root `build` in `build.zig`
  only (path-gated or `build(Build)` signature) without entering `Builder.build`
  in `src/pool.zig` (zls, libxev).
- **Zig container methods carry no owner.** Qualify container members by
  container path (`Point.format`) and use `InherentMethod`.
- **std-invoked hooks dead.** After the owner fix, a node-false `zig-std-hooks`
  row (`format`, `jsonStringify`, `jsonParse`, `jsonParseFromValue`) limited to
  container members (zls, ghostty).
- **Alternative entry points.** Root Zig `wWinMain`, `WinMain`, `EfiMain` and a
  legacy root-file `pub fn panic`.
- **Every Zig rule detects on `std`.** Detect `zig-build` by `build.zig`,
  `zig-export` by recorded `export` visibility, `zig-test` by a test declaration
  or `_test.zig` (zls lists all four as seen).
- **APPS claims (Zig).** Claim `~zig-export` on app-ghostty-zig (119 `export
  fn`, 207 `@export(`).
- **jetzig.** Path-gated or signature-form row for views `index`/`get`/`post`…
  under `src/app/views`; needs a real app.
- **Niche Zig rows.** ziggy-pydust (needs visibility), mach systems (enum
  literals), zap (archived 2026), zigler `~Z` sigils.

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

- **`fallback()` and `receive()` are not callables.** Record them (and 0.4
  unnamed `function () payable`) as external `C.fallback`/`C.receive` (Safe
  has 8).
- **Modifier invocations are not calls.** Record each `modifier_invocation` on a
  function as a bare call (morpho-blue `Morpho.onlyOwner`).
- **Constructors and pre-0.5 visibility.** Root `constructor` (node false), read
  pre-0.4.22 contract-named functions as constructors, and treat empty
  visibility as public before 0.5.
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

### Bash

- **Calls inside `$(...)` in arguments and declarations.** Walk argument and
  value children for command substitutions only, so `echo "$(f)"`, `local
  x=$(f)`, `export P="$(f)"` record `f` (go-fzf `__fzf_select__`).
- **`trap`, `complete -F` and `bind -x` handlers are never roots.** Record their
  handler word (and zsh `compdef`) and add a node-false `bash-builtins` rule (64
  `trap fn SIG` lines in 34 corpus repos).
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

### CMake

- **Command names are case-insensitive.** Fold CMake command names (add `cmake`
  to `CASE_INSENSITIVE_LANGS`, and in root matching) so `my_helper()` binds
  `function(My_Helper)`.
- **CMake top-level calls into `include()`d files.** Bind a top-level call to a
  function defined in an `include()`d file, so it is not reported dead.
- **Callbacks named as arguments.** In `plugins/cmake.rs` read
  `cmake_language(CALL f)` (after `DEFER` options) as a call of `f`; record
  `variable_watch(V f)` / `SET_DEPENDENCY_PROVIDER f` as values or roots.
- **`find_package` file conventions.** Try `FindFoo.cmake`, `FooConfig.cmake`
  and `foo-config.cmake` for `find_package(Foo)`.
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

- **Curried applications are recorded twice.** Record a call only at the
  outermost `apply_expression` and take the `import` target from the innermost
  (`import ./h.nix { inherit pkgs; }` counts twice).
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

- **No value references or registrar captures.** Call
  `registrar::capture`/`capture_value_refs` from `StarlarkWalker::record_call`
  so `rule(implementation = _impl)` credits `_impl` (kythe: 36 of 87 findings).
- **`bazel` can enumerate once capture lands.** Registrars `rule`, `aspect`,
  `repository_rule`, `module_extension`, `macro`, `provider`…; a test rule for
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

- **PROGRAM units are never roots or entries.** Tag `program` nodes with a
  keyword marker kept out of attribute counting; let `fortran-program` enumerate
  it (app-fpm-fortran: 47 PROGRAM units dead).
- **FINAL, type-bound procedures, procedure values.** Root FINAL targets, credit
  `procedure :: area => circle_area`, record `x%m()` with a receiver, and
  argument identifiers and `p => square` as value refs.
- **`--externals` reads `bind(c)` exports as C-ABI imports.** Only interface
  bodies are foreign; read `language_binding` from the tree, not the line scan,
  so in-tree `bind(c)` procedures stop being `<c-abi>` sites.
- **test-drive.** A test rule (detect `testdrive`, `mctc_env_testing`;
  registrars `new_unittest`, `new_testsuite`) once procedure values are recorded
  (app-fpm-fortran: 314 lines); pFUnit `.pf` is minor.
- **Module prefix leaks past `end module`.** Reset the module scope at `end
  module`, so `program main_prog` after a module is not `shapes::main_prog`.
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

- **No VHDL calls, instantiations or processes.** Record procedure calls,
  component instantiations, a callable per process, `name(args)` only for known
  functions; add `vhdl` to `CASE_INSENSITIVE_LANGS`; Verilog too.
- **Roots once processes exist.** Root processes via a node-false
  `vhdl-toplevel` row; extract configurations and `attribute foreign`; root the
  top entity with an entity -> architecture edge; Verilog `always`.
- **OSVVM.** A test row plus `configuration_declaration` extraction so TestCtrl
  architectures bound by `use entity work.TestCtrl(arch)` are entered; avoid a
  tree-wide `attributes ["architecture"]` row.
- **UVVM.** Test row detecting `uvvm_util` and `uvvm_vvc_framework` with the
  OSVVM harness patterns.
- **FuseSoC and VUnit.** Read FuseSoC `.core` `toplevel:` (after instantiation
  edges) and root VUnit `run.py` `pre_config`/`post_check` callbacks.

### Apex

Found writing `dev_docs/languages/apex.md` (2026-12-04).

- **Apex interface dispatch and visibility.** Interface calls never reach
  implementations (not even with `--dynamic-dispatch`), so an implementing
  `Svc.work` is reported dead; `global` members read as `internal`.
- **Apex resolution.** Calls are case-sensitive (`Util.FMT()` misses
  `Util.fmt`; Apex is case-insensitive); overloads of one argument count bind
  together at `medium` and `new C(…)` from another class is unresolved
  (`candidates-in-other-files`); a bare call to an inherited member stays
  unresolved; `this.field` and call-result receivers fan out; no locals
  table.
- **Apex extraction and roots.** Property getters are not callables (a call
  inside one becomes a top-level root); `testMethod` is not a test marker; no
  stdlib table or reflection screen.
- **Aura helper binds an LWC method.** `helper.load()` in an Aura controller
  binds the LWC `List.load` at `medium`.

### SQL

- **SQL cross-file and overload binding.** A bare call to another file's
  procedure never binds, even with one candidate (`candidates-in-other-files`);
  `other.Shared` binds `one.Shared` and `two.Shared` (schema not checked); a
  call to an overloaded function is dropped with no edge or audit record.
- **SQL triggers.** `EXECUTE PROCEDURE|FUNCTION f()` in a trigger makes no edge
  and a spurious external named `PROCEDURE`/`FUNCTION`; triggers are not roots
  and SQL has no root rules, so most findings are `no-roots-found`.
- **SQL `CALL SYSPROC.ADMIN_CMD`.** Only the `f(…)` form sets `admin-command`
  (`sql.rs` ~537), though CLAUDE.md says the call does; add a tSQLt rule (test
  names with spaces are reported dead).
- **Shell callers of SQL.** Make `db2 -tvf f.sql`, `db2 "CALL p"`, `psql -f` and
  `sqlcmd -i` process externals (under `--externals`) or links pointing at the
  SQL file or procedure they run.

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
- **HDL top and testbench modules.** Root never-instantiated portless modules
  (`tb_top`) and read cocotb runner `toplevel=`/`hdl_toplevel=` to name the DUT
  (taxi: 135 of 293 dead Verilog names).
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
- **HTTP clients to Rails actions.** Rails routes carry no path, so HTTP clients
  cannot link to them; derive `rails` entry paths from `config/routes.rb`.
- **tRPC server-side callers.** `createCaller(…)`/`caller.a.b()` and RSC
  `api.a.b()` with no verb should link to procedures.
- **GraphQL gaps.** Add Saleor `perform_mutation`, graphql-ruby
  `resolver_method:`, and the genqlient, StrawberryShake, Rust graphql_client,
  Dart and Ruby graphql-client clients.
- **Queue gaps.** Add Java/Kotlin and TS Temporal, AWS SDK `sendMessage` →
  SQS-triggered Lambda, Spring Cloud Stream bindings, Faust, BullMQ job-name
  narrowing and RQ `@job` `.delay()`.
- **Phoenix channels make no corpus links.** Phoenix channels gave 0 links;
  investigate papercups and elixir-phoenix.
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

## Docs

- **Stale rule gap text.** Many `gap:` strings are false (pytest "no entry
  rules", rspec "cannot enumerate"); re-check ~65 ids against today's rows and
  re-verify README/dev_docs rules line numbers and matrix section 10.
- **Stale gap texts and headers.** Rewrite the `gap` of gradle-task, grails,
  flutter-test, shelf, expecto, fsharp-nunit, scotty, xctest, go-testing, the
  `go.rs` header and Rust `BLIND_SPOTS` in `deadcode/caps.rs`.
- **Stale `kotlin-runtime` gap text.** rules.rs ~l.16374 still says the Kotlin
  plugin records no value references; it does (WS26). Rewrite it.
- **Stale test-rule `gap` prose.** Rewrite or empty the gap strings of `xctest`
  (Swift, ObjC), `common-test`, `eunit`, `fsharp-nunit`, `go-testing` and
  `cpp-test-macros`; `xctest` still says cgg has no XCTest rules.
