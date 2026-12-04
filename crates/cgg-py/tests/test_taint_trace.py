"""`cgg.taint_trace` and `Graph.taint_trace`: the cgg-taint-trace engine."""

from __future__ import annotations

from pathlib import Path

import cgg
import pytest

APP = """\
from flask import request

def run_query(cur, q):
    cur.execute(q)

def handler(cur):
    name = request.args.get("name")
    run_query(cur, "select " + name)
"""

SOURCES = [r"request\.args\.get$"]
SINKS = [r"execute$@#0"]


@pytest.fixture
def tree(tmp_path: Path) -> Path:
    (tmp_path / "app.py").write_text(APP)
    return tmp_path


def test_graph_method_traces_the_flow(tree: Path) -> None:
    g = cgg.analyze([str(tree)])
    out = g.taint_trace(sources=SOURCES, sinks=SINKS)
    assert out["format"] == "in-memory"
    report = out["report"]
    assert report["schema"] == "cgg.taint.v1"
    assert len(report["findings"]) == 1
    assert report["findings"][0]["callable"].endswith("handler")


def test_saved_json_and_mermaid_graphs_trace_the_same(tree: Path) -> None:
    g = cgg.analyze([str(tree)])
    saved = tree / "graph.json"
    saved.write_text(g.to_json())
    by_json = cgg.taint_trace(str(saved), sources=SOURCES, sinks=SINKS)
    by_mermaid = cgg.taint_trace(
        graph_text=g.to_mermaid(), root=str(tree), sources=SOURCES, sinks=SINKS
    )
    assert by_json["format"] == "json"
    assert by_mermaid["format"] == "mermaid"
    assert len(by_json["report"]["findings"]) == 1
    assert len(by_mermaid["report"]["findings"]) == 1


def test_half_specified_rules_are_errors(tree: Path) -> None:
    g = cgg.analyze([str(tree)])
    with pytest.raises(cgg.CggError, match="source and one sink"):
        g.taint_trace(sources=SOURCES)
    with pytest.raises(ValueError):
        cgg.taint_trace()
