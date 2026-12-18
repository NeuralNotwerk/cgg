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


JS_APP = """\
const { exec } = require('child_process');

function handler(req) {
  exec(req.query.cmd);
}
module.exports = { handler };
"""

JS_SOURCES = [r"handler$@req"]
JS_SINKS = [r"exec$@#0"]


def test_languages_keeps_only_the_named_languages(tree: Path) -> None:
    (tree / "app.js").write_text(JS_APP)
    g = cgg.analyze([str(tree)])
    sources = SOURCES + JS_SOURCES
    sinks = SINKS + JS_SINKS
    both = g.taint_trace(sources=sources, sinks=sinks)["report"]
    assert both["language"] == "mixed"
    assert len(both["findings"]) == 2
    python = g.taint_trace(sources=sources, sinks=sinks, languages=["python"])["report"]
    assert python["language"] == "python"
    assert len(python["findings"]) == 1
    assert python["stats"]["skipped_language_files"] == 1
    with pytest.raises(cgg.CggError, match="unknown taint language"):
        g.taint_trace(sources=sources, sinks=sinks, languages=["cobol"])


def test_minified_javascript_is_skipped_unless_included(tree: Path) -> None:
    (tree / "app.min.js").write_text(JS_APP)
    g = cgg.analyze([str(tree)])
    skipped = g.taint_trace(sources=JS_SOURCES, sinks=JS_SINKS)["report"]
    assert skipped["findings"] == []
    assert skipped["stats"]["skipped_minified_files"] == 1
    included = g.taint_trace(sources=JS_SOURCES, sinks=JS_SINKS, include_minified=True)[
        "report"
    ]
    assert len(included["findings"]) == 1


FANOUT_APP = """\
def source(): return 'x'
def sink(v): pass
class Loader:
    def all(self, x): sink(x)
class Other:
    def all(self, x): pass
def run(mgr, x):
    mgr.all(x)
def drive():
    run(Loader(), source())
"""


def test_name_fanout_can_be_turned_off(tmp_path: Path) -> None:
    (tmp_path / "a.py").write_text(FANOUT_APP)
    g = cgg.analyze([str(tmp_path)])
    opts = {"sources": [r"source$@return"], "sinks": [r"sink$@#0"]}
    on = g.taint_trace(**opts)["report"]
    assert [f["callable"].rsplit(".", 1)[-1] for f in on["findings"]] == ["drive"]
    off = g.taint_trace(**opts, no_name_fanout=True)["report"]
    assert off["findings"] == []
