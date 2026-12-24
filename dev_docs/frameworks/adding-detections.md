# Adding framework and client ↔ server detections

This guide is for contributors teaching cgg a new framework, a new client
library of a protocol cgg already links, or a new protocol. It covers
what to add, where it goes, how to keep it from matching the wrong thing
(most of the work), and how to prove it before a pull request.

If you only need coverage for your own project, you may not need a code
change at all: see [User rules without a release](#5-user-rules-without-a-release).

Read first:

- `skills/cgg-frameworks/SKILL.md`: the six entry shapes and how to
  write a rule, from a user's point of view.
- [`../architecture.md`](../architecture.md), section *6. Framework entries
  and channels*: the authoritative description of every matcher and guard
  named below.

## 1. Pick the mechanism

Start from what the framework *does*, not what it is called.

| The framework… | Mechanism | Lives in |
| --- | --- | --- |
| calls your code (route, job, hook, test case, CLI command) | entry rule (`RuleSpec`) | `SPECS` in `crates/cgg-core/src/frameworks/rules.rs` |
| calls your code, but cgg cannot enumerate it yet | gap-only `RuleSpec` (no matchers, a `gap` sentence) | same |
| has a client that reaches a server entry by a key (tool name, event, procedure) | `CHANNEL_SERVERS` + `CHANNEL_CLIENTS` row | `rules.rs` |
| is a message queue (producer and consumer both in the tree) | `QUEUE_APIS` row | `rules.rs`, collector `cgg_lang::queues` |
| sends HTTP requests | `HTTP_CLIENTS` row (routes come from entry rules) | `rules.rs`, collector `cgg_lang::http` |
| keys a call by something no entry route carries (a module and method name, a channel name, a typed proxy) | bridge collector | `crates/cgg-lang/src/bridges/` |
| needs reading beyond one call (a document language, a router tree) | dedicated collector and linker | `cgg_lang::{grpc,trpc,graphql_ops}`, `cgg_resolve::frameworks::*` |

Prefer the first row that fits. A table row is a few lines and inherits
every guard below; a collector is code you must make precise yourself.

## 2. Entry rules (`RuleSpec`)

A `RuleSpec` says how to recognise that a file uses the framework
(`detect`, `detect_paths`, `detect_calls`) and which definitions it
calls (`attributes`, `registrars`, `base_types`, `methods`,
`string_targets`). `kind` is the trust boundary (`TrustKind`: network,
queue, schedule, cli, ffi, lifecycle, test, public, ui, tool); `node:
false` roots the handler for dead-code purposes without minting an
entry node; `gap` states what cgg cannot read and makes a matcher-less
rule legal.

How evidence is counted (`Detection::scan`):

- `detect` compares import paths segment by segment, ignoring case only
  in languages that do (`rules::IMPORTS_IGNORE_CASE`). A runtime scheme
  (`bun:test`) is no evidence for the package of that name; `npm:` and
  `jsr:` specifiers and module-CDN URLs (`https://esm.sh/hono@4`,
  `https://deno.land/x/oak@v12/mod.ts`) name theirs.
- A JS/TS member a framework calls by its place in an options object
  (`{ label, click() {} }`) is a row of `rules::OBJECT_MEMBERS`, not a
  registrar.
- `detect_calls` ignores a bare call of a function the file defines; a
  rule in `rules::detect_calls_bare_only` ignores receiver calls too
  (zod's `x.describe()` is no test).
- `detect_paths` with a literal file name also matches walked files that
  another language, or none, parses (`.mocharc.json`).
- The JavaScript and TypeScript rows of a test harness or a router share
  their evidence (`share_twin_evidence`); no other pair does.
- `rules::detect_hook` proves a rule by a hook the file defines, where
  no import has to be written (Sphinx's `setup(app)`).

```rust
RuleSpec {
    // One line on what the runtime does that cgg cannot see.
    id: "myfw",
    language: "python",
    kind: TrustKind::Network,
    detect: &["myfw"],               // import prefixes, segment-wise
    detect_paths: NONE,
    detect_calls: NONE,
    attributes: &["route"],          // @app.route("/x") → handler
    registrars: NONE,
    base_types: NONE,
    methods: NONE,
    string_targets: false,
    node: true,
    gap: "",
    observer_types: NONE,
    handler_on_enclosing_owner: false,
},
```

One `RuleSpec` per `(id, language)`: the same id in several languages
is how one framework spans languages (`spring-di` has a Java and a
Kotlin row); the same pair twice fails `ids_are_unique_per_language`.

Matcher semantics worth knowing before you write one:

- `attributes`, `registrars`, `methods` and `base_types` accept
  `prefix*`, `*suffix` and `prefix*suffix` patterns
  (`name_pattern_matches`; the prefix needs a word boundary, so `get*R`
  takes `getHomeR`, never `getterR`). Base types also take the
  nested form `$.$Suffix` (`Greeter.GreeterBase`).
- Exact method names match case-insensitively unless the rule is in
  `rules::methods_case_sensitive` (Go, gtest, the Python name-convention
  rules, …). Add yours there when the language is case-sensitive and
  the names are common words.
- A method written `owner.name` matches only on that owner
  (`owner_qualified_matches`: LÖVE's `love.update`, not
  `Player:update`).
- Further per-rule switches live beside `SPECS` as small functions
  matched on `(id, language)`: `method_paths_for`, `path_route_dir`,
  `public_members_are_entries`, `parameter_types_for`,
  `member_sources_for`, `signature_methods_for`,
  `container_attributes_for`, `markup_kinds_for` and the guards in
  section 7. Read the doc comment on each before adding a new one.

## 3. Client ↔ server protocols

The linker (`cgg_resolve::frameworks::channels::edges`) joins a client
call to the server entry serving the same **protocol and key**, whatever
library or language either side uses. A TypeScript MCP client and a
Python FastMCP server meet because both say `mcp`, `tool`, `"search"`.

### Server side: `CHANNEL_SERVERS`

The server's handlers are already entries of some rule. A
`ChannelServer` row names those rules and says how an entry becomes a
key:

| Field | Use |
| --- | --- |
| `protocol` | the key space shared with clients (`mcp`, `socket.io`, `celery`) |
| `rules` | rule ids whose entries serve it |
| `verb_prefixes` | only markers starting with one of these count (Spring AI `@McpTool`, not `@Tool`) |
| `key_from_name` | an entry with no route is keyed by its handler's name (Tauri commands) |
| `space_by_import` | for protocols where both sides serve events: which side, by the entry file's imports |
| `name_key` | a second key from a name rather than a route (`NameKey`, below) |
| `key_match` | how client and server keys compare (`KeyMatch`, below) |

`channel_space(protocol, head)` maps a marker head (`mcp.tool`,
`ipcMain.handle`) to a sub-space (`tool`, `resource`, `main`). Add an
arm when your protocol has more than one.

`NameKey` (server keys that come from names):

| Variant | Key | Example |
| --- | --- | --- |
| `Function` | handler name | Celery `send_email.delay()` |
| `Owner` | declaring class, `::` suffix match | `Mailers::WelcomeJob.perform_later` |
| `OwnerMember` | class last segment and member | Godot `Paddle.Hit` |
| `BaseMember` | each declared base and member | GWT `GreetingService.greet` |
| `OwnerFunction` | `<owner>#<name>` | ActionCable `ChatChannel#speak` |
| `OwnerFirstString` | `<owner>#<first string parameter>` | Phoenix `handle_in("new_msg", …)` |
| `MarkerArg` | the names the marker passes | Django `@receiver(order_placed)` |
| `EventType` | the event type the handler takes | Spring `@EventListener`, MediatR |
| `FunctionAndOwner` | name, and `Owner.name` | Temporal `GreetingWorkflow.run` |

`KeyMatch` (how keys compare): `Exact` (resources also by `{…}`
template), `DottedSuffix` (`proj.tasks.add` reaches `tasks.add`),
`ScopeSuffix` (Ruby lexical scope), `Wildcard` (a `*` qualifier a side
could not read; exact matches win), `DestinationPrefix` (STOMP),
`SubjectWildcard` (NATS), `PathSuffix` (tRPC), `FieldName` (GraphQL),
`FilePath` (shader loads).
Pick the strictest one the protocol allows; each looser variant exists
because a real protocol needs it, and each adds collision surface
(section 7.5).

### Client side: `CHANNEL_CLIENTS`

```rust
ChannelClient {
    protocol: "mcp",
    language: "python",
    detect: &["mcp", "fastmcp"],          // import evidence, segment-wise
    calls: &[("call_tool", "tool")],      // (verb as written, key space)
    key: ChannelKeyArg::NameOrFirstString,
},
```

A verb may be receiver-qualified (`ipcRenderer.invoke`): it then
matches through any receiver path ending in it, and with empty `detect`
the file need only mention that receiver. `ChannelKeyArg` says where the
key is: `NameOrFirstString`, `FirstString`, `Receiver`, `Field(name)`,
`OwnerMember`, `Keyed(name)`, `ArgType`. The collector
(`cgg_lang::channels::collect`) records each site as a `channel-call`
view ref; it also follows a string constant the file declares once.

### Measured when each protocol landed (0.15.1)

Corpus links per protocol, with what was checked by hand. Use these as
the baseline when changing a protocol: a large move needs explaining.

| Protocol | Corpus links | Checked |
| --- | --- | --- |
| MCP | 88 in 11 apps | all; none dropped |
| HTTP | 8,313 in 85 repos | 39/40 sampled correct |
| Tauri | 87 (app-clashverge-tauri) | |
| tRPC | 219 (app-calcom-nextjs), 82 (app-zero-cfagents) | all |
| GraphQL | 2,211 (app-saleor-celery), 189 (app-chaskiq-graphql) | all textually; 10 by hand |
| Queues | 540 in 7 apps | 40/40 sampled correct |
| ActionCable, LiveView | 4, 202 | all; 25 LiveView sampled for module |
| React Native, Flutter | 53 (app-rn-expensify), 100 in 4 apps | |
| GWT RPC | 258 (app-kapua-camel) | |
| Node events | 151 in 11 apps | 30/30 (first run: 548 at ~70%) |
| Django signals, Spring events, EventBus | 88, 55, 156 | 20 sampled each, correct |
| MediatR | 55 | ~14/20 (sibling-project handlers, open generics) |

### Queues, HTTP, bridges

- **Queues** (`QUEUE_APIS`): both sides are read by the collector, so no
  entry is needed. Each `QueueCall` is a produce or consume verb with a
  `QueueKey` (keyword, positional, routing key, the queue object's
  constructor via `queue_ctors`, a function an argument names for
  Temporal and RQ, a struct field). Spaces and matching
  come from `queue_space` and `queue_key_match`.
- **HTTP** (`HTTP_CLIENTS`): a client call becomes `METHOD path` and
  reaches `network` entries whose route is `verb("path")`
  (`HTTP_ROUTE_VERBS`) joined to the class prefix. Add server routes as
  ordinary entry rules; add clients with `receivers` set as tightly as
  the library allows (`HTTP_SERVER_RECEIVERS` never count).
- **Bridges** (`crates/cgg-lang/src/bridges/`): one module per bridge
  with `applies(language, text, …)` and `collect(…)`, registered in
  `bridges::collect`. They read comment-masked text (`Source`), so
  offsets match the file. Emit `channel-call` refs for clients and
  `channel-bridge-serve` refs (`BRIDGE_SERVE_KIND`) for served keys:
  `protocol=`, `space=`, optional `target=`, and `framework=`/`kind=`
  when the serve should mint an entry (`channels::serve_entries`).

`applies` gates run on every file of the language, and so does any
collector they let through. Keep them to one cheap scan (a precompiled
regex or a single substring search), never one byte-window pass per
table row: 0.15.1's corpus slowdown is mostly this cost (`BACKLOG.md`).

## 4. Dedicated collectors

gRPC, tRPC and GraphQL needed whole-structure reading (stub variables,
router trees, operation documents). Before writing a new one, check
whether a `ChannelKeyArg` or bridge would do. If not, follow their
pattern: a `cgg_lang::<name>` collector writing view refs after
extraction, a `cgg_resolve::frameworks::<name>` linker or entry pass, a
`--no-entry-nodes`-aware call site in `analyze_in_pool`, and a test file
`crates/cgg/tests/channels_<name>.rs`.

## 5. User rules without a release

A `[[framework]]` block in `cgg-deadcode.toml` (README, *Adding a
framework cgg does not know*) runs through the same engine as a
`RuleSpec` for entry rules. Client ↔ server tables, queues, HTTP clients
and bridges have no TOML form: they need a code change.

Go rules match types too (`cgg-resolve/src/frameworks/go_types.rs`).
`base_types` reads what a method's receiver embeds, resolved to import
paths by `go_fields::GoTypes`: a plain name needs its package under a
`detect` prefix, a `*` pattern the rule's evidence in the file declaring
the embedded type. Only exported methods enter. An interface the framework
calls goes in `rules::INTERFACES` (`interfaces` in TOML) as
`"Update/0 Draw/1 Layout/2"`: a type whose method set covers it, promoted
methods included, enters those methods where its package carries the
rule's evidence. Prefer it to `methods`, which enters every method of one
name. A function handed over in a struct field (`cobra.Command{RunE: run}`,
`e.HTTPErrorHandler = f`) is named in `rules::HANDLER_FIELDS` (`fields` in
TOML) as `Command.RunE`; function literals and wrapped functions written
there are not entered.

A user rule is marked `FrameworkRule::user_authored` when `detect` is
handed it, and gets every registrar guard that holds whatever library it
names (`user_rule_refuses` in `cgg-resolve/src/frameworks/mod.rs`): a
JS/TS `network`/`queue` rule takes no `rules::NODE_CORE_EMITTER_EVENTS`
route (unless its `registrar_args` names it) and no registration through
a receiver typed from `rules::NODE_CORE_SERVER_MODULES` (unless a `detect`
prefix relates to it), and in a test file a registration counts only
where the file carries the rule's evidence. `ImportHeads::foreign`,
`rules::HOST_EVENT_RECEIVERS` and `rules::route_is_not_served` already
apply to every rule. The by-id tables (`router_receiver_tokens`,
`yields_in_files_importing`, `registrars_need_file_evidence`, …) describe
one framework's collisions and stay built-in only. `registrar_args`
(`registrar_args_admit`) filters registrations by their route string
with `name_pattern_matches` syntax; no built-in rule sets it.

## 6. Tests

Each mechanism has a test file; add yours to the matching one.

| Mechanism | Test file |
| --- | --- |
| entry rules | `crates/cgg/tests/frameworks*.rs`, `python_frameworks.rs`, `python_agent_frameworks.rs` |
| channels (MCP, IPC, Socket.IO, …) | `channels.rs` |
| events | `channels_events.rs` |
| queues | `channels_queues.rs` |
| HTTP | `channels_http.rs` |
| RPC bridges, Durable Functions, Lambda | `channels_rpc.rs`, `channels_bridges.rs`, `channels_mobile.rs` |
| realtime, STOMP, tRPC, GraphQL | `channels_realtime.rs`, `channels_stomp.rs`, `channels_trpc.rs`, `channels_graphql.rs` |
| GPU kernel launches, shader loads | `channels_gpu.rs`, `channels_shaders.rs` |
| detect prefixes | `detect_prefixes.rs` (`every_detect_prefix_can_actually_fire`) |

Every test writes files into a `TempDir`, runs the binary and asserts
on edges or entry names (see `run`/`linked` in `channels_rpc.rs`).
Write the fixture from the framework's **published documentation**, not
its repository. Every positive test needs a negative twin: the same
verb, attribute or key in a file the rule must not claim (section 7
lists what to try).

## 7. Collisions and namespaces

Most rule bugs are collisions: a verb, name or key that means something
else in someone else's code. cgg has a guard for each kind below; use
the existing one rather than writing a new check, and add a negative
test for every collision your rule is exposed to.

### 7.1 The framework's name collides with the project's

- **A project module named like the framework.** `detect` matches import
  prefixes segment-wise (`import_has_prefix`), and a Python import of a
  module the tree itself declares is not evidence
  (`WorkspaceVocab::declares_import`) unless the tree defines the rule's
  own markers there, which is the framework's own repository.
- **The framework's own repository.** Its tests and benchmarks import
  the package by relative path. Express, Koa, Fastify, hapi, restify,
  polka, Hono, Elysia and about twenty server rules in other languages
  need the rule's own evidence in test files
  (`rules::test_files_need_evidence`); `js-polka` lost its test-suite
  "routes" this way in 0.15.1, correctly.
- **Implicit imports.** A base type or annotation the language imports
  implicitly (`cgg_core::stdlib::IMPLICIT_IMPORTS`: `java.lang`,
  Kotlin's defaults, the Rust prelude, Python builtins, JS globals) is
  present in every file. Never use one alone as `detect` evidence.
- **Generated names.** A `detect` entry holding `*` matches one import
  segment by pattern (`*Grpc`, `*_pb2_grpc`): keep both sides of the `*`
  specific.

### 7.2 Two frameworks share a verb

`get`, `post`, `use`, `on`, `send` and `emit` belong to many libraries,
and to plain collections.

- **File evidence.** In `rules::FILE_SCOPED_EVIDENCE` languages a bare
  registrar or base type counts only in a file carrying the rule's own
  evidence; `rules::registrars_need_file_evidence` extends that to a
  rule's receiver-qualified registrars. In Ruby a module's file carries
  the evidence of the files mixing it in, and a subclass's its base's.
- **Receiver shape.** Outside its evidence an Express-style verb counts
  only through a router-like receiver name
  (`rules::router_receiver_tokens`), never under an option key
  (`rules::handlers_are_positional`). `rules::registrars_bare_only`
  makes a verb count only called bare (Ktor's `get("/x") { … }`).
- **Receiver-qualified verbs.** When a rule writes a verb only with its
  receiver (`app.activity`), the verb never matches through another
  receiver (`ExtractCtx::verb_needs_its_receiver`): normalizr's
  `schema.Entity(…)` is not a Durable Functions entity.
- **One framework yields to another.** `rules::yields_in_files_importing`
  (Express yields to Koa), `rules::named_receivers_need_file_evidence`
  (a route-less `app.use(fn)`), `rules::routeless_in_framework_files`.
- **A call that is a factory, not a registration.** A call written as
  a handler (`app.get("/x", makeHandler(db))`) is recorded apart
  (`FileFacts::handler_factories`). Once that call binds at `high` to
  one in-tree callable (`cgg_resolve::factories`), the factory is an
  entry (`EntryShape::HandlerFactory`, ranked with `Registrar` in
  dedup; resolver `framework-entry:handler-factory`) only when every
  value its body returns is a function written in it, or the call of
  another in-tree function that is one (followed three deep through
  `high` edges: `HandleX()` returning `actionHandlerFactory(…)`)
  (`cgg_lang::factories`). A nested function returned by name is
  entered beside the factory. A library factory or one returning
  anything else is never one, and the callee's by-name reading is
  dropped. A call that binds to nothing, to several callables or only
  below `high` (a construction, `add_route("/x", Resource())`) keeps
  that by-name reading. `rules::builder_verbs` keeps a group's own
  closure from being an entry.

### 7.3 A marker collides with user code

- **Attributes** match only in a file with the rule's import evidence or
  written qualified under a `detect` prefix (`IMPORT_SCOPED_ATTRIBUTES`
  for Java, Kotlin, Python, JS/TS), so a project's own `@route` is not
  Flask's. Qualified attributes are read by last segment
  (`attribute_verb`). A Python decorator through a `unittest.mock`
  binding is never a verb (`python_mock_bindings`).
- **Base types** match the whole written name or its last segment, so
  `Controller` collides easily. A base written with `::` or `\` refuses
  a candidate in a contradicting namespace; Ruby reads a bare base in
  the nearest enclosing namespace (`rules::LEXICAL_CONSTANT_LANGS`); a
  base matched up the chain is judged in the file declaring it
  (`BaseTypeIndex::by_owner`). A base
  written fully qualified exactly as the rule writes it is evidence by
  itself (`declares_qualified_base`).
- **Method names** are case-insensitive by default (above). Prefer a
  base type or file path (`method_paths_for`) over a bare common name.

### 7.4 Host objects and emitters

A listener verb (`on`, `once`) is shared by every emitter.

- `rules::foreign_routes`: events only Node's core servers, streams and
  child processes emit (`upgrade`, `data`, `exit`, …) never become
  entries of a rule sharing `on`.
- `rules::foreign_receiver_modules`: a registrar on a receiver typed
  from those modules (`server: http.Server`) is not the rule's.
- `rules::EMITTER_HOST_EVENTS`: an in-tree `emit` of a host event
  reaches only its own file and receiver.
- `rules::CHANNEL_RECEIVER_SCOPED`: an emitter protocol links `x.emit`
  to `x.on` only through the same receiver name, the same file, or files
  one of which imports the other.

Known gap: an `error` event is both a Socket.IO event and every client's,
so a database client's `on("error")` in a Socket.IO file is still read
as a Socket.IO handler.

### 7.5 Keys collide

- **Spaces.** Keep sub-spaces apart (`channel_space`: MCP `tool` and
  `prompt` named `search` are different keys). For a protocol whose two
  sides both serve events, set `space_by_import` so a server's own emit
  never reaches a server handler.
- **Too many handlers.** A key matching more than `channels::CAP` (5)
  handlers links nothing and is reported; never raise the cap to make a
  test pass.
- **Copies.** One handler in several places (vendored copies, example
  apps, per-service copies) narrows to the copy sharing the most
  directories with the caller (`shared_dirs`); Ruby name keys first take
  the copy in the caller's innermost enclosing namespace. gRPC copies
  narrow to the nearest. HTTP test and mock servers serve only their own
  directory.
- **Test files.** For in-process protocols (`rules::CHANNEL_IN_PROCESS`)
  a listener a test registers is reached only from that file, and a test
  declaring its own handler reaches only its own.
- **Normalisation.** Compare ignoring case or `_` only where the
  protocol does (gRPC, Apex, GraphQL fields), and drop only the suffixes
  its code generators add (`Async`, `PrepareAsync`).
- **Keys cgg cannot read** (built at run time) produce no link. Do not
  guess: a wrong `low` edge still reads as a fact. Use a `*` qualifier
  only where `KeyMatch::Wildcard` already defines it.
- **HTTP.** Methods must agree when both sides state one; a suffix
  match needs two segments or more and must be unique; a public host is
  a third party and links nothing.

### 7.6 Names inside cgg

- `ids_are_unique_per_language` rejects a duplicate `(id, language)`.
- Entry dedup keeps one entry per target; a test-harness entry never
  evicts a framework entry.
- A table may only name frameworks and builtins. Never a project, file
  or repository name (`CLAUDE.md`; reviewers scan every diff for this).

## 8. Validation before a pull request

1. **Unit and integration tests**, positive and negative (section 6),
   then `cargo test --workspace`.
2. **Every language with the feature.** A rule or client table added for
   one language must cover every language the framework or protocol
   ships for, or say why not.
3. **A real application.** Add one to `APPS` in `scripts/benchmark.sh`
   naming the rule id (`~id` when cgg only detects it), or list the
   rule in `APPS_UNVERIFIED` with the search that found no application.
   Run `python3 scripts/framework-coverage.py --app <app>`; it fails on a claim that
   does not fire and on a stale `~`. Then regenerate
   `dev_docs/frameworks/verified-versions.md` with
   `scripts/framework-versions.py`.
4. **Corpus A/B** over every repository with the touched languages:
   `python3 scripts/graph-ab.py OLD_BIN NEW_BIN OUTDIR --repos …`. Read a
   sample of added edges and **every dropped edge** against the source.
   A drop must be a correction (a link that was wrong), never a casualty
   of a guard written too wide.
5. **Docs.** Section 6 of `dev_docs/architecture.md` names every table,
   guard and collector: add yours in the same voice. Add a
   CHANGELOG entry and run `python3 scripts/docs-check.py`.
6. **Credit.** If the work answers someone's issue or builds on their
   pull request, credit them in the CHANGELOG and with a
   `Co-authored-by` trailer.

## 9. Where things live

| What | Where |
| --- | --- |
| `RuleSpec`, `SPECS`, every guard function | `crates/cgg-core/src/frameworks/rules.rs` |
| `FrameworkRule`, `TrustKind` | `crates/cgg-core/src/frameworks.rs` |
| Entry detection, matchers | `crates/cgg-resolve/src/frameworks/mod.rs` |
| Registrar capture and admission | `crates/cgg-lang/src/plugins/registrar.rs`, `ExtractCtx` in `crates/cgg-lang/src/lib.rs` |
| Channel linker | `crates/cgg-resolve/src/frameworks/channels.rs` |
| Client collectors | `crates/cgg-lang/src/{channels,queues,http,grpc,trpc,graphql_ops}.rs`, `bridges/` |
| Collector call sites | `analyze_in_pool`, `crates/cgg/src/lib.rs` |
| Rule inventory docs | `dev_docs/frameworks/rules-part-*.md` |
