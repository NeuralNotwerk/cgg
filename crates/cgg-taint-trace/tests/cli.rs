//! The `cgg-taint-trace` binary over the two graph forms cgg writes.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use cgg::{OutputFormat, emit};
use cgg_format::NodeIds;
use cgg_taint_trace::{GraphSource, TraceOptions};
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

/// Ten alternative function values force the lossy callable cap inside
/// `main`.
fn ten_target_fixture() -> String {
    let mut text = String::from(
        "def source():\n    return input()\n\ndef sink(value):\n    pass\n\n",
    );
    for index in 0..9 {
        text.push_str(&format!("def f{index}():\n    return ''\n\n"));
    }
    text.push_str("def f9():\n    return source()\n\ndef main(flag):\n    f = f0\n");
    for index in 1..10 {
        text.push_str(&format!("    if flag == {index}:\n        f = f{index}\n"));
    }
    text.push_str("    sink(f())\n");
    text
}

#[test]
fn cap_scope_matches_between_the_cli_and_the_library() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("app.py"), ten_target_fixture()).unwrap();
    let graph = dir.path().join("graph.json");
    let outcome = cgg::analyze(&cgg::RunOptions {
        jobs: 1,
        ..cgg::RunOptions::new(vec![dir.path().to_path_buf()])
    })
    .unwrap();
    fs::write(
        &graph,
        emit::graph_to_string_with(
            &outcome.graph,
            OutputFormat::Json,
            NodeIds::Hash,
            false,
        ),
    )
    .unwrap();

    let out = Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .arg("--root")
        .arg(dir.path())
        .args(["--source", "source$", "--sink", "sink$@#0", "-t", "json"])
        .arg(&graph)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let cli: serde_json::Value = serde_json::from_slice(&out).unwrap();

    let library = cgg_taint_trace::trace(&TraceOptions {
        root: dir.path().to_path_buf(),
        sources: vec!["source$".into()],
        sinks: vec!["sink$@#0".into()],
        ..TraceOptions::new(GraphSource::Path(graph.clone()))
    })
    .unwrap()
    .report;
    let library = serde_json::to_value(&library).unwrap();

    // Attribution changes neither the findings nor the authoritative counts.
    assert_eq!(cli["findings"], library["findings"]);
    assert_eq!(cli["stats"]["python_callables"], 13);
    assert_eq!(
        cli["stats"]["python_callables"],
        library["stats"]["python_callables"]
    );
    assert_eq!(cli["stats"]["iterations"], library["stats"]["iterations"]);
    assert_eq!(cli["stats"]["truncations"], library["stats"]["truncations"]);
    // The limit is lossy and names the one callable whose value overflowed.
    assert_eq!(cli["stats"]["complete"], false);
    let callables = cli["stats"]["truncations"]
        .as_array()
        .unwrap()
        .iter()
        .find(|truncation| truncation["cap"] == "callables")
        .expect("lossy callables truncation");
    assert_eq!(callables["lossy"], true);
    assert_eq!(callables["events"], 2);
    assert!(
        callables["callables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|name| name.as_str().unwrap().ends_with("main"))
    );
    assert!(!callables["sites"].as_array().unwrap().is_empty());

    let text = Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .arg("--root")
        .arg(dir.path())
        .args(["--source", "source$", "--sink", "sink$@#0", "--no-fail"])
        .arg(&graph)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8_lossy(&text);
    assert!(text.contains("callable: app.main"), "{text}");
    assert!(text.contains("lossy: facts dropped"), "{text}");
}

#[test]
fn list_languages_prints_text_and_json() {
    let out = Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .arg("--list-languages")
        .assert()
        .success();
    assert_eq!(
        String::from_utf8_lossy(&out.get_output().stdout),
        "python\njavascript\ntypescript\n"
    );
    let out = Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .args(["--list-languages", "-t", "json"])
        .assert()
        .success();
    let list: Vec<String> = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(list, cgg_taint_trace::SUPPORTED_LANGUAGES);
}

#[test]
fn report_sanitized_adds_flows_and_keeps_findings() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let graph = dir.path().join("graph.json");
    fs::write(&graph, text).unwrap();
    let run = |extra: &[&str]| {
        let out = tracer(dir.path())
            .arg(&graph)
            .args(["-t", "json", "--sanitizer", r"^run_query$@#1"])
            .args(extra)
            .assert()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice::<serde_json::Value>(&out).unwrap()
    };
    let default = run(&[]);
    assert!(default.get("sanitized").is_none());
    let mut asked = run(&["--report-sanitized"]);
    let sanitized = asked.as_object_mut().unwrap().remove("sanitized").unwrap();
    assert_eq!(asked, default);
    let flows = sanitized.as_array().unwrap();
    assert!(!flows.is_empty(), "{sanitized}");
    assert_eq!(flows[0]["sanitizer"], r"^run_query$@#1");
    assert!(flows[0]["sanitizer_site"]["line"].is_u64(), "{sanitized}");
}

/// By default there is no certain pass and no `certain_pass` block;
/// `--certain-pass` reports it, and the hidden `--force-certain-pass` runs
/// it on a complete first pass.
#[test]
fn certain_pass_and_forced_certain_pass_flags() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let graph = dir.path().join("graph.json");
    fs::write(&graph, text).unwrap();
    let report = |extra: &[&str]| -> serde_json::Value {
        let out = tracer(dir.path())
            .args(["-t", "json", "--no-fail"])
            .args(extra)
            .arg(&graph)
            .assert()
            .success()
            .get_output()
            .stdout
            .clone();
        serde_json::from_slice(&out).unwrap()
    };
    let default = report(&[]);
    assert!(default["stats"].get("certain_pass").is_none());
    assert_eq!(default["findings"][0]["certain_path"], true);
    let opted = report(&["--certain-pass"]);
    assert_eq!(opted["stats"]["certain_pass"]["ran"], false);
    assert_eq!(
        opted["stats"]["certain_pass"]["reason"],
        "first-pass-complete"
    );
    assert_eq!(opted["findings"], default["findings"]);
    let forced = report(&["--force-certain-pass"]);
    assert_eq!(forced["stats"]["certain_pass"]["reason"], "forced");
    assert_eq!(forced["stats"]["certain_pass"]["added_findings"], 0);
    let help = Command::cargo_bin("cgg-taint-trace")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let help = String::from_utf8(help).unwrap();
    assert!(help.contains("--certain-pass"));
    assert!(!help.contains("--force-certain-pass"));
}

/// What a `--since` diff deleted is in the graph and not in the tree: no data
/// flows through it. (`mermaid::tests` has the same for a diagram.)
#[test]
fn a_flow_through_a_deleted_function_is_gone() {
    let (dir, text) = fixture(OutputFormat::Json, false);
    let mut graph: cgg::Graph = serde_json::from_str(&text).unwrap();
    let find = graph
        .callables
        .values_mut()
        .find(|c| c.simple_name == "find")
        .unwrap();
    find.deleted = true;
    let id = find.id;
    for e in &mut graph.edges {
        e.removed = e.src == id || e.dst == id;
    }
    let text = emit::graph_to_string(&graph, OutputFormat::Json);
    assert!(text.contains("\"deleted\""), "{text}");
    let file = dir.path().join("graph.json");
    fs::write(&file, text).unwrap();
    tracer(dir.path())
        .args(["-t", "json"])
        .arg(&file)
        .assert()
        .code(0);
}
