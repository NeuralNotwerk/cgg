// taintTraceJson and Graph.taintTraceJson: the cgg-taint-trace engine.

const test = require("node:test");
const assert = require("node:assert");
const fs = require("node:fs");
const os = require("node:os");
const path = require("node:path");

const cgg = require("../index.js");

const APP = `from flask import request

def run_query(cur, q):
    cur.execute(q)

def handler(cur):
    name = request.args.get("name")
    run_query(cur, "select " + name)
`;
const OPTS = { sources: ["request\\.args\\.get$"], sinks: ["execute$@#0"] };

function tree() {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(path.join(dir, "app.py"), APP);
  return dir;
}

test("Graph.taintTraceJson traces the flow", () => {
  const g = cgg.analyzeSync(tree());
  const out = JSON.parse(g.taintTraceJson(OPTS));
  assert.strictEqual(out.format, "in-memory");
  assert.strictEqual(out.report.schema, "cgg.taint.v1");
  assert.strictEqual(out.report.findings.length, 1);
});

test("saved JSON and mermaid graphs trace the same flow", () => {
  const dir = tree();
  const g = cgg.analyzeSync(dir);
  const saved = path.join(dir, "graph.json");
  fs.writeFileSync(saved, g.toJson());
  const byJson = JSON.parse(cgg.taintTraceJson(saved, OPTS));
  const byMermaid = JSON.parse(
    cgg.taintTraceJson(null, { ...OPTS, root: dir, graphText: g.toMermaid() }),
  );
  assert.strictEqual(byJson.format, "json");
  assert.strictEqual(byMermaid.format, "mermaid");
  assert.strictEqual(byJson.report.findings.length, 1);
  assert.strictEqual(byMermaid.report.findings.length, 1);
});

test("half-specified rules are errors", () => {
  const g = cgg.analyzeSync(tree());
  assert.throws(() => g.taintTraceJson({ sources: OPTS.sources }), /source and one sink/);
  assert.throws(() => cgg.taintTraceJson(null, {}), /exactly one/);
});
