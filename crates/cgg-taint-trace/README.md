# cgg-taint-trace

Source-to-sink tracing for Python and a bounded subset of JavaScript and
TypeScript over a call graph written by [cgg](https://github.com/NeuralNotwerk/cgg).

cgg builds the call graph; `cgg-taint-trace` reads it back and follows values
from the calls you name as sources to the arguments you name as sinks.
Both graph inputs (JSON, and a mermaid diagram rebuilt by reanalysis)
cover all three languages. Source files are reparsed from `--root`.

```bash
cgg app/ -t json -o graph.json
cgg-taint-trace graph.json \
  --source 'request\.args\.get$' \
  --sink 'cursor\.execute$@#0'
```

```text
cgg taint report: 1 finding(s), 3 of 3 Python callable(s) sliced, 5 iteration(s)

app/views.py:18: [default] request\.args\.get$ -> execute$@#0 [views.handler]
  app/views.py:17  source call request\.args\.get$  (views.handler)
  app/views.py:18  passed to views.Repo.find parameter #1  (views.handler)
  app/views.py:13  passed to views.run_query parameter #1  (views.Repo.find)
  app/views.py:8  reached sink execute$@#0  (views.run_query)
```

It exits 0 with no finding, 3 with findings (`--no-fail` turns that off),
1 on an error and 2 on bad arguments.

## Inputs

| Graph | What is read |
| --- | --- |
| `-t json` | The graph itself: callables, spans and every call site. `--root` is the directory cgg ran in, because the graph's paths are relative to it. |
| mermaid (`cgg app/`, `--locations` or not) | The diagram's callables and arrows. A diagram has no spans or call sites, so `--root` is reanalyzed with cgg (Python, JavaScript and TypeScript) and only the call sites of the diagram's arrows are kept as edges. A `--locations` diagram narrows each arrow to the lines it lists. Arrows that match nothing are counted on stderr. |

`-` reads the graph from stdin. A rolled-up graph (`--rollup`), DOT and
GraphML are refused with a reason.

Every Python, JavaScript and TypeScript file of the graph is traced.
`--language LANG` (repeatable) keeps only the languages named, for
example `--language python` on a Python service that ships JavaScript
assets. Minified or bundled JavaScript (`name.min.js`, or any line over
2,000 bytes, cgg's own minified-line bound) is build output rather than
the code under review and is skipped by default, counted in
`stats.skipped_minified_files`; `--include-minified` traces it too. A call
into a skipped file is an unknown call. `--no-name-fanout` turns off the
by-name Python method fan-out described under Limits.

The engine also binds module-level names and `from` imports by itself, so
a call of that kind is followed whether or not the graph has an edge for it.

### Which edges bind arguments

`Direct` and `Dynamic` call expressions bind arguments and propagate a return.
A `Reference` (for example, `register(callback)`) makes a callback reachable
but does not call it or bind the registrar's arguments. A later invocation
recognized from registration metadata can bind its own arguments. A `Property`
read binds the getter's receiver and read result. A `Dispatch` edge (an HTTP
client to its route, a producer to its consumer), a `Descriptor` edge (a
`.proto` operation to its handler), a `FrameworkEntry` edge and the
`External`/`Stdlib` leaf edges are hand-offs with no call expression, so no
argument is invented for them and the handler's return is not the call's.
Their callee is still sliced; only the call-site binding and return are
absent. The exception is a request/response channel (`Dispatch` of `http`,
`grpc`, `mcp`, `trpc`, `graphql`, `gwt-rpc`, `workers-rpc`, `aws-lambda`):
the source labels a handler returns reach the client call's value
(`received response from …`), while its parameters still never take the
client's arguments. A linked call is still the call the rules name, so a
source, sink or sanitizer selecting it applies either way. An external or
stdlib result is still modeled as an unknown call carrying its arguments.
An `Ffi` family is modeled only when listed (`kv-python`); an unknown
family is reachability only.

## Rules

`--source`, `--sink` and `--sanitizer` take a selector: a regex over
qualified call names, then an optional port.

| Port | Meaning |
| --- | --- |
| `@return` | the call's result (a source's default) |
| `@*` | any argument (a sink's default); on a source every parameter but a method's receiver |
| `@#N` | positional argument N, from 0, or on a source parameter N |
| `@name` | the keyword argument or parameter `name` |
| `@self` | a method's receiver |

`global:REGEX` selects reads (sources) or writes (sinks) of matching
Python access paths, and `literal:REGEX` selects string literals (sources)
or string-building expressions whose literal text matches (sinks).
JavaScript and TypeScript calls are matched by the same call-name
selectors; the two path selectors stay Python-only.
`public:REGEX@PORT` selects parameters (sources only) of the public API
alone: top-level functions and methods with no `_`-private segment in
their qualified name, outside test code. `--source 'public:^yaml\.@*'`
treats every argument a caller of the library passes as untrusted, the
question to ask of a library, whose callers are not in the tree; its
findings are candidates to read, not reachable flows.
`receiver:NAME` (sources only) selects request data a Python framework puts
on a handler method's receiver. It applies to methods whose class reaches
one of the source's base classes through its in-tree base chain, the base
read through the declaring file's imports (`import a.b`, `import a.b as c`,
`from a.b import C [as D]`) and through an in-tree module that re-exports
it; a bare base name no import binds matches nothing. In those methods the
listed `self.<member>` reads are tainted on entry (and reach in-tree helpers
through `self`), and the listed `self.<call>(…)` results are tainted. Other
unknown methods of `self` (`self.render_string(…)`) do not return that data.
The built-in sources:

| Source | Bases | Methods | Members | Calls |
| --- | --- | --- | --- | --- |
| `receiver:http.server` | `http.server` `BaseHTTPRequestHandler`, `SimpleHTTPRequestHandler`, `CGIHTTPRequestHandler` (and their Python 2 modules) | `do_*` | `path`, `headers`, `rfile`, `requestline`, `raw_requestline`, `command`, `request_version` | |
| `receiver:socketserver` | `socketserver` `BaseRequestHandler`, `StreamRequestHandler`, `DatagramRequestHandler` (and `SocketServer`) | `handle` | `request`, `rfile` | |
| `receiver:tornado` | `tornado.web.RequestHandler`, `tornado.websocket.WebSocketHandler` | every method | `request`, `path_args`, `path_kwargs` | `get_argument(s)`, `get_query_argument(s)`, `get_body_argument(s)`, `get_cookie` |
| `receiver:aiohttp` | `aiohttp.web.View` (`aiohttp.web_urldispatcher.View`) | `get`, `post`, `put`, `patch`, `delete`, `head`, `options` | `request` | |

A rules file can define its own in place of a source string:
`{"receiver": "NAME", "bases": ["pkg.mod.Base"], "methods": ["on_*"],
"members": ["payload"], "calls": ["read_param"]}`. `methods` patterns take
`*` for any run of characters, and an empty or missing list means every
method; a definition needs a base and a member or call, and may not reuse
a built-in name. Findings name it `receiver:NAME`.

`--rules FILE` adds a JSON rules file (`{"rules": [...], "transforms":
[...], "tito": [...], "models": [...]}`) of named rules, each with its own
sources, sinks and sanitizers. A rule may carry a `provenance` string, which
is copied to its findings. A malformed port is an error, never regex text.

`models` is a language-independent catalog of provenance-bearing library
models. A TITO row moves taint from the selector's input port to `to`; a neutral
row cancels a matching selector, and when present its destination port. An empty
`languages` list means every supported language; an id outside
`python`/`javascript`/`typescript` is an error, as is a repeated id:

```json
{"rules": [{"id": "docs", "provenance": "reviewed",
            "sources": ["source$"], "sinks": ["sink$@#0"]}],
 "models": [
  {"kind": "tito", "selector": "fill$@#1", "to": "#0",
   "provenance": "library documentation"},
  {"kind": "neutral", "selector": "fill$@#1", "to": "#0",
   "provenance": "project override", "languages": ["python"]}
 ]}
```

Neutral rows also cancel matching legacy `tito` rows. Every catalog row is
copied to the JSON report's `models` array so its provenance and language
scope stay auditable, and a modeled flow step names its provenance.

The report (`-t json`) is a `cgg.taint.v1` document: findings with their
step-by-step trace, and `stats` saying whether the fixed point converged
(`converged`), whether any bounded abstraction dropped facts (`complete`,
`truncations`), and `limitations` that lead with `INCOMPLETE:` or
`IMPRECISE:` when they apply. Each truncation keeps its authoritative
event count and, when a limit gave way, up to three `callables` and
example `sites` (`path`, `line`, `byte`) naming where. Both lists are
omitted when empty, and the text report says `callable: unknown` when the
cap fired outside any callable.

## Library

The binary is a thin shim. `cgg_taint_trace::trace` is the whole tool: it
reads the graph, rules and sources and returns the report. It writes
nothing and never exits the process.

```rust
use cgg_taint_trace::{GraphSource, TraceOptions, trace};

let outcome = trace(&TraceOptions {
    sources: vec![r"request\.args\.get$".into()],
    sinks: vec![r"cursor\.execute$@#0".into()],
    ..TraceOptions::new(GraphSource::Path("graph.json".into()))
})?;
println!("{} finding(s)", outcome.report.findings.len());
```

`GraphSource::Graph` takes a graph straight from `cgg::analyze` without a
file in between. The same engine is in cgg's Python module
(`cgg.taint_trace(...)`, `Graph.taint_trace(...)`) and Node module
(`taintTraceJson(...)`, `Graph.taintTraceJson(...)`).

## Limits

Python, JavaScript and TypeScript are supported, but the JavaScript-family
frontend is a bounded set. It follows local and bare calls, named parameters,
named functions, arrow returns, `if`/`else` and early returns, named object
fields, nested template substitutions, TypeScript annotations and `as`
assertions, and destructuring: each name an object or array pattern binds
(shorthand, renamed, nested, defaulted, `...rest`, array holes) in a
declaration, an assignment, a parameter list or a `for … of` head reads the
field `x.a` would read (a field the value does not track reads the whole
value's taint, a clean tracked sibling stays clean, a default joins in, and
a computed key reads the whole value). Anything else is disclosed, never assumed absent. Per file, one
runtime node outside that set marks the report `complete: false` with a lossy
`unsupported_construct` truncation row while supported paths in the same file
keep flowing. Disclosed today: classes, `this`, `super`, `new`, imports and
cross-module calls, spread, computed members, `switch`,
loops, `try`, `async`/`await`, generators, JSX/TSX, interface dispatch,
accessors, decorators and class fields. Type-only syntax (annotations, `as`,
aliases) is deliberately ignored and is not a loss.

The runtime set is closed: an unclassified runtime node falls into the
disclosure set, so a grammar addition cannot silently look like a clean
result. Disclosure is per file, so an unsupported construct in an unreachable
body also marks the file incomplete; it does not prove a supported finding
wrong.

JS/TS analysis needs a callable in the supplied graph for each function
body. The callbacks cgg mints for registrars and test blocks
(`handler_at_<line>`) count. A parsed definition without a matching graph
callable (for example, an anonymous callback stored in a variable) makes the report
`complete: false` with `missing_graph_callable`, once per affected file.
No callback body or invocation is invented. Module-level statements are
analyzed separately: a finding in the module body is attributed to
`$toplevel`, not to one of its declared functions.

Control flow is not path-sensitive, access paths are bounded to three
segments (a deeper path widens to its first field), unknown external calls
pass argument taint to their result, dynamic method fan-out is capped at 64
candidates, and closures, decorators and higher-order calls are inlined at
most three levels deep. Every run's report repeats these in `limitations`. A
clean report is not proof that no flow exists.

A Python method call cgg left without an edge may fan out to the in-tree
methods of its name (at most five) only where cgg could not tell the
receiver's type (it refused the site for the fan-out cap or as ambiguous,
or the receiver is untyped), and then only to a method of a class the
receiver's value is known to be: constructed from, annotated as, or typed
from a return within the traced flow (a call of a function that holds
such a site, with a class-typed argument, is inlined so the class reaches
it), declared by cgg's own refusal record, declared by the caller's class for
the `self` field it is read from (`self.repo = repo` with `repo: Repo`,
`self.repo: Repo`, `self.repo = Repo()`), or registered in the mapping
the receiver was loaded from. A declared class is followed even past the
five-candidate cap. An untyped parameter, an external call's
result (an ORM `query`), or a value derived from them reaches no in-tree
class by name. `--no-name-fanout` binds no call by name at all, to
measure what the fan-out contributes. JavaScript and TypeScript have no
name fan-out: their bodies use the graph's edges only. A call through a module, an external import or a typed receiver
none of whose in-tree classes defines the method (an inherited external
`save`) is an unknown call instead, unless the class defines `__getattr__`.
A constructor whose class's base chain leaves the tree stores what it hands
the outside base's `__init__` on the object, as a direct construction of
that base would: `super().__init__(*args, **kwargs)` or
`Base.__init__(self, data)`. Tuple and list targets bind element by element
(`NAME, FETCH = "x", lambda u: …`, nested too) when the right side is a
literal of the same length.

When a bounded abstraction fills, the tracer widens instead of dropping facts:
a parameter's label set merges into "anywhere in that parameter", a
summary's mutations and hits merge onto the root they hang from, and an
over-deep path keeps only its first field. Widening keeps the run sound and
lets large trees converge: without label widening, scrapy takes 81 s instead
of 31 s and jupyterhub 49 s instead of 26 s, and both reports are lossy. The
cost is spurious findings, chiefly through "mutated receiver" steps, where a
tainted field makes a wider part of the object look tainted; label widening
adds about a hundred such findings on each of those two trees. A report that
widened says so in `stats.truncations` (`lossy: false`), and the text report
marks those rows "findings may be spurious". Read such findings' traces before
acting on them.

The analysis engine was contributed by Vince Ovando (@cybersharkvin) as
cgg PR #29.

Licensed under Apache-2.0 or MIT, at your option.
