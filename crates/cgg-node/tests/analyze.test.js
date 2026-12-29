// Tests for the Node bindings.
//
// Run with `node --test tests/` after `npm run build`. Uses node:test so
// there is no test-framework dependency to keep current.
//
// The bar these hold is the one `crates/cgg-py/tests` holds: the module
// must agree with the binary byte for byte. A binding that analyses
// *nearly* the same graph as the CLI is worse than no binding, because
// the disagreement is invisible until someone acts on it.

const test = require("node:test");
const assert = require("node:assert");
const { execFileSync } = require("node:child_process");
const path = require("node:path");
const fs = require("node:fs");

const cgg = require("../index.js");

const REPO = path.resolve(__dirname, "../../..");
const TREE = path.join(REPO, "crates/cgg-walk");
// `cgg-walk` is one file, so every level folds it to a single node with
// no edges left. Rollup assertions need a tree with cross-file calls.
const MULTI = path.join(REPO, "crates/cgg");
// Set by CI, and by scripts/publish-node.sh, to the binary built from
// this same commit. Parity against a *different* build proves nothing.
const BIN = process.env.CGG_BIN || path.join(REPO, "target/release/cgg");

const haveBin = fs.existsSync(BIN);
// `-t json` and the audit sidecar embed per-file parse timings, so they
// differ between any two runs. Everything else is byte-identical.
const stripMs = (s) => s.replace(/"[a-z_]*ms":\s*[0-9.]+/g, '"ms":X');
const cli = (args) =>
  execFileSync(BIN, args, { maxBuffer: 1 << 28 }).toString();

test("version matches the crate", () => {
  assert.match(cgg.version(), /^\d+\.\d+\.\d+$/);
});

test("languages() lists every plugin", () => {
  const langs = cgg.languages();
  assert.ok(langs.length >= 46, `expected >= 46 languages, got ${langs.length}`);
  assert.ok(langs.includes("rust") && langs.includes("python"));
  assert.strictEqual(new Set(langs).size, langs.length, "duplicate language id");
});

test("analyze() resolves to a graph", async () => {
  const g = await cgg.analyze(TREE);
  assert.ok(g.callableCount > 0);
  assert.strictEqual(g.callables.length, g.callableCount);
  assert.ok(g.edges.length > 0);
  assert.ok(g.files.length > 0);
});

test("analyzeSync() agrees with analyze()", async () => {
  const a = await cgg.analyze(TREE);
  const b = cgg.analyzeSync(TREE);
  assert.strictEqual(a.toMermaid(), b.toMermaid());
});

test("accepts one path or several", async () => {
  const one = await cgg.analyze(TREE);
  const many = await cgg.analyze([TREE, path.join(REPO, "crates/cgg-format")]);
  assert.ok(many.callableCount > one.callableCount);
});

test("callables and edges carry the documented shape", async () => {
  const g = await cgg.analyze(TREE);
  const c = g.callables[0];
  for (const k of ["id", "qualifiedName", "simpleName", "kind", "language",
                   "file", "startLine", "endLine", "visibility", "synthetic"]) {
    assert.ok(k in c, `callable missing ${k}`);
  }
  // The field names mirror the Python module deliberately.
  const e = g.edges[0];
  for (const k of ["src", "dst", "siteLine", "siteByte", "confidence", "via", "weight"]) {
    assert.ok(k in e, `edge missing ${k}`);
  }
  assert.ok(["high", "medium", "low"].includes(e.confidence));
  for (const edge of g.edges) {
    assert.ok(edge.uncertain === undefined || typeof edge.uncertain === "string");
    if (edge.confidence === "high") {
      assert.strictEqual(edge.uncertain, undefined, "high edge carries a cause");
    }
  }
  // Ids are content-derived hashes now, not positional indices, so
  // membership in the file list is what's checkable — not a range.
  assert.ok(
    g.files.some((f) => f.id === c.file),
    "callable's file id does not match any analyzed file",
  );
  // Not a debug-formatted string: 0.6.2 briefly shipped `"\"pub\""`.
  assert.ok(!c.visibility.includes('"'), `visibility is quoted: ${c.visibility}`);
});

test("a rolled-up graph carries its group metadata", async () => {
  // REGRESSION: the option keywords reached the pipeline but `rollup`
  // was never added to the JS `Callable`, so Node could ask for a
  // rollup and not see that it got one. The `weight` on a folded edge —
  // the call count the fold exists to preserve — was dropped silently.
  const g = await cgg.analyze(MULTI, { rollupBy: "file" });
  const groups = g.callables.filter((c) => c.rollup);
  assert.ok(groups.length > 0, "no group nodes came back");
  assert.ok(
    groups.every((c) => c.kind === "group"),
    "a group node must not claim to be a function or a method",
  );
  const r = groups[0].rollup;
  for (const k of ["level", "members", "files", "languages",
                   "internalCalls", "unreferencedMembers"]) {
    assert.ok(k in r, `rollup missing ${k}`);
  }
  assert.strictEqual(r.level, "file");
  assert.ok(r.members >= 1);
  assert.ok(
    Math.max(...g.edges.map((e) => e.weight)) > 1,
    "a folded edge must report the call count it stands for",
  );
});

test("an ordinary graph carries no rollup metadata at all", async () => {
  const g = await cgg.analyze(MULTI);
  assert.ok(g.callables.every((c) => !c.rollup), "rollup leaked into a plain graph");
  assert.ok(g.edges.every((e) => e.weight === 1), "weight leaked into a plain graph");
});

test("a token budget folds the graph and a met one does not", async () => {
  const tight = await cgg.analyze(path.join(REPO, "crates"), { rollup: "5k" });
  assert.ok(tight.callables.some((c) => c.rollup), "5k must force a fold");
  const loose = await cgg.analyze(MULTI, { rollup: "10m" });
  assert.ok(loose.callables.every((c) => !c.rollup), "a met budget must fold nothing");
});

test("fromGraph replays a saved graph identically", async () => {
  const plain = await cgg.analyze(MULTI);
  const file = path.join(fs.mkdtempSync(path.join(require("node:os").tmpdir(), "cgg-")), "g.json");
  const json = plain.toJson();
  fs.writeFileSync(file, json);
  // N-API omits an optional property when the graph records no cause.
  // Check the populated case as well: two missing projections would agree.
  const causes = JSON.parse(json).edges.map((edge) => edge.uncertain);
  assert.ok(causes.some((cause) => typeof cause === "string"));
  assert.deepStrictEqual(plain.edges.map((edge) => edge.uncertain), causes);
  const replay = await cgg.analyze([], { fromGraph: file, rollupBy: "file" });
  const direct = await cgg.analyze(MULTI, { rollupBy: "file" });
  const key = (g) => g.callables.map((c) => `${c.qualifiedName}`).join("|");
  assert.strictEqual(key(replay), key(direct), "replay does not match a direct run");
  assert.deepStrictEqual(
    replay.edges.map((e) => [e.weight, e.uncertain]),
    direct.edges.map((e) => [e.weight, e.uncertain]),
  );
});

test("a bad rollup value is rejected by name", async () => {
  for (const [kw, bad] of [["rollupBy", "modul"], ["rollup", "banana"],
                           ["rollupFormat", "yaml"]]) {
    await assert.rejects(
      () => cgg.analyze(MULTI, { [kw]: bad }),
      (e) => typeof e.message === "string" && e.message.length > 0,
      `${kw}="${bad}" was accepted`,
    );
  }
});

test("metrics and notices survive the boundary", async () => {
  const g = await cgg.analyze(TREE);
  assert.ok(g.metrics.filesAnalyzed >= 1);
  assert.ok(g.metrics.wallMs > 0);
  assert.ok(g.notices.some((n) => n.includes("callables")),
    "the run summary should be among the notices");
});

test("jobs is honoured, and observable", async () => {
  for (const jobs of [1, 3]) {
    const g = await cgg.analyze(TREE, { jobs });
    assert.strictEqual(g.jobs, jobs);
  }
});

test("options actually change the graph", async () => {
  const base = await cgg.analyze(TREE);
  const wider = await cgg.analyze(TREE, { includeExternal: true, includeStdlib: true });
  assert.ok(wider.callableCount > base.callableCount, "exit nodes were not added");
  const narrowed = await cgg.analyze(TREE, { filter: ["walk$"], hops: 1 });
  assert.ok(narrowed.callableCount < base.callableCount, "filter did not narrow");
});

test("a bad option is rejected by name", async () => {
  await assert.rejects(
    () => cgg.analyze(TREE, { deadCodeConfidence: "nope" }),
    (e) => e.message.includes("deadCodeConfidence"),
  );
});

test("a missing path is an Error, not a crash", async () => {
  await assert.rejects(
    () => cgg.analyze("/definitely/not/here"),
    (e) => e.message.includes("does not exist"),
  );
  // The process must still be usable afterwards.
  assert.ok((await cgg.analyze(TREE)).callableCount > 0);
});

test("concurrent analyses do not interfere", async () => {
  const [a, b, c] = await Promise.all([
    cgg.analyze(TREE, { jobs: 2 }),
    cgg.analyze(TREE, { includeStdlib: true }),
    cgg.analyze(TREE, { jobs: 2 }),
  ]);
  assert.strictEqual(a.toMermaid(), c.toMermaid());
  assert.notStrictEqual(a.toMermaid(), b.toMermaid());
});

test("repeated calls are identical", async () => {
  const a = await cgg.analyze(TREE);
  const b = await cgg.analyze(TREE);
  assert.strictEqual(a.toMermaid(), b.toMermaid());
});

// --- parity with the binary -------------------------------------------
// The whole reason a binding is trustworthy. Skipped, loudly, when no
// binary is available rather than silently passing.

test("renderers are byte-identical to the CLI", { skip: !haveBin && `no binary at ${BIN}` }, async () => {
  const g = await cgg.analyze(TREE);
  for (const [fmt, out] of [
    ["mermaid", g.toMermaid()],
    ["json", g.toJson()],
    ["dot", g.toDot()],
    ["graphml", g.toGraphml()],
  ]) {
    assert.strictEqual(stripMs(out), stripMs(cli([TREE, "-t", fmt])), `${fmt} differs from the CLI`);
  }
});

test("options match the equivalent CLI flags", { skip: !haveBin && `no binary at ${BIN}` }, async () => {
  const cases = [
    [{ includeExternal: true, includeStdlib: true }, ["--include-external", "--include-stdlib"]],
    [{ dynamicDispatch: true }, ["--dynamic-dispatch"]],
    [{ referenceEdges: true }, ["--reference-edges"]],
    [{ entryNodes: false }, ["--no-entry-nodes"]],
    [{ testEntries: false }, ["--no-test-entries"]],
    [{ lang: ["rust"] }, ["--lang", "rust"]],
    [{ includeTests: true }, ["--include-tests"]],
    [{ skipMinified: true }, ["--skip-minified"]],
    [{ filter: ["walk$"], hops: 1 }, ["--filter", "walk$", "-n", "1"]],
  ];
  let changedAny = false;
  const baseline = stripMs(cli([TREE, "-t", "json"]));
  for (const [opts, flags] of cases) {
    const mine = stripMs((await cgg.analyze(TREE, opts)).toJson());
    const theirs = stripMs(cli([TREE, "-t", "json", ...flags]));
    assert.strictEqual(mine, theirs, `${JSON.stringify(opts)} != ${flags.join(" ")}`);
    if (theirs !== baseline) changedAny = true;
  }
  // Without this the test would pass while the module ignored every
  // keyword it was given.
  assert.ok(changedAny, "no option changed the graph — parity was vacuous");
});

test("mermaid numbers its nodes by default", async () => {
  const g = await cgg.analyze(TREE);
  const text = g.toMermaid();
  assert.match(text, /^ {2}N\d+\[/m, "want numbered node ids");
  assert.doesNotMatch(text, /^ {2}C[0-9a-z]{4,}\[/m, "want no hashed ids");
});

test("nodeIds 'hash' gives back the ids toJson carries", async () => {
  const g = await cgg.analyze(TREE);
  const text = g.toMermaid("hash");
  const ids = Object.keys(JSON.parse(g.toJson()).callables);
  assert.ok(ids.length > 0, "fixture produced no callables");
  for (const id of ids) {
    assert.ok(text.includes(`  ${id}[`), `${id} missing from hashed mermaid`);
  }
});

test("nodeIds 'short' is the explicit spelling of the default", async () => {
  const g = await cgg.analyze(TREE);
  assert.strictEqual(g.toMermaid("short"), g.toMermaid());
});

test("a bad nodeIds value is rejected by name", async () => {
  const g = await cgg.analyze(TREE);
  assert.throws(() => g.toMermaid("sequential"), /sequential|short/);
});

test("the node-id scheme changes only the names", async () => {
  const g = await cgg.analyze(MULTI);
  const short = g.toMermaid();
  const hashed = g.toMermaid("hash");
  const labels = (s) => [...s.matchAll(/\["([^"]*)"\]/g)].map((m) => m[1]);
  assert.deepStrictEqual(labels(short), labels(hashed));
  assert.strictEqual(short.split("\n").length, hashed.split("\n").length);
});

test("toMermaid matches the CLI, both schemes", { skip: !haveBin }, async () => {
  const g = await cgg.analyze(TREE);
  assert.strictEqual(g.toMermaid(), cli([TREE, "-t", "mermaid"]));
  assert.strictEqual(
    g.toMermaid("hash"),
    cli([TREE, "-t", "mermaid", "--node-ids", "hash"]),
  );
});

test("locations match the CLI", { skip: !haveBin }, async () => {
  const g = await cgg.analyze(TREE);
  assert.strictEqual(
    g.toMermaid(null, true),
    cli([TREE, "-t", "mermaid", "--locations"]),
  );
  assert.notStrictEqual(g.toMermaid(), g.toMermaid(null, true));
  assert.strictEqual(g.toDot(true), cli([TREE, "-t", "dot", "--locations"]));
  assert.strictEqual(
    g.toGraphml(true),
    cli([TREE, "-t", "graphml", "--locations"]),
  );
});

test("externals inventory matches the CLI", { skip: !haveBin }, async () => {
  const g = await cgg.analyze(TREE, { externals: "all" });
  const doc = JSON.parse(g.externalsJson());
  assert.strictEqual(doc.schema, "cgg.externals.v1");
  assert.ok(g.externalsText().startsWith("cgg externals report"));
  const fromCli = JSON.parse(
    cli([TREE, "--externals=all", "--externals-format", "json", "--no-graph", "-q"])
  );
  assert.deepStrictEqual(doc, fromCli);
  assert.strictEqual(
    g.toMermaid(),
    cli([TREE, "--externals=all", "--externals-report", require("node:os").devNull, "-q"])
  );
  const plain = await cgg.analyze(TREE);
  assert.strictEqual(plain.externalsJson(), null);
  const bare = await cgg.analyze(TREE, { externals: true });
  assert.deepStrictEqual(JSON.parse(bare.externalsJson()).kinds, ["third-party", "system", "native", "process", "sql"]);
});

test("pathFrom/pathTo keep one witness and refuse a filter", async () => {
  const os = require("node:os");
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "cgg-path-"));
  try {
    fs.writeFileSync(
      path.join(dir, "m.py"),
      "def a():\n    return 1\n\n\ndef b():\n    return a()\n\n\ndef c():\n    return b()\n",
    );
    const g = await cgg.analyze(dir, { pathFrom: "c$", pathTo: "a$" });
    assert.deepStrictEqual(
      g.callables.map((c) => c.simpleName).sort(),
      ["a", "b", "c"],
    );
    assert.strictEqual(g.edges.length, 2);
    await assert.rejects(
      cgg.analyze(dir, { pathFrom: "c$", pathTo: "a$", filter: ["x"] }),
      /--filter/,
    );
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("fanoutCap matches --fanout-cap and only removes edges", { skip: !haveBin }, async () => {
  const capped = await cgg.analyze(MULTI, { fanoutCap: 0 });
  assert.strictEqual(
    stripMs(capped.toJson()),
    stripMs(cli([MULTI, "-t", "json", "--fanout-cap", "0"])),
  );
  const key = (e) => `${e.src}->${e.dst}@${e.siteByte}`;
  const all = new Set((await cgg.analyze(MULTI)).edges.map(key));
  const kept = capped.edges.map(key);
  assert.ok(kept.every((k) => all.has(k)), "fanoutCap 0 added an edge");
  assert.ok(kept.length < all.size, "fanoutCap 0 changed nothing — the test is vacuous");
});

test("reportUnreferenced gives the CLI's report and leaves the graph alone", { skip: !haveBin }, async () => {
  const g = await cgg.analyze(TREE, { reportUnreferenced: true });
  assert.strictEqual(g.unreferencedText(), cli([TREE, "--report-unreferenced", "-q"]));
  const doc = JSON.parse(g.unreferencedJson());
  assert.strictEqual(doc.schema, "cgg.unreferenced.v1");
  assert.ok(doc.unreferenced.length + doc.explained.length > 0);
  assert.ok(doc.explained.every((f) => typeof f.root === "string"));
  assert.ok(doc.unreferenced.every((f) => f.root === undefined));
  const plain = await cgg.analyze(TREE);
  assert.strictEqual(plain.unreferencedText(), null);
  assert.strictEqual(plain.unreferencedJson(), null);
  assert.strictEqual(g.toMermaid(), plain.toMermaid());
  await assert.rejects(
    cgg.analyze(MULTI, { reportUnreferenced: true, pathFrom: "a", pathTo: "b" }),
    /report-unreferenced/,
  );
});

test("ignoreAttributes takes a string or an array, as --ignore-attributes does", { skip: !haveBin }, async () => {
  const dead = { deadCode: true, deadCodeConfidence: "low" };
  const one = await cgg.analyze(MULTI, { ...dead, ignoreAttributes: "^test" });
  const arr = await cgg.analyze(MULTI, { ...dead, ignoreAttributes: ["^test"] });
  assert.strictEqual(one.toMermaid(), arr.toMermaid());
  const two = await cgg.analyze(MULTI, { ...dead, ignoreAttributes: ["^test", "^cfg"] });
  assert.strictEqual(
    stripMs(two.toJson()),
    stripMs(cli([MULTI, "-t", "json", "--dead-code", "--dead-code-confidence", "low",
      "--ignore-attributes", "^test", "--ignore-attributes", "^cfg"])),
  );
  assert.throws(() => cgg.analyzeSync(MULTI, { ignoreAttributes: [1] }), /ignoreAttributes/);
});

// REGRESSION: napi converts the arguments before the promise exists, so
// these threw at the call and an `await`-less `.catch()` never saw them.
test("a wrongly typed argument rejects the promise and throws nothing", async () => {
  for (const [args, message] of [
    [[MULTI, { ignoreAttributes: [1] }], /ignoreAttributes/],
    [[MULTI, { filter: [1] }], /filter/],
    [[MULTI, { filter: "main" }], /filter/],
    [[MULTI, { hops: "two" }], /hops/],
    [[MULTI, { deadCode: 1 }], /deadCode/],
    [[5], /./],
    [[], /./],
    [[MULTI, { get filter() { throw new TypeError("from the getter"); } }], /from the getter/],
  ]) {
    let promise;
    assert.doesNotThrow(() => { promise = cgg.analyze(...args); }, String(message));
    await assert.rejects(promise, message);
  }
  // Left out, `null` and `undefined` still mean the defaults.
  for (const options of [[], [null], [undefined]]) {
    assert.ok((await cgg.analyze(MULTI, ...options)).callables.length > 0);
  }
});

test("integer options refuse negative, fractional and out-of-range numbers", () => {
  for (const [key, bad] of [
    ["fanoutCap", -1],
    ["fanoutCap", 1.5],
    ["maxPaths", -3],
    ["jobs", 2 ** 40],
    ["hops", -2],
  ]) {
    assert.throws(
      () => cgg.analyzeSync(MULTI, { [key]: bad }),
      new RegExp(`${key}. must be an integer`),
      `${key}: ${bad} was accepted`,
    );
  }
  // In range still works, including hops -1 (the default).
  assert.ok(cgg.analyzeSync(MULTI, { fanoutCap: 0, hops: -1, jobs: 1 }).callables.length > 0);
});

test("since shows what the diff deleted, and noDeleted leaves it out", () => {
  const dir = fs.mkdtempSync(path.join(require("node:os").tmpdir(), "cgg-since-test-"));
  const env = { ...process.env };
  for (const k of Object.keys(env)) if (k.startsWith("GIT_")) delete env[k];
  const git = (...args) => execFileSync("git", args, { cwd: dir, env });
  const file = path.join(dir, "a.py");
  try {
    git("init", "-q", ".");
    fs.writeFileSync(file, "def f():\n    pass\ndef g():\n    f()\n");
    git("add", "-A");
    git("-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "one");
    fs.writeFileSync(file, "def g():\n    pass\n");
    const on = cgg.analyzeSync(dir, { since: "HEAD" });
    const gone = on.callables.filter((c) => c.deleted);
    assert.deepEqual(gone.map((c) => c.qualifiedName), ["a.f"]);
    assert.deepEqual(on.edges.map((e) => [e.dst, e.removed]), [[gone[0].id, true]]);
    const off = cgg.analyzeSync(dir, { since: "HEAD", noDeleted: true });
    assert.ok(off.callables.every((c) => !c.deleted));
    assert.equal(off.edges.length, 0);
  } finally {
    fs.rmSync(dir, { recursive: true });
  }
});

// With mimalloc as the module's allocator, a worker that loaded the module
// and exited left the next one a freed heap, and the process died. Its own
// process: this one has loaded the module on a thread that stays.
test("a worker thread that loaded the module may exit", () => {
  const work = `require(${JSON.stringify(path.resolve(__dirname, "../index.js"))})
    .analyzeSync(${JSON.stringify(TREE)});`;
  const script = `
    const { Worker } = require("node:worker_threads");
    (async () => {
      for (let i = 0; i < 20; i++) {
        await new Promise((ok, no) => {
          const w = new Worker(${JSON.stringify(work)}, { eval: true });
          w.on("error", no);
          w.on("exit", ok);
        });
      }
      console.log("done");
    })();`;
  assert.strictEqual(execFileSync(process.execPath, ["-e", script]).toString(), "done\n");
});

test("timeoutMs stops a run", async () => {
  await assert.rejects(
    cgg.analyze(path.join(REPO, "crates"), { timeoutMs: 1 }),
    /time limit of 1 ms/,
  );
  const g = await cgg.analyze(TREE, { timeoutMs: 600000 });
  assert.ok(g.callableCount > 0);
  assert.strictEqual(g.sinceSeeds, null);
  await assert.rejects(cgg.analyze(TREE, { timeoutMs: 0 }), /timeoutMs/);
});
