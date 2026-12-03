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
| C1 | **HTTP** | every `network` route rule with a path | fetch, axios, requests, httpx, aiohttp, `HttpClient`, RestTemplate/WebClient, OkHttp, Go `http.Get`/`NewRequest`, Faraday/Net::HTTP, Guzzle, Dart `http`, URLSession; declarative clients (Feign, Retrofit, Refit, Micronaut `@Client`, `HttpExchange`) | method + normalized path | todo |
| C2 | **gRPC** | proto rpc (descriptor already links rpc → servicer) | generated stub calls (`*Stub`, `*Client`, `*BlockingStub`) through a typed receiver | `Service/Method` | todo |
| C3 | **Electron IPC** | `ipcMain.handle/on`, `ipcRenderer.on` | `ipcRenderer.invoke/send/sendSync`, `webContents.send` | channel | done |
| C4 | **Tauri / Wails** | `#[tauri::command]`; Wails bound methods | `invoke("cmd")`; Wails generated bindings | command | Tauri done (87 links in app-clashverge-tauri); Wails todo |
| C5 | **Socket.IO** (JS, Python, Java) | `on('ev')` handlers | `emit('ev')` (both directions) | event | JS/TS both sides and Flask-SocketIO done (sides by import); Java/Swift/Dart clients todo |
| C6 | **SignalR** | Hub methods; client `connection.on` | `connection.invoke/send('M')`; `Clients.*.SendAsync('ev')` | method / event | done for hub methods and `SendAsync` → JS `on`; typed `Hub<T>` client calls and C# `On` handlers todo |
| C7 | **tRPC** | router procedures | `trpc.a.b.query/mutate/useQuery` | procedure path | todo |
| C8 | **GraphQL** | resolvers (apollo, yoga, graphene, strawberry, gqlgen, graphql-ruby, DGS, Hot Chocolate) | operation documents (`gql`, `.graphql` operations) | `Query.field` / `Mutation.field` | todo |
| C9 | **Message queues** | spring-messaging, kafka, nats, bullmq, celery, rq, sidekiq, temporal, SQS/Lambda event sources | producers: `send/publish/add/delay/send_task/enqueue/ExecuteActivity` with a topic/queue/subject/name | topic / queue / task name | Celery (`delay`/`apply_async`/`send_task`) and Sidekiq/ActiveJob (`perform_async`/`perform_later`) done; bullmq, kafka, rabbit, nats, rq, temporal, SQS todo |
| C10 | **STOMP / Spring WebSocket** | `@MessageMapping` | `stompClient.send/publish('/app/x')` | destination | todo |
| C11 | **ActionCable / Phoenix channels / LiveView** | channel actions, `handle_in`, `handle_event` | `perform('x')`, `channel.push('x')`, `phx-click`/`pushEvent` | action / event | todo |
| C12 | **Mobile bridges** | React Native `RCT_EXPORT_METHOD`/`@ReactMethod`; Flutter `setMethodCallHandler` | `NativeModules.X.m()`; `MethodChannel.invokeMethod('m')` | module.method / channel+method | todo |
| C13 | **Other RPC** | GWT RPC servlets, Durable Functions activities, Cloudflare Workers RPC, Godot `@rpc`, Lambda handlers by function name | async service interfaces, `CallActivityAsync("x")`, service bindings, `rpc("m")`, `lambda.invoke(FunctionName=…)` | per protocol | todo |
| C14 | **In-process events** | node-event-emitter `on('ev')` | `emit('ev')` | event | todo |
| D1 | docs | framework support versions: generated "verified against" column (corpus app lockfiles + commit) and documented version ranges for version-split frameworks; dev_docs rows for the 0.15.0 rules | — | — | todo |

Each item: implement for every language that has the client or server
form, tests (same-language, cross-language, cross-library), A/B over the
touched language families with every dropped edge validated, docs
(CLAUDE.md, README, this file), commit and push to origin and backup.
No release until the user asks.
