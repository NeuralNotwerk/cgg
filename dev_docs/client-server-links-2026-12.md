# Client ↔ server links (2026-12)

Goal: wherever the analyzed tree (one repo, or several analyzed together)
holds both a client and a server of the same protocol, the client's call
reaches the server's handler in the graph. Today the server handler is a
`<framework-entry>` and the client call ends at the library
(`--externals` attributes it); nothing joins them.

## Design

Links key on the **protocol**, never the library. A TypeScript
`@modelcontextprotocol/sdk` client calling `callTool({ name: "search" })`
reaches a Python FastMCP `@mcp.tool()` named `search`; a Go gRPC client
reaches a Java servicer. Every client library and every server library of
a protocol meet in one key space.

- **Server side:** no new matching. Framework detection already produces
  `FrameworkEntry { framework, route, target }`. A table in
  `cgg_core::frameworks::rules` (`CHANNEL_SERVERS`) maps rule ids to a
  protocol and says how the entry's route becomes a key (tool name, HTTP
  method + path, event name, `Service/Method`).
- **Client side:** a table (`CHANNEL_CLIENTS`) lists client calls per
  language and protocol: the callee (verb, optional receiver), import
  evidence, and where the key is (first string argument, a `name`/`uri`
  keyword or option key, a typed stub's method). `cgg_lang::channels`
  records each matching site as a `channel-call` view ref (protocol,
  key kind, key) after extraction. Like every view ref, no call resolver
  reads it.
- **Linker:** `cgg_resolve::frameworks::channels` joins client keys to
  server keys of the same protocol after entry detection: an edge from the
  callable holding the client call to the server handler,
  `Via::Dispatch("<protocol>")`, `low`, resolver `channel`. A key matching
  more than `CAP` (5) handlers links nothing and is reported. Keys compare
  as written, except where a protocol defines normalization (HTTP path
  templates).
- **On by default** like the other dispatch edges; needs entry detection
  (`--no-entry-nodes` turns it off with the entries).
- **Keys** are the route of the entry (`verb("key")` read as `key`), or
  the handler's own name for protocols that key by name (Tauri commands,
  SignalR hub methods). A client key is a `name`/`id`/`uri` argument,
  the first string, a string inside a request object, a
  `v.Params.Name = "x"` assignment, or a string constant the same file
  declares.
- **Sides:** a protocol whose two ends both serve events (Socket.IO,
  SignalR) splits its key space by the entry file's imports
  (`space_by_import`), so a server's own emit never reaches a server
  handler.

## Items

Status: `todo` / `wip` / `done` (commit) / `n/a` (reason).

| # | Protocol | Server side (rules) | Client side | Key | Status |
| --- | --- | --- | --- | --- | --- |
| C0 | mechanism + **MCP** | mcp-python, mcp-sdk, mcp-go, mcp-go-sdk, rmcp, mcp-csharp-sdk, mcp-php, mcp-ruby, laravel-mcp, mcp-handler, … (tool kind) | `call_tool`/`callTool`/`CallTool`, `read_resource`, `get_prompt` in every SDK language | tool / resource uri / prompt name | done — 88 edges in 11 apps, 0 dropped; Java/Kotlin SDK servers, FastMCP-TS, xmcp, mcp-framework servers not yet rules |
| C1 | **HTTP** | every `network` route rule with a path | fetch, axios, requests, httpx, aiohttp, `HttpClient`, RestTemplate/WebClient, OkHttp, Go `http.Get`/`NewRequest`, Faraday/Net::HTTP, Guzzle, Dart `http`, URLSession; declarative clients (Feign, Retrofit, Refit, Micronaut `@Client`, `HttpExchange`) | method + normalized path | done: `cgg_lang::http` + `frameworks::http`; JS/TS, Python, Java/Kotlin/Scala, Go, Ruby, PHP, C#, Dart, Swift, Rust, Elixir clients; 400-repo corpus: 85 repos, 8,313 edges, sampled 39/40 correct; Rails routes carry no path (not linked) |
| C2 | **gRPC** | proto rpc (descriptor links rpc → servicer); without a `.proto`, the gRPC rules' service implementations | stub bindings (construction or declared type) in Python, Java, Kotlin, Scala, Go (grpc + connect-go), C#, C++, Rust (tonic), Ruby, JS/TS (grpc-web, connect-es), PHP, Dart, Swift; calls through them | `Service.method`, case and `_` ignored, C# `Async` / C++ `Async`/`PrepareAsync` dropped | done; also fixed: a server class named like its service (`class Greeter(GreeterServicer)`) was never linked from the rpc |
| C3 | **Electron IPC** | `ipcMain.handle/on`, `ipcRenderer.on` | `ipcRenderer.invoke/send/sendSync`, `webContents.send` | channel | done |
| C4 | **Tauri / Wails** | `#[tauri::command]`; Wails bound methods | `invoke("cmd")`; Wails generated bindings | command | Tauri done (87 links in app-clashverge-tauri); Wails v2 done (`Bind:` structs' exported methods are `wails` entries; `wailsjs/go/<pkg>/<T>` imports and `window.go.<pkg>.<T>.M()` link, key `pkg.T.M`); no corpus app; Wails v3 services N/A (not read) |
| C5 | **Socket.IO** (JS, Python, Java) | `on('ev')` handlers | `emit('ev')` (both directions) | event | JS/TS both sides and Flask-SocketIO done (sides by import); Java (`io.socket.client`, netty-socketio server `sendEvent`/`@OnEvent`), Kotlin, Swift (`SocketIO`) and Dart (`socket_io_client`) clients done: `emit` reaches the server, `on` handlers are client-space entries (3 links in app-immich-nestjs, Dart) |
| C6 | **SignalR** | Hub methods; client `connection.on` | `connection.invoke/send('M')`; `Clients.*.SendAsync('ev')` | method / event | done for hub methods and `SendAsync` → JS `on`; typed `Hub<T>` `Clients.X.M()` calls and .NET client `connection.On("ev", h)` handlers (method group or lambda, `signalr-client` csharp) done; `nameof(I.M)` keys read |
| C7 | **tRPC** | router procedures (`t.router`/`createTRPCRouter`/`router({…})`, nested and merged routers, mounted routers followed through imports, procedure consts; TS and JS) | `x.a.b.query/mutate/subscribe/useQuery/useSuspenseQuery/useInfiniteQuery/useMutation/…` through any proxy name (`trpc`, `api`, `client`); `utils.…invalidate` and other cache helpers never | procedure path (`a.b.c`) after one root segment | done — 219 links in app-calcom-nextjs, 82 in app-zero-cfagents, all verified; server-side callers (`caller.a.b()`, RSC `api.a.b()` with no verb) todo |
| C8 | **GraphQL** | resolvers routed `Type.field`: JS/TS resolver maps (apollo, yoga, graphql-tools, mercurius, …: rule `graphql-resolvers`), type-graphql, NestJS GraphQL, graphene (`resolve_x`, mutations mounted by `X.Field()`), strawberry, graphql-ruby (methods and `mutation:`/`resolver:` classes), DGS, Spring for GraphQL, Hot Chocolate (root types by registration or `[QueryType]`/`[ExtendObjectType]`), gqlgen, async-graphql, Juniper | operation documents: `gql`/`graphql` tags and calls (JS/TS, Python `gql`), untagged module-level document strings, `.graphql` operations reached by generated names (`useXQuery`, `XDocument`, Kotlin/Swift Apollo `XQuery()`), Apollo/urql/relay/graphql-request uses of a document constant, followed through imports; root fragments and inline fragments read through, cache reads/writes skipped | `Query.field` / `Mutation.field` / `Subscription.field`, field compared ignoring case and `_` | done — 2211 links in app-saleor-celery (all textually verified), 189 in app-chaskiq-graphql (179 verified, 10 checked by hand: correct), 8 in app-toiletmap-yoga, 6 in app-cromwell-typegraphql; Saleor's own `perform_mutation` convention, graphql-ruby `resolver_method:`, Go genqlient, StrawberryShake, Rust graphql_client, Dart and Ruby graphql-client clients todo |
| C9 | **Message queues** | spring-messaging, kafka, nats, bullmq, celery, rq, sidekiq, temporal, SQS/Lambda event sources | producers: `send/publish/add/delay/send_task/enqueue/ExecuteActivity` with a topic/queue/subject/name | topic / queue / task name | done: Celery, Sidekiq/ActiveJob; `cgg_lang::queues` + `QUEUE_APIS` for Kafka (Spring Kafka, Java/Kotlin client, confluent-kafka, kafka-python/aiokafka, sarama/segmentio/confluent-go, kafkajs, Confluent.Kafka, rdkafka), AMQP (Spring AMQP, amqplib, pika, aio-pika, bunny, Sneakers, amqp091-go, RabbitMQ.Client, php-amqplib, lapin), Spring JMS, Spring Cloud AWS SQS, BullMQ/Bull (+ NestJS `@Processor`), NATS (Go, JS/TS, Python, Java/Kotlin, C#, Rust; wildcards), Temporal (Go, Python) and RQ; consumers name their own handlers. Corpus: 540 edges in 7 apps (Tracecat 280, Temporal samples 191, Refly 38, NetBox 19, Ghostfolio 9, Coze Studio 2, OpenReels 1), 40/40 sampled correct. Not done: Java/Kotlin Temporal (typed stubs, already resolved), TS Temporal (no server marker), AWS SDK `sendMessage` → SQS Lambda (queue URLs come from config), Spring Cloud Stream bindings, Faust, BullMQ job-name narrowing, RQ `@job` `.delay()` (Celery's table owns `delay`); Spring apps in the corpus key by `${…}` placeholders and runtime variables, so link nothing |
| C10 | **STOMP / Spring WebSocket** | `@MessageMapping`/`@SubscribeMapping` (new rule `spring-message-mapping`, Java + Kotlin; `MessageMapping` moved out of `spring`) | stompjs/rx-stomp/webstomp/ng2-stompjs `send`/`publish`/`subscribe` (JS/TS, `destination` key), script-tag `stompClient.*`, Java/Kotlin `StompSession.send`/krossbow, Dart `stomp_dart_client` | destination; behind the tree's `setApplicationDestinationPrefixes`, else any one leading segment | done (tests: `channels_stomp.rs`); no corpus app uses Spring messaging (rule in `APPS_UNVERIFIED`), so 0 corpus edges; Swift STOMP clients, class-level `@MessageMapping` prefixes and Python stomp.py (broker clients only) not covered |
| C11 | **ActionCable / Phoenix channels / LiveView** | channel actions (`Chan#action`), `handle_in("ev")`, `handle_event("ev")` | JS/TS `subscriptions.create({channel})` + `perform`/`send`; `socket.channel("t")` + `push`, narrowed by the socket's `channel "t:*", M` route; `phx-click`/`phx-submit`/… and `JS.push` in `.heex` and `~H`, hooks' `pushEvent`/`pushEventTo` | `Channel#action` / `#event` | done (tests: `channels_realtime.rs`); corpus: ActionCable 4 edges (chaskiq 1, canine 3, all correct; chaskiq wraps `perform` in its own method), LiveView 202 (plausible 159, hexpm 33, sequin 10; every edge's event string checked against the handler clause, 25 sampled for the right module, all correct; test CSS selectors `[phx-click=…]` excluded), Phoenix channels 0 (papercups/elixir-phoenix not investigated) |
| C12 | **Mobile bridges** | React Native `RCT_EXPORT_METHOD`/`@ReactMethod`; Flutter `setMethodCallHandler` | `NativeModules.X.m()`; `MethodChannel.invokeMethod('m')` | module.method / channel+method | done. React Native: ObjC `RCT_EXPORT_METHOD`/`RCT_REMAP_METHOD`, Swift via `RCT_EXTERN_MODULE`, Java/Kotlin `@ReactMethod` (module from `getName()`/`@ReactModule`) reached from `NativeModules.X.m()`, destructured or bound locals and TurboModule specs (53 links in app-rn-expensify). Flutter: handlers in Dart, Kotlin, Java, Swift, ObjC (and C++) per channel, both directions, run-time channel names matched by method only when no exact key (79 dart-flutter, 14 lichess, 5 piliplus, 2 thunder). Native sides are `react-native`/`flutter-method-channel` entries |
| C13 | **Other RPC** | GWT RPC servlets, Durable Functions activities, Cloudflare Workers RPC, Godot `@rpc`, Lambda handlers by function name | async service interfaces, `CallActivityAsync("x")`, service bindings, `rpc("m")`, `lambda.invoke(FunctionName=…)` | per protocol | done: GWT (`XAsync` proxies → the `RemoteService` implementation, key `X.m`; 258 links in app-kapua-camel), Godot C# `Rpc`/`RpcId` (`MethodName.X`, `nameof`, strings; 6 in app-godot-demos; GDScript N/A: no plugin), Durable Functions C#/Python/JS/Java (orchestrator → activity/sub-orchestrator by function name; no corpus link: the one app calls through a dynamic wrapper), Workers RPC (DO, service and entrypoint bindings read from `wrangler.toml/json/jsonc`; none without a config; corpus calls already bound by import resolution or inside tRPC closures no callable holds), Lambda `Invoke` in Python/JS/TS/Go/Java/Kotlin/C#/Ruby/PHP/Rust to template handlers by logical or deployed (`name:`/`FunctionName:`) name (no corpus app invokes a template-declared function) |
| C14 | **In-process events** | node-event-emitter `on('ev')`; Django `@receiver`/`connect`; Spring `@EventListener`/`@TransactionalEventListener`; Guava/greenrobot `@Subscribe`; MediatR `IRequestHandler`/`INotificationHandler` | `x.emit('ev')` (same receiver name, same file, or relative import; host events own file + receiver, test doubles own test case); `sig.send`; `publishEvent`; `post`; `Send`/`Publish`/`CreateStream` | event name / signal / event type | done (tests: `channels_events.rs`); corpus: event-emitter 151 in 11 apps (final 30-sample all correct; the first run was 548 edges at ~70%), django-signal 88 (20 sampled correct), spring-event 55 (20 correct), eventbus 156 (20 correct), mediatr 55 (~14/20: handlers of a sibling sample project and an open-generic arg mismatch); not covered: blinker/pyee (no rule), Laravel events, event-type inheritance |
| D1 | docs | framework support versions: generated "verified against" column (corpus app lockfiles + commit) and documented version ranges for version-split frameworks; dev_docs rows for the 0.15.0 rules; also the `dev_docs/frameworks/rules-part-*` rows for rules added or changed since 0.15.0 (`socket-io`/`express` registrars, `python-socketio`, `signalr-client`, `hocuspocus`, `hocuspocus-lifecycle`) | — | — | todo |
| F1 | issue #16 | **Macaron** (Go) `m.Get/Post/…/Use(path, handlers…)` network entries, file-gated on `gitea.com/macaron/macaron`; no corpus app uses it: add Gitea v1.13.0 (`d5511525`) | HTTP server side for C1 | — | done: see E1 |
| F2 | issue #17 | **Flask-AppBuilder** `@expose(path)` network entries, gated on `flask_appbuilder`; no corpus app uses it: add Superset 0.37.0 (`0dbc1dbb`) | HTTP server side for C1 | — | done (d66e380b): `flask-appbuilder` (Superset, 364 entries) and `flask-admin` (Quokka, 6) |
| F3 | issue #18 | **Spring DI** constructors (`@Autowired`, `@ConstructorBinding`, stereotype-class constructors) as lifecycle roots; corpus: hertzbeat, ruoyiai, thingsboard, spring-batch, austin | — | — | done (d66e380b): `spring-di` (Java, Kotlin) root marks; Kotlin constructors carry `constructor(…)` annotations; implicit single-constructor injection not rooted |
| R1 | issue #18 (side note) | typed receiver call `RealmImportService.doImport` refused as `fanout-cap-exceeded` despite a declared type (keycloak-config-cli v5.3.1 `17a15c24`): reproduce, fix | — | — | done: class fields type their receivers in Java, Dart, Groovy, Scala, Swift, C++, PHP; not yet: Swift extensions, Groovy `def` fields, C++ field chains |
| R2 | found during F6 | pre-existing: supertest `server.get("/api/x", …)` read as an Express route, and a registrar argument (`user`) bound by bare name to another file's `AuthStore.user`: 176 false Express entries in Outline's `app/stores/AuthStore.ts` | C1 | — | done: Express verbs need a router-like receiver outside Express files, never take option-key values, and need evidence in test files; Outline Express entries 237 → 0 (all were clients) |
| F4 | issue #20 | **Socket.IO** `on`/`once` only on Socket.IO receivers: `server.on("upgrade")` (Node `http.Server`) in a socket.io file is entered today (Outline `server/services/websockets.ts:66`, from 5d4973c2) | C5 | — | done (e92134d3); issue closed |
| F5 | issue #24 | **Express** route-less `app.use/router.use(fn…)` middleware entries (the express rule has no `use`); corpus: ghost, standardnotes, calcom, many | C1 | — | done (f86708b4): +68 entries in 18 repos; other receiver names (`membersApp.use`) and factory-returned middleware not yet |
| F6 | issue #23 | **Koa / koa-router** receiver-qualified routes and `use` (rule is a gap today); corpus: outline (110 files), yapi-koa | C1 | — | done (15608a36): Outline 475 entries Express→Koa, +11; yapi +2, certd +1; factory edges wait on E1 |
| F7 | issue #25 | **Hocuspocus** `Extension` callbacks, network (`onAuthenticate`, `onConnect`, …) vs lifecycle (`onLoadDocument`, `onStoreDocument`, …); corpus: outline, refly | — | — | done (f86708b4): Outline 14 network entries + 14 lifecycle roots |
| F8 | issue #21 | **Log4j2** `@PluginFactory`/`@PluginBuilderFactory`, `StrLookup.lookup`, converter `format` lifecycle roots; corpus: ksql, tjbot, spark | — | — | done (a9f69819): `log4j-plugins` root marks; ksql −4 low findings |
| F9 | issue #22 | **SwiftNIO** `ChannelHandler` callbacks as lifecycle root marks (no per-method nodes); corpus: container-argparser | — | — | done (a9f69819): `swift-nio` + `swift-nio-defaults`; container −18 low findings |
| E1 | issue #16 | engine: registrar argument shape (a handler value vs a call returning one), qualified callback resolution before simple-name ambiguity, Macaron `Combo`/`Group`/`NotFound`; corpus: none, add Gitea v1.13.0 | C1 | — | done: `macaron` (Gitea, 647 entries); chained `Combo` routes, `Group` closures and factory calls are not entries; qualified handlers bind their module |
| E2 | issue #26 | engine: Kotlin trailing/receiver lambdas as callables with registration context; Ktor routes, `createRouteScopedPlugin`, `onCallReceive`, `on(CallSetup)`; corpus: kotlinconf-ktor, trailblaze-koog | C1 | — | done (d66e380b): Ktor trailing lambdas minted as `handler_at_<line>` entries |
| E3 | issue #19 | engine: Serverless CLI plugin manifests, dynamic `require`/`new Plugin`, `hooks` maps and dispatch; corpus: none, add Serverless v1.40.0 | — | — | done: `serverless-plugin` lifecycle entries on manifest-listed plugin constructors (Serverless CLI repo, 50), hook-map dispatch edges |

Each item: implement for every language that has the client or server
form, tests (same-language, cross-language, cross-library), A/B over the
touched language families with every dropped edge validated, docs
(CLAUDE.md, README, this file), commit and push to origin and backup.
No release until the user asks.
