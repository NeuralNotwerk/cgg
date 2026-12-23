//! The report is a function of the graph and the sources alone: the same
//! trace run again (in one process, where every hash map is seeded afresh)
//! or over a graph built at another worker count is byte-identical.

use std::fs;
use std::path::Path;

use cgg_taint_trace::{GraphSource, TraceOptions};
use tempfile::TempDir;

/// A bodiless interface method declared inside a function settles on that
/// function's body, so two graph callables share one definition span; a
/// function nested in the same body names that span as its parent. Which
/// of the two the parent is decides which units the slicing pass joins: the
/// declaration joined the slice only when a hash map happened to pick it.
const SHARED_SPAN: &str = "\
import { exec } from 'child_process';

export function helper(value: string): string {
  return value.trim();
}

export function outer(): void {
  interface Runner {
    run(command: string): void;
  }
  helper('x');
  function inner(): void {
    exec(process.env.CMD as string);
  }
  inner();
}
";

fn graph_at(dir: &Path, jobs: usize) -> cgg::Graph {
    cgg::analyze(&cgg::RunOptions {
        jobs,
        ..cgg::RunOptions::new(vec![dir.to_path_buf()])
    })
    .expect("cgg analysis")
    .graph
}

fn report_json(dir: &Path, graph: cgg::Graph) -> String {
    let outcome = cgg_taint_trace::trace(&TraceOptions {
        root: dir.to_path_buf(),
        graph: GraphSource::Graph(Box::new(graph)),
        sources: vec![r"global:^process\.env".to_string()],
        sinks: vec!["exec$".to_string()],
        ..TraceOptions::new(GraphSource::Text(String::new()))
    })
    .expect("trace");
    serde_json::to_string_pretty(&outcome.report).unwrap()
}

#[test]
fn repeated_traces_are_byte_identical() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.ts"), SHARED_SPAN).unwrap();
    let graph = graph_at(dir.path(), 1);
    let first = report_json(dir.path(), graph.clone());
    let report: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert_eq!(
        report["findings"].as_array().map(Vec::len),
        Some(1),
        "{first}"
    );
    // `inner`'s parent is `outer`, whose graph span is the body it sits in,
    // never `Runner.run`, whose declaration merely settles on that body: the
    // slice holds `outer`, `helper` and `inner`.
    assert_eq!(report["stats"]["sliced_callables"], 3, "{first}");
    for _ in 0..24 {
        assert_eq!(report_json(dir.path(), graph.clone()), first);
    }
}

#[test]
fn the_report_does_not_depend_on_the_graph_worker_count() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.ts"), SHARED_SPAN).unwrap();
    for (name, body) in [
        (
            "cli.py",
            "import os\nimport subprocess\n\ndef main():\n    subprocess.run(os.getenv('CMD'))\n",
        ),
        (
            "worker.js",
            "const cp = require('child_process');\nfunction go() { cp.exec(process.env.CMD); }\nmodule.exports = { go };\n",
        ),
    ] {
        fs::write(dir.path().join(name), body).unwrap();
    }
    let first = report_json(dir.path(), graph_at(dir.path(), 1));
    for jobs in [2, 4, 8] {
        assert_eq!(report_json(dir.path(), graph_at(dir.path(), jobs)), first);
    }
}

/// `sql` sinks read each file's SQL calls into a map keyed by the call's
/// span; the report must not depend on that map's order or on the worker
/// count the graph was built with.
#[test]
fn sql_sink_reports_are_byte_identical() {
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("db.py"),
        "import sqlite3\nfrom flask import request\n\n\
         def a(cur):\n    q = request.args.get('q')\n    \
         cur.execute('SELECT * FROM t WHERE x = ' + q)\n    \
         cur.execute('DELETE FROM t WHERE x = ' + q)\n    \
         cur.executemany(q, [])\n    cur.execute('SELECT 1 WHERE x = ?', (q,))\n",
    )
    .unwrap();
    fs::write(
        dir.path().join("db.js"),
        "const { Pool } = require('pg');\nconst pool = new Pool();\n\
         function handler(req) {\n  pool.query('UPDATE t SET a = ' + req.query.a);\n  \
         pool.query({ text: `DROP TABLE ${req.query.t}` });\n}\nmodule.exports = { handler };\n",
    )
    .unwrap();
    let run = |graph: cgg::Graph| {
        let outcome = cgg_taint_trace::trace(&TraceOptions {
            root: dir.path().to_path_buf(),
            graph: GraphSource::Graph(Box::new(graph)),
            sources: vec![r"request\.args\.get$".into(), "public:handler$@*".into()],
            sinks: vec!["sql".into(), "sql:write,schema".into()],
            ..TraceOptions::new(GraphSource::Text(String::new()))
        })
        .expect("trace");
        serde_json::to_string_pretty(&outcome.report).unwrap()
    };
    let first = run(graph_at(dir.path(), 1));
    let report: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert!(
        report["findings"].as_array().map_or(0, Vec::len) >= 6,
        "{first}"
    );
    for jobs in [1, 2, 4, 8] {
        for _ in 0..4 {
            assert_eq!(run(graph_at(dir.path(), jobs)), first);
        }
    }
}

/// A module publishes its globals together; the functions reading them are
/// analysed again in an order that must not come from a hash map, or the
/// pass count and the bounded abstractions reported vary from run to run.
#[test]
fn module_state_is_published_in_a_fixed_order() {
    let mut body = String::from("const cp = require('child_process');\n");
    for index in 0..12 {
        // The value comes out of a helper, so the module is analysed again,
        // after the readers have been.
        body += &format!(
            "function h{index}(v) {{ return deep{index}(v); }}\n\
             function deep{index}(v) {{ return process.env.V{index} + v; }}\n\
             const G{index} = h{index}('x');\n\
             function f{index}(v) {{ cp.exec(G{index}); return f{}(v + G{index}); }}\n",
            index + 1
        );
    }
    body += "function f12(v) { cp.exec(v); return v; }\nmodule.exports = { f0 };\n";
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.js"), body).unwrap();
    let graph = graph_at(dir.path(), 1);
    let first = report_json(dir.path(), graph.clone());
    let report: serde_json::Value = serde_json::from_str(&first).unwrap();
    assert!(
        report["findings"].as_array().map_or(0, Vec::len) >= 12,
        "{first}"
    );
    for _ in 0..24 {
        assert_eq!(report_json(dir.path(), graph.clone()), first);
    }
}
