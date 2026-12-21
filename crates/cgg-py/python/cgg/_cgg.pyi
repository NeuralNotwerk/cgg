"""Type stubs for the compiled `cgg._cgg` extension module.

Signatures only. The prose lives in `cgg/__init__.py`, `crates/cgg-py/README.md`
and the Rust doc comments; a fourth copy here would just be a fourth thing to
keep in step.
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

class CggError(Exception): ...

class Callable:
    @property
    def id(self) -> int: ...
    @property
    def qualified_name(self) -> str: ...
    @property
    def simple_name(self) -> str: ...
    @property
    def kind(self) -> str: ...
    @property
    def language(self) -> str: ...
    @property
    def file(self) -> int:
        """The owning file's id (match against `File.id`), not a path
        and not a positional index — ids are content hashes."""

    @property
    def start_line(self) -> int: ...
    @property
    def end_line(self) -> int: ...
    @property
    def decl_start_line(self) -> int:
        """First line of the declaration counting leading decorators,
        attributes and annotations; ``start_line`` when there are none."""
    @property
    def signature_hint(self) -> str: ...
    @property
    def visibility(self) -> str: ...
    @property
    def attributes(self) -> list[str]: ...
    @property
    def language_markers(self) -> list[str]:
        """The entries of ``attributes`` that are the language's own
        markers (``@Override``, ``@staticmethod``, ``#[derive(...)]``),
        never a framework's or a library's."""
    @property
    def synthetic(self) -> bool: ...
    @property
    def synthetic_kind(self) -> str | None:
        """What a synthetic node is: ``"closure"``, ``"generated"``,
        ``"module"`` or ``"toplevel"`` (code in the tree, real span), or
        ``"entry"``, ``"exit"`` or ``"rollup"`` (a stand-in, span 0).
        ``None`` when the node is not synthetic."""
    @property
    def unreferenced(self) -> Confidence | None:
        """Set if cgg found no caller. BEST EFFORT — a hypothesis, not a proof."""
    @property
    def rollup(self) -> RollupInfo | None:
        """Set when this node is a rolled-up group; ``None`` otherwise."""

class RollupInfo:
    @property
    def level(self) -> str: ...
    @property
    def members(self) -> int: ...
    @property
    def files(self) -> int: ...
    @property
    def languages(self) -> list[str]: ...
    @property
    def internal_calls(self) -> int: ...
    @property
    def unreferenced_members(self) -> int: ...

class Edge:
    @property
    def src(self) -> int: ...
    @property
    def dst(self) -> int: ...
    @property
    def site_line(self) -> int: ...
    @property
    def site_byte(self) -> int: ...
    @property
    def confidence(self) -> Confidence: ...
    @property
    def via(self) -> Via: ...
    @property
    def weight(self) -> int: ...
    @property
    def uncertain(self) -> Uncertainty | None: ...

class File:
    @property
    def id(self) -> int: ...
    @property
    def path(self) -> str: ...
    @property
    def language(self) -> str: ...
    @property
    def detected_via(self) -> str: ...
    @property
    def blake3(self) -> str: ...
    @property
    def size_bytes(self) -> int: ...
    @property
    def lines(self) -> int: ...
    @property
    def parse_status(self) -> str: ...

class Metrics:
    @property
    def files_discovered(self) -> int: ...
    @property
    def files_analyzed(self) -> int: ...
    @property
    def files_skipped(self) -> int: ...
    @property
    def files_errored(self) -> int: ...
    @property
    def callables(self) -> int: ...
    @property
    def edges(self) -> int: ...
    @property
    def cross_file_edges(self) -> int: ...
    @property
    def unresolved_calls(self) -> int: ...
    @property
    def stdlib_calls(self) -> int: ...
    @property
    def external_calls(self) -> int: ...
    @property
    def bytes_processed(self) -> int: ...
    @property
    def wall_ms(self) -> float: ...

class Graph:
    @property
    def callables(self) -> tuple[Callable, ...]: ...
    @property
    def edges(self) -> tuple[Edge, ...]: ...
    @property
    def files(self) -> tuple[File, ...]: ...
    @property
    def metrics(self) -> Metrics: ...
    @property
    def notices(self) -> list[str]: ...
    @property
    def jobs(self) -> int: ...
    @property
    def externals(self) -> dict[str, Any] | None: ...
    def externals_text(self) -> str | None: ...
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
        """Trace Python, JavaScript and TypeScript taint over this graph. Returns ``{"report": <cgg.taint.v1>,
        "format": "in-memory", "notes": [...]}``."""
    def __len__(self) -> int: ...
    def to_mermaid(self, node_ids: NodeIds | None = ..., locations: bool = ...) -> str: ...
    def to_json(self) -> str: ...
    def to_dot(self, locations: bool = ...) -> str: ...
    def to_graphml(self, locations: bool = ...) -> str: ...
    def to_dict(self) -> dict[str, Any]: ...
    def callable(self, qualified_name: str) -> Callable | None: ...
    def callers_of(self, target: Callable | str) -> list[Callable]: ...
    def callees_of(self, target: Callable | str) -> list[Callable]: ...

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
) -> Graph:
    """Raises CggError if the analysis fails, ValueError on a bad argument."""

def languages() -> list[str]: ...
def taint_trace_languages() -> list[str]:
    """The languages ``taint_trace`` traces: ``["python", "javascript",
    "typescript"]``."""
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
    (``-t json`` or mermaid). ``languages`` keeps only the languages named
    (``"python"``, ``"javascript"``, ``"typescript"``); minified JavaScript
    is skipped unless ``include_minified``; ``report_sanitized`` adds the
    flows a sanitizer stopped as ``report["sanitized"]``; ``no_name_fanout``
    binds no Python method call by name alone; ``skip_uncertain`` follows
    no graph edge cgg marks with one of the uncertainty causes named
    (``"name-only"``, ``"candidates"``, … or ``"all"``). A ``graph`` step
    carries the edge's ``confidence`` and, below ``high``, ``uncertain``.
    Each finding's ``certain_path`` says whether its flow used only certain
    edges. ``certain_pass`` opts in to a second pass over certain edges only
    when the first hits a lossy cap or does not converge, adding the flows
    the caps cost (``report["stats"]["certain_pass"]``). Returns ``{"report": <cgg.taint.v1>,
    "format": "json" | "mermaid", "notes": [...]}``. The engine of the ``cgg-taint-trace`` binary."""
