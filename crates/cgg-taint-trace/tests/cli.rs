//! The `cgg-taint-trace` binary over the two graph forms cgg writes.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use cgg::{OutputFormat, emit};
use cgg_format::NodeIds;
use tempfile::TempDir;

const APP: &str = "from flask import Flask, request\nimport sqlite3\n\n\
app = Flask(__name__)\n\n\
def run_query(conn, q):\n    cur = conn.cursor()\n    cur.execute(q)\n\n\
def safe_query(conn, q):\n    conn.cursor().execute(\"select 1\")\n\n\
class Repo:\n    def find(self, name):\n        conn = sqlite3.connect(\"x\")\n        \
run_query(conn, \"select * from t where n = '\" + name + \"'\")\n        \
safe_query(conn, name)\n\n\
@app.route(\"/x\")\ndef handler():\n    name = request.args.get(\"name\")\n    Repo().find(name)\n";

const SOURCE: &str = r"request\.args\.get$";
const SINK: &str = r"execute$@#0";

/// A tree holding the app, and cgg's graph of it rendered as `format`.
fn fixture(format: OutputFormat, locations: bool) -> (TempDir, String) {
    let dir = TempDir::new().unwrap();
    fs::create_dir_all(dir.path().join("app")).unwrap();
    fs::write(dir.path().join("app/views.py"), APP).unwrap();
    let outcome = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
    })
    .unwrap();
    let ids = if format == OutputFormat::Mermaid {
        NodeIds::Short
    } else {
        NodeIds::Hash
    };
    let text = emit::graph_to_string_with(&outcome.graph, format, ids, locations);
    (dir, text)
}

fn tracer(root: &Path) -> Command {
    let mut c = Command::cargo_bin("cgg-taint-trace").unwrap();
    c.arg("--root")
        .arg(root)
        .args(["--source", SOURCE, "--sink", SINK]);
    c
}

fn findings(stdout: &[u8]) -> Vec<serde_json::Value> {
    let v: serde_json::Value = serde_json::from_slice(stdout).unwrap();
    assert_eq!(v["schema"], "cgg.taint.v1");
    v["findings"].as_array().unwrap().clone()
}

#[test]
fn a_json_graph_traces_the_flow_and_exits_3() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let graph = dir.path().join("graph.json");
    fs::write(&graph, text).unwrap();
    let out = tracer(dir.path())
        .args(["-t", "json"])
        .arg(&graph)
        .assert()
        .code(3)
        .get_output()
        .stdout
        .clone();
    let found = findings(&out);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0]["callable"].as_str().unwrap().ends_with("handler"));
}

// The paths a JSON graph carries are those cgg walked; `--root` is the
// directory it walked them from.
#[test]
fn json_paths_resolve_against_root() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let prefix = format!("{}/", dir.path().display());
    let text = text.replace(&prefix, "");
    let graph = dir.path().join("graph.json");
    fs::write(&graph, text).unwrap();
    let out = tracer(dir.path())
        .args(["-t", "json"])
        .arg(&graph)
        .assert()
        .code(3)
        .get_output()
        .stdout
        .clone();
    let found = findings(&out);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["path"], "app/views.py");
}

#[test]
fn a_mermaid_graph_traces_the_same_flow() {
    for locations in [false, true] {
        let (dir, text) = fixture(OutputFormat::Mermaid, locations);
        let graph = dir.path().join("graph.mmd");
        fs::write(&graph, text).unwrap();
        let assert = tracer(dir.path())
            .args(["-t", "json"])
            .arg(&graph)
            .assert()
            .code(3);
        let output = assert.get_output();
        let found = findings(&output.stdout);
        assert_eq!(found.len(), 1, "locations={locations}: {found:#?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("arrow(s) matched"), "{stderr}");
    }
}

#[test]
fn stdin_and_text_output() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let out = tracer(dir.path())
        .arg("--no-fail")
        .arg("-")
        .write_stdin(text)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let s = String::from_utf8_lossy(&out);
    assert!(s.contains("1 finding(s)"), "{s}");
}

#[test]
fn what_it_cannot_read_is_refused() {
    let dir = TempDir::new().unwrap();
    let dot = dir.path().join("g.dot");
    fs::write(&dot, "digraph cgg { a -> b }\n").unwrap();
    tracer(dir.path()).arg(&dot).assert().code(1);

    let rolled = dir.path().join("r.mmd");
    fs::write(
        &rolled,
        "flowchart LR\n  G0[\"app/views.py ⟨3 fns, 2 internal⟩\"]\n  G0 --> G0\n",
    )
    .unwrap();
    let err = tracer(dir.path())
        .arg(&rolled)
        .assert()
        .code(1)
        .get_output()
        .stderr
        .clone();
    assert!(String::from_utf8_lossy(&err).contains("rolled up"));

    let json = dir.path().join("g.json");
    fs::write(&json, "{\"schema\": \"other\"}").unwrap();
    tracer(dir.path()).arg(&json).assert().code(1);

    // A source with no sink is an error, not an empty report.
    Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .args(["--source", SOURCE])
        .arg(&json)
        .assert()
        .code(1);
}
