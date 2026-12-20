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

const JS_APP = `const { exec } = require('child_process');

function handler(req) {
  exec(req.query.cmd);
}
module.exports = { handler };
`;
const JS_OPTS = { sources: ["handler$@req"], sinks: ["exec$@#0"] };

test("languages keeps only the named languages", () => {
  const dir = tree();
  fs.writeFileSync(path.join(dir, "app.js"), JS_APP);
  const g = cgg.analyzeSync(dir);
  const opts = {
    sources: [...OPTS.sources, ...JS_OPTS.sources],
    sinks: [...OPTS.sinks, ...JS_OPTS.sinks],
  };
  const both = JSON.parse(g.taintTraceJson(opts)).report;
  assert.strictEqual(both.language, "mixed");
  assert.strictEqual(both.findings.length, 2);
  const python = JSON.parse(g.taintTraceJson({ ...opts, languages: ["python"] })).report;
  assert.strictEqual(python.language, "python");
  assert.strictEqual(python.findings.length, 1);
  assert.strictEqual(python.stats.skipped_language_files, 1);
  assert.throws(() => g.taintTraceJson({ ...opts, languages: ["cobol"] }), /unknown taint language/);
});

test("minified JavaScript is skipped unless included", () => {
  const dir = tree();
  fs.writeFileSync(path.join(dir, "app.min.js"), JS_APP);
  const g = cgg.analyzeSync(dir);
  const skipped = JSON.parse(g.taintTraceJson(JS_OPTS)).report;
  assert.strictEqual(skipped.findings.length, 0);
  assert.strictEqual(skipped.stats.skipped_minified_files, 1);
  const included = JSON.parse(g.taintTraceJson({ ...JS_OPTS, includeMinified: true })).report;
  assert.strictEqual(included.findings.length, 1);
});

test("taintTraceLanguages, report languages and step kinds", () => {
  assert.deepStrictEqual(cgg.taintTraceLanguages(), ["python", "javascript", "typescript"]);
  const dir = tree();
  fs.writeFileSync(path.join(dir, "app.js"), JS_APP);
  const report = JSON.parse(cgg.analyzeSync(dir).taintTraceJson(OPTS)).report;
  assert.deepStrictEqual(report.languages, ["python", "javascript"]);
  const kinds = report.findings[0].trace.map((step) => step.kind);
  assert.strictEqual(kinds[0], "source");
  assert.strictEqual(kinds[kinds.length - 1], "sink");
});

test("literal argument filters and reportSanitized", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(
    path.join(dir, "app.js"),
    "function cgi() {\n  sink(getenv('QUERY_STRING'));\n}\n" +
      "function home() {\n  sink(getenv('HOME'));\n}\n" +
      "function cleaned() {\n  sink(clean(getenv('QUERY_STRING')));\n}\n",
  );
  const g = cgg.analyzeSync(dir);
  const opts = {
    root: dir,
    sources: ["^getenv$?#0=^QUERY_STRING$"],
    sinks: ["^sink$"],
    sanitizers: ["^clean$"],
  };
  const plain = JSON.parse(g.taintTraceJson(opts)).report;
  assert.deepStrictEqual(plain.findings.map((f) => f.callable), ["cgi"]);
  assert.strictEqual(plain.sanitized, undefined);
  const asked = JSON.parse(g.taintTraceJson({ ...opts, reportSanitized: true })).report;
  const sanitized = asked.sanitized;
  delete asked.sanitized;
  assert.deepStrictEqual(asked, plain);
  assert.deepStrictEqual(sanitized.map((f) => f.callable), ["cleaned"]);
  assert.strictEqual(sanitized[0].sanitizer, "^clean$");
});

const FANOUT_APP = `def source(): return 'x'
def sink(v): pass
class Loader:
    def all(self, x): sink(x)
class Other:
    def all(self, x): pass
def run(mgr, x):
    mgr.all(x)
def drive():
    run(Loader(), source())
`;

test("noNameFanout turns the by-name method fan-out off", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(path.join(dir, "a.py"), FANOUT_APP);
  const g = cgg.analyzeSync(dir);
  const opts = { sources: ["source$@return"], sinks: ["sink$@#0"] };
  const on = JSON.parse(g.taintTraceJson(opts)).report;
  assert.strictEqual(on.findings.length, 1);
  assert.ok(on.findings[0].callable.endsWith("drive"));
  const off = JSON.parse(g.taintTraceJson({ ...opts, noNameFanout: true })).report;
  assert.strictEqual(off.findings.length, 0);
});

test("graph hops carry the edge's grade; skipUncertain leaves guessed edges out", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(
    path.join(dir, "plugins.py"),
    'import os\nclass Manager:\n    def first(self, name):\n        return os.system("run " + name)\n',
  );
  fs.writeFileSync(
    path.join(dir, "views.py"),
    "from plugins import Manager\ndef source(): return 'x'\ndef query(db):\n    name = source()\n    return db.filter(name).first(name)\n",
  );
  const g = cgg.analyzeSync(dir);
  const opts = { root: dir, sources: ["source$@return"], sinks: ["^os\\.system$@*"] };
  const report = JSON.parse(g.taintTraceJson(opts)).report;
  const hop = report.findings[0].trace.find((s) => s.kind === "argument");
  assert.deepStrictEqual([hop.binding, hop.confidence, hop.uncertain], ["graph", "medium", "name-only"]);
  const skipped = JSON.parse(g.taintTraceJson({ ...opts, skipUncertain: ["name-only"] })).report;
  assert.deepStrictEqual(skipped.findings, []);
  assert.strictEqual(skipped.stats.skipped_uncertain_edges, 1);
});

test("certainPass opts in to the certain-edges pass", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(
    path.join(dir, "plugins.py"),
    'import os\nclass Manager:\n    def first(self, name):\n        return os.system("run " + name)\n',
  );
  fs.writeFileSync(
    path.join(dir, "views.py"),
    "from plugins import Manager\ndef source(): return 'x'\ndef query(db):\n    name = source()\n    return db.filter(name).first(name)\n",
  );
  const g = cgg.analyzeSync(dir);
  const opts = { root: dir, sources: ["source$@return"], sinks: ["^os\\.system$@*"] };
  const report = JSON.parse(g.taintTraceJson(opts)).report;
  assert.strictEqual(report.stats.certain_pass, undefined);
  assert.strictEqual(report.findings[0].certain_path, false);
  const opted = JSON.parse(g.taintTraceJson({ ...opts, certainPass: true })).report;
  assert.deepStrictEqual(opted.stats.certain_pass, { ran: false, reason: "first-pass-complete" });
  assert.deepStrictEqual(opted.findings, report.findings);
});

test("sql sinks select the SQL text of labelled calls by statement group", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-taint-"));
  fs.writeFileSync(
    path.join(dir, "db.py"),
    'import sqlite3\nfrom flask import request\n\ndef handler(cur):\n    q = request.args.get("q")\n    cur.execute("DELETE FROM t WHERE id = " + q)\n    cur.execute("SELECT * FROM t WHERE id = ?", (q,))\n',
  );
  const g = cgg.analyzeSync(dir);
  const every = JSON.parse(g.taintTraceJson({ sources: OPTS.sources, sinks: ["sql"] })).report;
  assert.strictEqual(every.findings.length, 1);
  assert.deepStrictEqual(every.findings[0].sql, {
    library: "sqlite3",
    callee: "execute",
    groups: ["write"],
  });
  const reads = JSON.parse(g.taintTraceJson({ sources: OPTS.sources, sinks: ["sql:read"] })).report;
  assert.deepStrictEqual(reads.findings, []);
});
