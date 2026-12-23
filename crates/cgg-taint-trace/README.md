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

A call selector may end in an argument filter: `?#N=REGEX` matches only
calls whose positional argument N (from 0; a method's receiver is not an
argument) is a string literal the regex matches, and `?NAME=REGEX` the
same for a keyword argument `NAME=` (Python; JavaScript has no keyword
arguments). Any other argument (a variable, an f-string with a field, a
template with `${…}`, a position after `*args` or `...spread`) or a
missing one never matches. A plain string, Python's implicit
concatenation `'a' 'b'` and a template without substitutions are
literals; escape sequences are read as written. It works on sources
(the call's result: a source taking one has no parameter port and no
`public:` prefix), sinks, sanitizers and rules-file `models`/`tito`
selectors, on the command line and in a rules file:

```bash
cgg-taint-trace graph.json \
  --source '^os\.getenv$@return?#0=^(QUERY_STRING|HTTP_.*)$' \
  --source '^os\.environ\.get$?#0=^(QUERY_STRING|HTTP_.*)$' \
  --sink '^open$'
```

selects `os.getenv("QUERY_STRING")` and never `os.getenv("HOME")`. The
filter starts at the first `?` followed by `#digits=` or a name and `=`;
any other `?` is regex text, and everything after the `=` is the
argument's regex.

`global:REGEX` selects reads (sources) or writes (sinks) of matching
access paths, written as the source spells them, up to three segments
after the root. A deeper path ends in `.*` in place of the rest: both
`cfg.a.b.c.d` and `cfg.a.b.c.d.e` are matched as `cfg.a.b.c.*`, so a
selector that names a fourth segment (`global:^cfg\.a\.b\.c\.d$`)
matches nothing, in every language. A path also matches where a selector
fits one of its prefixes. Index strings are spelled with double quotes,
an index that is no literal as `[*]`:
Python `os.environ["QUERY_STRING"]`, JavaScript and TypeScript
`process.env.QUERY_STRING` (a member read) and `process.env["X"]` (an
index read), so `global:^process\.env(\.|\[")(QUERY_STRING|HTTP_[A-Z_]*)"?\]?$`
selects both forms. `literal:REGEX` selects Python string literals
(sources) or string-building expressions whose literal text matches
(sinks). JavaScript and TypeScript calls are matched by the same
call-name selectors.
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

### SQL sinks

`--sink sql` is the SQL text of every call cgg labels as sending SQL (its
`sql-call:<library>` label): the rows of cgg's own table of database APIs
(`cgg_core::stdlib::SQL_TEXT_APIS`), read exactly as cgg reads them, in a
file that imports the library (an `execute` in a file importing no SQL
library is not a sink). Only the argument the API takes its text from is a
sink: `cur.execute(sql, params)` checks `sql`, `pool.query({ text, values })`
checks `text`, `knex.raw(sql, bindings)` checks `sql`, a procedure call
checks the procedure's name. Bound parameters are never a sink, and a
tagged template whose holes the library binds (`` prisma.$queryRaw`…${x}` ``,
`` sql`…${x}` ``) has no text argument at all, while
`$queryRawUnsafe(text)` does. A variable holding a statement object the
SQL library built (`stmt = select(T).where(T.id == x)`, `stmt = sa.delete(t)`,
and calls chained on such a variable) is not text either, so
`session.execute(stmt)` is no sink.

```bash
cgg-taint-trace graph.json --source 'request\.args\.get$' --sink sql
cgg-taint-trace graph.json --source 'request\.args\.get$' --sink sql:write,schema
```

Each call has cgg's statement groups (`read`, `write`, `schema`, `proc`,
`transaction`), read off the text's literal part, or, when the text is
built at run time, from the API function's name where its documentation
fixes it (`executemany` writes, `$queryRawUnsafe` reads), marked inferred.
`sql:<group>,…` keeps the calls holding one of the groups listed (an
inferred group counts); a call with no group (text computed with nothing
to read, `PRAGMA`, `SET`, a fragment) is a sink only under `sql` or
`sql:none`. `sql` alone takes every call. `sql` and `sql:…` are sinks only
(a source, sanitizer or model selector reading `sql` is a regex as
before, and a model selector may not name the SQL sink set); they take no
`@port` or `?` filter. A rules file names them the same way
(`"sinks": ["sql:write,schema"]`).

A finding at such a sink carries `sql`: `library` (as cgg's label names
it), `callee`, `groups` and `groups_inferred` (omitted when false), and its
`sink` step says which call it reached. Other findings carry no `sql`.
Before 0.20.1 `--sink sql` was the regex `sql` over call names.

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

The report (`-t json`) is a `cgg.taint.v1` document: `languages` (the
languages the run traced, in `python`, `javascript`, `typescript` order),
findings with their step-by-step trace, and `stats` saying whether the
fixed point converged
(`converged`), whether any bounded abstraction dropped facts (`complete`,
`truncations`), and `limitations` that lead with `INCOMPLETE:` or
`IMPRECISE:` when they apply. Each truncation keeps its authoritative
event count and, when a limit gave way, up to three `callables` and
example `sites` (`path`, `line`, `byte`) naming where. Both lists are
omitted when empty, and the text report says `callable: unknown` when the
cap fired outside any callable.

The report is deterministic: the same graph, sources and selectors give a
byte-identical report on every run, whatever worker count built the graph
(`tests/determinism.rs`). Where several graph callables settle on one
function body (a declaration wrapper and the function it holds, a Python
function holding a nested function of its own name), the callable whose own
span fits the body best, then the first in graph order, stands for it. A
JavaScript or TypeScript method declared without a body has none, and is
never analyzed as the function around it.

`stats.sliced_callables` counts the functions analyzed, not a component of
the call graph: those holding a source, what they call, and then only the
callers a source's data really reaches (returned, written into an argument
or the receiver, carried by a closure or a callable, or handed to a callback
the caller supplied), as long as a sink can still be met from there. A
caller that receives nothing is not analyzed. No limit is applied here, so
nothing is dropped for size.

Each trace step carries `operation`, in words, and `kind`, read off the
engine's own operation (`cgg_taint_trace::STEP_KINDS`):

| `kind` | The step |
| --- | --- |
| `source` | a selected source produced the value (call result, parameter, global, literal, receiver member, constructed object) |
| `argument` | the value was passed to a callee's parameter |
| `return` | the callee returned or yielded it |
| `call-return` | the caller received the callee's return |
| `response` | a request/response channel handed back the handler's reply |
| `mutation` | a callee wrote it into an argument or the receiver, or it was read from a field another method set or from a module global |
| `model` | a declared TITO model carried it |
| `template` | a template built elsewhere was interpolated |
| `constructor-store` | an out-of-tree base constructor stored it on the object |
| `sanitizer` | a sanitizer stopped it (sanitized flows only) |
| `sink` | it reached a selected sink |

A call hop (`argument`, `call-return`, `mutation`) also carries `binding`,
how the tracer found the callee: `graph` is an edge of cgg's graph at the
call; `name` is the tracer's own by-name method fan-out (an unresolved
method call bound to the in-tree methods of its name, see *Limits*) and
`registry` its callable-mapping inference (a local loaded from a dict of
functions), neither of which is in cgg's graph; `tracer` is its own
resolution of a function value, import or class with no edge at the call.
Other steps have no `binding`. A finding whose trace holds a `name` hop
rests on a guess cgg itself declined to make.

A `graph` hop also carries the edge's `confidence` (`high`, `medium`,
`low`) and, below `high`, `uncertain`: the cause cgg gives for its doubt,
as `-t json` writes it on the edge (`name-only` for a call bound by its
name alone, `candidates` for one of several callables of that name,
`guessed-type` for an inferred receiver type, …). A hop with
`uncertain: name-only` through an untyped receiver (`db.query(…).first()`
reaching an in-tree `first`) is as much a guess as a `name` hop.
`--skip-uncertain CAUSES` (comma-separated causes, or `all`) follows no
graph edge cgg marks with them, to measure what such edges contribute;
`stats.skipped_uncertain_edges` counts the edges left out.

### The certain-edges pass

The bounded abstractions (`types`, `inline_depth`, `inline_budget`,
`loop_passes`, … in `stats.truncations`) are shared by every flow of a
run, so a run that follows many uncertain edges can spend them on guessed
paths and drop a flow over certain ones. `--certain-pass`
(`TraceOptions::certain_pass`, cgg-py `certain_pass=`, cgg-node
`certainPass`; off by default) guards against that. With it, when the
first pass hits a lossy
cap the graph's edges can cause (every lossy cap but
`unsupported_construct` and `missing_graph_callable`, which a parse notes
before any pass) or its fixed point does not converge, cgg-taint-trace
runs the engine a second time over the edges cgg marks with no
uncertainty cause (`--skip-uncertain all`) and with no by-name method
fan-out (`--no-name-fanout`). The registry inference stays on in that
pass: it binds a call through evidence (a local loaded from a mapping of
callables the tree fills), not by name. The two passes' findings join:

- a flow both passes found is reported once, with the certain pass's
  trace;
- a flow only the first pass found keeps its trace;
- a flow only the certain pass found is added.

Two findings are one flow when their rule, `source` and `sink`
selectors, `callable`, `path`, `line` and source site (the trace's first
step: callable, path, line) agree; the trace between them is not part of
the key. The findings stay sorted as a single pass sorts them.

Every finding carries `certain_path`, with or without the pass: true
when every call hop of the flow, steps a long trace leaves out included,
is a `graph` edge with no `uncertain` cause or a `registry` or `tracer`
binding, never a `name` hop. A certain-pass finding always is.

Under `--certain-pass`, `stats.certain_pass` says what happened: `ran`,
and `reason` (`first-pass-incomplete`, `first-pass-complete`, or
`first-pass-certain` when the first pass already ran with
`--skip-uncertain all --no-name-fanout`). When it ran it also gives its
`findings`, `added_findings` (not found by the first pass),
`certain_traces` (found by both, reported with its trace),
`skipped_uncertain_edges`, `sliced_callables`, `iterations`,
`converged`, `complete` and its own `truncations`. `stats.truncations`,
`converged` and the other counts stay the first pass's, and
`stats.complete` is true only when the first pass was complete (and the
certain pass, if it ran, too): a flow through an uncertain edge the
first pass dropped stays missing. The text report adds one
`Certain-edges pass` line when it ran.

Without `--certain-pass` the run is the single pass of 0.19.5 and
earlier, and the report has no `stats.certain_pass`; the report equals 0.19.5's
apart from `certain_path`, at the same speed.
`--report-sanitized`'s run uses the first pass's edges only, so sanitized
flows are unchanged by the certain pass.

Running the second pass only when the first gave something up rests on a
claim checked over the 120 Python, JavaScript and TypeScript corpus repos
before 0.20.0: forced on the 30 runs whose first pass needed no second
(the hidden `--force-certain-pass`, for tests), the certain pass added no
finding. On the other 90 it added 640 findings in 22 repos (189 at sink
sites the first pass never reported, in 12 repos; the rest new source
sites for sinks it did), at +53% time on those 90 runs (+51% over all
120; the pass is why it is opt-in), and every finding of a
`--skip-uncertain all --no-name-fanout` run was in the `--certain-pass`
report. The source site is part
of a finding's identity, as it is inside one pass, but which source site
a pass reports for a sink depends on the order the engine meets them: a
`--skip-uncertain all` run reported 9 findings (2 repos) whose sink the
`--certain-pass` report holds under another source site.

`--list-languages` prints the languages cgg-taint-trace traces, one per
line, or a JSON array with `-t json` (`cgg_taint_trace::SUPPORTED_LANGUAGES`
in the library).

`--report-sanitized` adds `sanitized`: the flows a sanitizer stopped, each
with its rule, source, sink, the `sanitizer` selector that stopped it (the
first, when several lie on the path), `sanitizer_site` (`callable`,
`path`, `line`) and the trace, its `sanitizer` step included. It runs the
engine a second time with sanitizers marking what they stop instead of
dropping it; findings, stats and everything else come from the first run,
so they are byte-identical to a run without it. Without the flag the key
is absent. Use it to audit sanitizer models.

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

`TraceOptions::report_sanitized` is `--report-sanitized`.

`GraphSource::Graph` takes a graph straight from `cgg::analyze` without a
file in between. The same engine is in cgg's Python module
(`cgg.taint_trace(...)`, `Graph.taint_trace(...)`, `report_sanitized=`,
`cgg.taint_trace_languages()`) and Node module (`taintTraceJson(...)`,
`Graph.taintTraceJson(...)`, `reportSanitized`, `taintTraceLanguages()`).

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
a computed key reads the whole value). A conditional expression (`c ? a :
b`, and Python's `a if c else b`) is one of its branches: the condition is
evaluated but its taint never reaches the value, so `ok ? "yes" : "no"`
is clean whatever `ok` came from (explicit flows only, as elsewhere).
A `try` statement runs its body, its `catch` (which receives what the body
throws) and its `finally`; a `switch` runs its cases, falling through where
no `break` stops them. An awaited call of a function outside the tree
answers with what it was passed, but not with the options in an object
literal's fields (`await api.get({ timeout })`).
It also follows a function held by a variable (`const f = run`) or by an
object literal (`table.go(v)`), the callbacks of a promise's `then` and of
array methods (`forEach`, `map`, `filter`, `reduce`, …), `Promise.resolve`,
`Promise.all` and `new Promise(executor)`, each argument of a callback an
in-tree function calls (`cb(null, v)`), and `new K(…)` of an in-tree class:
its constructor runs on a fresh object, whose fields its methods, `get`
accessors and closures read through `this`.
Anything else is disclosed, never assumed absent. Per file, one
runtime node outside that set marks the report `complete: false` with a lossy
`unsupported_construct` truncation row while supported paths in the same file
keep flowing. Disclosed today (some of it is followed as said above, but not
all of it): classes, `this`, `super`, `new`, imports and cross-module calls,
spread, computed members, loops, `async`/`await`, generators, a branch without
braces (`if (x) return y`, `else if`; its assignments and calls may be read,
but not its `return` or an `else if` body),
JSX/TSX, interface dispatch, accessors, decorators and class fields. Type-only
syntax (annotations, `as`, aliases) is deliberately ignored and is not a loss.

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
No callable or invocation is invented for it: a source and a sink inside
such a callback are found as code of the function that writes it, and its
parameters are bound only where a call the tracer follows runs it.
Module-level statements are analyzed separately: a finding in the module body
is attributed to `$toplevel`, not to one of its declared functions.

A finding names one origin per source selector. Where two reads matched by
one selector meet at a sink, the first the analysis reached there is shown,
and which that is can change between versions; a selector that names the
other read alone reports it.

State read outside the function that sets it is followed in three places,
whatever order the functions run in: a module's global names (in Python also
through `from m import NAME`), the fields one method of a class assigns and
another method of the same class body reads, and functions stored under a key
of a Python module's mapping, by any module (`HANDLERS["go"] = deliver`; a
literal key calls that entry, any other key every entry). A field counts when
a method assigns it the value itself or a plain conversion of it
(`json.loads`, `JSON.parse`, `os.path.join`, …). An object that a constructor
or an unresolved call makes of the value (`self.db = create_engine(url)`,
`self.api = Client(url)`), or a member of one, does not: inside the function
that made it, it stays tainted, but other methods read it clean. Handing
`self` or `this` itself to a call does not carry what other methods left in
it. State is followed only over calls cgg is certain of, not over a method
matched by name alone. Not followed: fields a base class, a subclass or
another object sets, and a field set from a parameter whose value only some
other caller supplies.

In JavaScript and TypeScript, a tainted value that a method or a constructor
leaves in an object, or that is assigned three or more names deep
(`app.service.provider.template = v`), taints reads of that field. It does not
taint what else is read from the object (`app.get("other")`) or made of it. A
sink given the object itself is still reported.

Control flow is not path-sensitive, access paths are read to
three segments after the root (one built up across calls is bounded to four,
then widens to its first field), unknown external calls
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
name fan-out: their bodies use the graph's edges only. A call through a
module, an external import or a typed receiver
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
