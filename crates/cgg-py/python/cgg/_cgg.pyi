"""Type stubs for the compiled `cgg._cgg` extension module.

Editors read this file, not the compiled module, for hover help, so every
public class, function, method and property here carries a docstring. Each
one mirrors the Rust doc comment in `crates/cgg-py/src/lib.rs` that becomes
the runtime `__doc__`, and `crates/cgg-py/tests/test_stub_docs.py` keeps the
two identical: change the Rust comment, then copy it here.
"""

from __future__ import annotations

import os
from typing import Any, Literal, Sequence

__version__: str

Confidence = Literal["high", "medium", "low"]
NodeIds = Literal["short", "hash"]
OutputFormat = Literal["mermaid", "json", "dot", "graphml"]
Via = Literal[
    "direct",
    "dynamic",
    "reference",
    "property",
    "external",
    "stdlib",
    "ffi",
    "descriptor",
    "dispatch",
    "framework_entry",
]
Uncertainty = Literal[
    "guessed-type",
    "candidates",
    "overloads",
    "preprocessor",
    "name-only",
    "shared-include",
    "out-of-scope",
    "unreachable",
    "unknown",
]

class CggError(Exception):
    """Raised when a cgg analysis fails."""

class Callable:
    """A callable — function, method, closure, or a synthesized entry/exit
    node.
    """
    @property
    def id(self) -> int:
        """Content-derived id, stable across runs; not a positional index.
        `Edge.src` and `Edge.dst` hold these.
        """
    @property
    def qualified_name(self) -> str:
        """Qualified name, owner and module path included, as `filter=` matches
        it. Not unique: overloads and copies of one file can share it.
        """
    @property
    def simple_name(self) -> str:
        """The bare name, without owner or module path."""
    @property
    def kind(self) -> str:
        """`"function"`, `"method"`, `"constructor"`, `"destructor"`,
        `"closure"`, `"property"`, or `"group"` on a rolled-up graph.
        """
    @property
    def language(self) -> str:
        """Language id of the callable's file, as `languages()` lists it."""
    @property
    def file(self) -> int:
        """The owning file's id (match against `File.id`), not a path and not a
        positional index — ids are content hashes.
        """

    @property
    def start_line(self) -> int:
        """First line of the callable's span, 1-based and inclusive; see
        `decl_start_line` for where its decorators start.
        """
    @property
    def end_line(self) -> int:
        """Last line of the callable's span, 1-based and inclusive."""
    @property
    def decl_start_line(self) -> int:
        """First line of the declaration counting leading decorators,
        attributes and annotations; `start_line` when there are none.
        """
    @property
    def signature_hint(self) -> str:
        """A one-line preview of the signature; may be empty."""
    @property
    def visibility(self) -> str:
        """The visibility the language wrote (`"pub"`, `"public"`,
        `"internal"`), or `""` for the language's default.
        """
    @property
    def attributes(self) -> list[str]:
        """Attributes, decorators and annotations on the callable, as written
        (`"#[get]"`, `"@app.route"`, `"@Override"`).
        """
    @property
    def language_markers(self) -> list[str]:
        """The entries of `attributes` that are the language's own markers
        (`@Override`, `@staticmethod`, `#[derive]`, `override`, …), never a
        framework's or a library's (`cgg_core::stdlib::is_language_marker`).
        """
    @property
    def synthetic(self) -> bool:
        """True for nodes cgg minted rather than found in source: framework
        entries, external/stdlib exit nodes, derives, minted closures.
        """
    @property
    def synthetic_kind(self) -> str | None:
        """What a synthetic node is, `None` otherwise. `"closure"`,
        `"generated"`, `"module"` and `"toplevel"` are code in the tree
        with a real file and span; `"entry"`, `"exit"` and `"rollup"`
        stand for something outside it and have span `0`.
        """
    @property
    def unreferenced(self) -> Confidence | None:
        """Confidence band if cgg found no caller, else `None`.

        BEST EFFORT: a hypothesis, not a proof. It means cgg could not find
        a caller, which is not the same as there being none.
        """
    @property
    def rollup(self) -> RollupInfo | None:
        """Set when this node is a rolled-up group rather than a callable: a
        `RollupInfo` with `level`, `members`, `files`, `languages`,
        `internal_calls` and `unreferenced_members`. `None` on an ordinary
        graph; it exists only when the graph was rolled up (`rollup=` or
        `rollup_by=`).
        """
    @property
    def deleted(self) -> bool:
        """True for a callable the `since=` diff deleted: it is in the base
        revision, whose lines `start_line` and `end_line` are, and not in
        the analyzed tree. On a rolled-up graph, a group of such callables
        only.
        """

class RollupInfo:
    """What a rolled-up group node stands for. See `Callable.rollup`."""
    @property
    def level(self) -> str:
        """`"file"`, `"module"`, `"dir:2"`, ..."""
    @property
    def members(self) -> int:
        """Callables folded into this node."""
    @property
    def files(self) -> int:
        """Distinct source files they came from."""
    @property
    def languages(self) -> list[str]:
        """Language ids of the members."""
    @property
    def internal_calls(self) -> int:
        """Calls between two members, dropped rather than drawn as a
        self-loop.
        """
    @property
    def unreferenced_members(self) -> int:
        """Members the dead-code pass found no caller for."""
    @property
    def deleted_members(self) -> int:
        """Members the `since=` diff deleted."""

class Edge:
    """A call edge between two callables."""
    @property
    def src(self) -> int:
        """Id of the calling `Callable`."""
    @property
    def dst(self) -> int:
        """Id of the called `Callable`."""
    @property
    def site_line(self) -> int:
        """1-based line of the call site in the caller's file; `0` on a
        rolled-up edge, which has no single site.
        """
    @property
    def site_byte(self) -> int:
        """Byte offset of the call site in the caller's file; `0` on a
        rolled-up edge.
        """
    @property
    def confidence(self) -> Confidence:
        """`"high"`, `"medium"` or `"low"`."""
    @property
    def via(self) -> Via:
        """How the edge was established — `"direct"`, `"dynamic"`,
        `"reference"`, `"property"`, `"external"`, `"stdlib"`, `"ffi"`,
        `"descriptor"`, `"dispatch"`, `"framework_entry"`. Filter on this to
        keep only edges you trust.
        """
    @property
    def weight(self) -> int:
        """How many call sites this edge stands for. Always `1` unless the
        graph was rolled up, where one group-to-group edge folds many.
        """
    @property
    def uncertain(self) -> Uncertainty | None:
        """Why the edge is below `"high"`, when its resolver knows —
        `"guessed-type"`, `"candidates"`, `"overloads"`, `"preprocessor"`,
        `"name-only"`, `"shared-include"`, `"out-of-scope"` or
        `"unreachable"`, or `"unknown"` for a cause written by a
        newer cgg — else `None`.
        """
    @property
    def removed(self) -> bool:
        """True for a call the `since=` diff removed: made in the base
        revision, by or to a `deleted` callable. Its site is the base
        revision's.
        """

class File:
    """An analyzed source file."""
    @property
    def id(self) -> int:
        """Content-derived id; `Callable.file` holds it."""
    @property
    def path(self) -> str:
        """The path as walked, `/`-separated on every platform."""
    @property
    def language(self) -> str:
        """The language id the file was analyzed as."""
    @property
    def detected_via(self) -> str:
        """How the language was decided, as `<method>:<detail>`: `extension:`,
        `shebang:`, `filename:`, `content:`, `header-content:` or
        `header-heuristic:` (`"extension:py"`, `"shebang:python3"`).
        """
    @property
    def blake3(self) -> str:
        """BLAKE3 hash of the file's bytes, in hex."""
    @property
    def size_bytes(self) -> int:
        """File size in bytes."""
    @property
    def lines(self) -> int:
        """Line count."""
    @property
    def parse_status(self) -> str:
        """`"ok"` or `"error"`. `"error"` means tree-sitter recovered from a
        syntax error; the file still contributes what could be parsed.
        """

class Metrics:
    """Run-level counters.

    These describe the **whole analysis**, not the graph you got back, so
    on a filtered run `callables` legitimately exceeds
    `len(graph.callables)`.
    """
    @property
    def files_discovered(self) -> int:
        """Files the walk found."""
    @property
    def files_analyzed(self) -> int:
        """Files parsed and extracted."""
    @property
    def files_skipped(self) -> int:
        """Files skipped for any reason but a parse failure (ignored, binary,
        minified, too deep, no language).
        """
    @property
    def files_errored(self) -> int:
        """Files skipped because they could not be parsed."""
    @property
    def callables(self) -> int:
        """Callables in the whole analysis."""
    @property
    def edges(self) -> int:
        """Edges in the whole analysis."""
    @property
    def cross_file_edges(self) -> int:
        """Edges whose caller and callee are in different files."""
    @property
    def unresolved_calls(self) -> int:
        """Call sites no resolver bound."""
    @property
    def module_level_calls(self) -> int:
        """Calls written outside every callable that bound to one of the tree:
        no edge (`module_scope_calls` gives them one), and not unresolved."""
    @property
    def stdlib_calls(self) -> int:
        """Call sites into the language's standard library."""
    @property
    def external_calls(self) -> int:
        """Call sites into code outside the tree and outside the standard
        library.
        """
    @property
    def bytes_processed(self) -> int:
        """Source bytes read."""
    @property
    def wall_ms(self) -> float:
        """Wall-clock time of the analysis, in milliseconds."""

class Graph:
    """The result of an analysis.

    Attribute access materializes Python objects on first use and caches
    them; the renderers materialize nothing.
    """
    @property
    def callables(self) -> tuple[Callable, ...]:
        """Every callable, in analysis order."""
    @property
    def edges(self) -> tuple[Edge, ...]:
        """Every edge, in analysis order."""
    @property
    def files(self) -> tuple[File, ...]:
        """Every analyzed file."""
    @property
    def metrics(self) -> Metrics:
        """Run-level counters for the whole analysis (see `Metrics`)."""
    @property
    def notices(self) -> list[str]:
        """The diagnostics the CLI would have written to stderr, in order,
        without their trailing newlines.
        """
    @property
    def since_seeds(self) -> int | None:
        """How many qualified names `since=` selected: the callables the diff
        changed, and those it deleted unless `no_deleted`. `None` without
        `since=`.
        """
    @property
    def jobs(self) -> int:
        """Worker threads the analysis actually ran on."""
    @property
    def externals(self) -> dict[str, Any] | None:
        """The `externals=` inventory as a dict (the `cgg.externals.v1`
        document), or `None` when the analysis did not ask for one.
        """
    def externals_text(self) -> str | None:
        """The `externals=` inventory as the ranked text report the CLI
        prints, or `None` when the analysis did not ask for one.
        """
    @property
    def unreferenced(self) -> dict[str, Any] | None:
        """The `report_unreferenced=` findings as a dict (the
        `cgg.unreferenced.v1` document: `unreferenced`, the callables
        nothing points at and no root rule explains, and `explained`, those
        a root rule does, each `{qualified_name, path, start_line}` plus
        `root` when explained), or `None` when the analysis did not ask
        for them.
        """
    def unreferenced_text(self) -> str | None:
        """The `report_unreferenced=` findings as the text report the CLI
        writes in place of the graph, or `None` when the analysis did not
        ask for them.
        """
    def taint_trace(
        self,
        *,
        root: str | os.PathLike[str] | None = None,
        sources: list[str] | None = None,
        sinks: list[str] | None = None,
        sanitizers: list[str] | None = None,
        rules: str | os.PathLike[str] | None = None,
        rules_json: str | None = None,
        languages: list[str] | None = None,
        include_minified: bool = False,
        report_sanitized: bool = False,
        no_name_fanout: bool = False,
        skip_uncertain: list[str] | None = None,
        certain_pass: bool = False,
    ) -> dict[str, Any]:
        """Trace Python, JavaScript and TypeScript taint over this graph. The
        keywords are `cgg.taint_trace`'s, less `graph`, `graph_text` and
        `jobs`. The graph's paths are relative to `root`, by default the
        current directory, as they were for `analyze`. Returns
        `{"report": <cgg.taint.v1 dict>, "format": "in-memory",
        "notes": [...]}`.
        """
    def __len__(self) -> int: ...
    def to_mermaid(self, node_ids: NodeIds | None = ..., locations: bool = ...) -> str:
        """Mermaid `flowchart`. The default, and what agents read.

        Nodes are numbered `N0`, `N1`, … — the same default the CLI
        applies, because a mermaid id repeats on every edge that touches
        its node and this output is usually paying for context-window
        tokens. Pass `node_ids="hash"` for the content-derived base36 ids
        that `to_json()` carries, which is what you want if you are
        correlating the two or diffing diagrams across revisions.

        `locations=True` labels each arrow with the caller's file and
        every call's line (`src/lib.rs:42,88`). Off by default, so the
        string matches `cgg -t mermaid` with no extra flag. A rolled-up
        arrow keeps its `Nx` count: it has no single site.
        """
    def to_json(self) -> str:
        """The full graph as JSON — what `cgg -t json` writes, except the
        per-run timings (`parse_ms`, `wall_ms`), which differ between any
        two runs.
        """
    def to_dot(self, locations: bool = ...) -> str:
        """Graphviz DOT.

        `locations=True` labels each edge with the caller's file and the
        line of every call, the same text `--locations` puts on `-t dot`.
        """
    def to_graphml(self, locations: bool = ...) -> str:
        """GraphML, for Gephi / yEd / networkx.

        `locations=True` adds `site_file` and `site_line` on each edge
        that is one call in a real source file.
        """
    def to_dict(self) -> dict[str, Any]:
        """The graph as a plain `dict` — the escape hatch for anything the
        typed attributes omit. Goes through JSON rather than a hand-written
        converter so it cannot disagree with `to_json()`.
        """
    def callable(self, qualified_name: str) -> Callable | None:
        """The callable with this exact qualified name, or `None`."""
    def callers_of(self, target: Callable | str) -> list[Callable]:
        """Callables that call `target`, a qualified name or a `Callable`.

        `[]` for an unknown name — which is also what a real callable with
        no callers gives, so use `callable()` to tell them apart.
        """
    def callees_of(self, target: Callable | str) -> list[Callable]:
        """Callables that `target` calls. Same conventions as `callers_of`."""

def analyze(
    paths: str | os.PathLike[str] | Sequence[str | os.PathLike[str]],
    *,
    filter: Sequence[str] | None = ...,
    path_from: str | None = ...,
    path_to: str | None = ...,
    hops: int = ...,
    max_paths: int = ...,
    fanout_cap: int = ...,
    report_unreferenced: bool = ...,
    exclude_partial: Sequence[str] | None = ...,
    exclude_glob: Sequence[str] | None = ...,
    exclude_regex: Sequence[str] | None = ...,
    lang: Sequence[str] | None = ...,
    jobs: int = ...,
    ignore_file: str | os.PathLike[str] | None = ...,
    skip_minified: bool = ...,
    include_external: bool = ...,
    include_stdlib: bool = ...,
    dynamic_dispatch: bool = ...,
    reference_edges: bool = ...,
    guess_unique_names: bool = ...,
    entry_nodes: bool = ...,
    test_entries: bool = ...,
    include_tests: bool = ...,
    dead_code: bool = ...,
    dead_code_confidence: Confidence = ...,
    ignore_names: Sequence[str] | None = ...,
    ignore_attributes: Sequence[str] | None = ...,
    roots: str | os.PathLike[str] | None = ...,
    since: str | None = ...,
    no_deleted: bool = ...,
    rollup: str | None = ...,
    rollup_by: str | None = ...,
    rollup_format: OutputFormat = ...,
    node_ids: NodeIds | None = ...,
    locations: bool = ...,
    from_graph: str | os.PathLike[str] | None = ...,
    externals: bool | str | Sequence[str] | None = ...,
    allow_dirs: Sequence[str] | None = ...,
    module_scope_calls: bool = ...,
    property_edges: bool = ...,
    shared_state_edges: bool = ...,
    timeout: float | None = ...,
) -> Graph:
    """Analyze one or more source trees and return the call graph.

    Mirrors the CLI's analysis flags, with two renames: `entry_nodes=True`
    rather than `--no-entry-nodes` and `test_entries=True` rather than
    `--no-test-entries`. Same defaults, no double negatives. Not exposed:
    `--write-roots`, `--why-live`, `--framework-coverage` and `--profile`.

    `rollup` and `rollup_by` take the same strings the CLI does
    (`rollup="100k"`, `rollup_by="file"`), and `rollup_format` names the
    renderer the budget is measured against — a graph is far larger as
    JSON than as mermaid, so a budget without a format is meaningless.

    `from_graph` replays a document written by an earlier `-t json` run
    instead of analyzing source. It takes no paths, so pass an empty list:
    `analyze([], from_graph="graph.json", rollup_by="module")`.

    Keywords, each the CLI flag of the same name (defaults in brackets):

    - `filter` (`--filter`, none): regexes, or `glob:` patterns, naming
      the callables to keep; `hops` sets how far around them.
    - `path_from`, `path_to` (none): one shortest call path between two
      callables, its own query; refused alongside `filter`, `since`,
      `hops`, `max_paths` or `report_unreferenced`.
    - `hops` (`-n`, `-1`): neighbourhood depth around each match; `-1`
      keeps the whole graph, `0` enumerates full call paths. Entry and
      exit nodes near a match are shown but not walked through.
    - `max_paths` (`1000`): path cap per match when `hops=0`.
    - `fanout_cap` (`5`): most same-named candidates a duck-typed call may
      fan out to before it is dropped; `0` never guesses.
    - `report_unreferenced` (`False`): list the callables nothing points
      at (one edge deep, no cascade); read the list with
      `Graph.unreferenced` or `Graph.unreferenced_text()`. The graph is
      unchanged.
    - `exclude_partial`, `exclude_glob`, `exclude_regex` (none): drop
      callables whose qualified name matches.
    - `lang` (all): language ids to analyze.
    - `jobs` (`0`): worker threads; `0` is half the physical cores.
    - `timeout` (none; no CLI flag): seconds after which the run stops,
      frees its threads and raises `CggError`. Checked between files and
      steps, so it can overshoot by the one it is in.
    - `ignore_file` (none): an extra gitignore-syntax file.
    - `skip_minified` (`False`): skip minified JS/CSS.
    - `allow_dirs` (none): names to take off the built-in deny list
      (`vendor`, `build`, …; `--allow-dir`).
    - `include_external`, `include_stdlib` (`False`): add leaf nodes for
      calls into third-party code and the standard library.
    - `dynamic_dispatch`, `reference_edges`, `guess_unique_names`,
      `module_scope_calls`, `property_edges`, `shared_state_edges`
      (`False`): the opt-in edge kinds.
    - `entry_nodes`, `test_entries` (`True`): mint `<framework-entry>` and
      test-harness nodes.
    - `dead_code` (`False`): mark callables with no caller
      (`Callable.unreferenced`); `dead_code_confidence` (`"high"`) is the
      lowest band marked, and `include_tests`, `ignore_names`,
      `ignore_attributes` and `roots` shape the findings.
    - `since` (none): a git revspec whose changed callables join `filter`.
      The graph is empty when it changed none and `filter` is not given;
      `Graph.since_seeds` counts them.
      Those the diff deleted are in the graph too, `Callable.deleted`, with
      the calls to and from them `Edge.removed`.
    - `no_deleted` (`False`): leave out what the `since` diff deleted.
    - `rollup` (none), `rollup_by` (none), `rollup_format` (`"mermaid"`),
      `node_ids` (none), `locations` (`False`): see above; `node_ids` and
      `locations` matter here only for the rollup budget, and the renderers
      take them again.
    - `from_graph` (none): see above.
    - `externals` (none): `True`, `"all"`, `"process,native"` or a list of
      kinds; read the inventory with `Graph.externals`. It covers the
      whole tree whatever `filter` or `since` keep, and names each
      library's callers by callable id, written `"C"` and the id in base 36.
    """

def languages() -> list[str]:
    """The language ids cgg can analyze, sorted. Read off the registry."""

def taint_trace_languages() -> list[str]:
    """The language ids `taint_trace` traces (`cgg_taint_trace::SUPPORTED_LANGUAGES`)."""

def taint_trace(
    graph: str | os.PathLike[str] | None = None,
    *,
    graph_text: str | None = None,
    root: str | os.PathLike[str] | None = None,
    sources: list[str] | None = None,
    sinks: list[str] | None = None,
    sanitizers: list[str] | None = None,
    rules: str | os.PathLike[str] | None = None,
    rules_json: str | None = None,
    jobs: int = 0,
    languages: list[str] | None = None,
    include_minified: bool = False,
    report_sanitized: bool = False,
    no_name_fanout: bool = False,
    skip_uncertain: list[str] | None = None,
    certain_pass: bool = False,
) -> dict[str, Any]:
    """Trace Python, JavaScript and TypeScript taint over a graph cgg saved
    (`-t json` or mermaid). `languages` keeps only the languages named
    (`taint_trace_languages()` lists them); minified JavaScript is skipped
    unless `include_minified`. `report_sanitized` adds the flows a
    sanitizer stopped as `report["sanitized"]`. `no_name_fanout` binds no
    Python method call by name alone; `skip_uncertain` follows no graph edge
    cgg marks with one of the uncertainty causes named (`"name-only"`,
    `"candidates"`, … or `"all"`). A `graph` step carries the edge's
    `confidence` and, below `high`, `uncertain`; each finding's
    `certain_path` says whether its flow used only certain edges.
    `certain_pass` opts in to a second pass over certain edges only, run
    when the first hits a lossy cap or does not converge, adding the flows
    the caps cost (`report["stats"]["certain_pass"]`).

    `graph` is the file's path; pass `graph_text` instead for its text.
    `root` is the directory the graph's paths are relative to (the
    directory cgg ran in), or for mermaid the tree to reanalyze. Returns
    `{"report": <cgg.taint.v1 dict>, "format": "json"|"mermaid",
    "notes": [...]}`. The same engine as the `cgg-taint-trace` binary.

    A sink `"sql"` (or `"sql:write,schema"`, a statement-group list) is the
    SQL text argument of every call cgg labels as sending SQL; such a
    finding carries `"sql"` (`library`, `callee`, `groups`,
    `groups_inferred`).
    """
