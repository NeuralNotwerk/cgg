//! End-to-end CLI tests for Task 1.
//!
//! These exercise the compiled `cgg` binary to guard the invariants:
//!
//! * `--help` prints and exits 0.
//! * No arguments prints help and exits non-zero.
//! * A non-existent path yields a clear error and non-zero exit.
//! * A valid path parses and completes the Task 1 placeholder run.

use assert_cmd::Command;
use predicates::prelude::*;

fn cgg() -> Command {
    Command::cargo_bin("cgg").expect("cgg binary built")
}

#[test]
fn help_succeeds_and_mentions_flags() {
    cgg()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("--filter"))
        .stdout(predicate::str::contains("--audit-format"))
        .stdout(predicate::str::contains("-n"))
        .stdout(predicate::str::contains("mermaid"))
        .stdout(predicate::str::contains("graphml"));
}

#[test]
fn missing_positional_is_error() {
    cgg().assert().failure();
}

#[test]
fn nonexistent_path_is_clear_error() {
    cgg()
        .arg("/tmp/definitely-not-a-real-path-9a8b7c6d")
        .assert()
        .failure()
        .stderr(predicate::str::contains("input path does not exist"));
}

#[test]
fn valid_path_runs_placeholder() {
    let tmp = tempfile::tempdir().unwrap();
    cgg()
        .arg(tmp.path())
        .assert()
        .success()
        .stderr(predicate::str::contains("cgg:"));
}

#[test]
fn bad_format_rejected() {
    let tmp = tempfile::tempdir().unwrap();
    cgg()
        .args(["-t", "yaml"])
        .arg(tmp.path())
        .assert()
        .failure();
}

/// A tree with one live function, one unreferenced function, and a
/// deep-enough call chain to enumerate more than one path.
fn fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.py"),
        concat!(
            "def helper():\n    return 1\n\n",
            "def caller():\n    return helper()\n\n",
            "def other():\n    return helper()\n\n",
            "def genuinely_unused():\n    return 2\n",
        ),
    )
    .unwrap();
    tmp
}

#[test]
fn dead_code_without_o_writes_the_report_to_stderr() {
    // Regression: `cgg <path> --dead-code` is the documented way to get
    // the ranked report, but with the graph on stdout there was no
    // sidecar path to derive, and the report was dropped — leaving only
    // a one-line summary. Silently producing less than advertised.
    let tmp = fixture();
    cgg()
        .arg(tmp.path())
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .assert()
        .success()
        .stdout(predicate::str::contains("flowchart LR"))
        .stderr(predicate::str::contains("cgg dead-code report"))
        .stderr(predicate::str::contains("genuinely_unused"))
        .stderr(predicate::str::contains("EVERY FINDING IS A HYPOTHESIS"));
}

#[test]
fn dead_code_json_without_a_destination_fails_rather_than_discarding_it() {
    // JSON on stderr would interleave with the summary lines and parse
    // as nothing, so this case names the fix instead of half-doing it.
    //
    // It exited 0 until 0.6.6 — a silent-failure trap for scripted use,
    // where the note landed on stderr nobody was reading and the report
    // was simply dropped.
    let tmp = fixture();
    cgg()
        .arg(tmp.path())
        .args(["--dead-code", "--dead-code-format", "json"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--dead-code-report"));
}

#[test]
fn no_graph_gives_the_json_report_stdout() {
    // The natural destination once the graph is out of the way, and the
    // reason the failure above is safe to introduce: there is a way to
    // ask for exactly this.
    let tmp = fixture();
    cgg()
        .arg(tmp.path())
        .args(["--dead-code", "--dead-code-format", "json", "--no-graph"])
        .assert()
        .success()
        .stdout(predicate::str::contains("cgg.deadcode.v1"))
        .stdout(predicate::str::contains("flowchart").not());
}

#[test]
fn the_report_sidecar_extension_follows_the_format() {
    // Regression: the ranked *text* report was written to a file named
    // `.deadcode.json`, which breaks every consumer that trusts a
    // suffix.
    let tmp = fixture();
    let out = tmp.path().join("g.mmd");
    cgg()
        .arg(tmp.path())
        .arg("-o")
        .arg(&out)
        .args(["--dead-code", "--dead-code-confidence", "low"])
        .assert()
        .success();
    let text = tmp.path().join("g.mmd.deadcode.txt");
    assert!(text.exists(), "text format must produce a .txt sidecar");
    assert!(
        !tmp.path().join("g.mmd.deadcode.json").exists(),
        "text format must not produce a .json sidecar"
    );
    assert!(
        std::fs::read_to_string(&text)
            .unwrap()
            .contains("cgg dead-code report")
    );

    let out2 = tmp.path().join("h.mmd");
    cgg()
        .arg(tmp.path())
        .arg("-o")
        .arg(&out2)
        .args(["--dead-code", "--dead-code-format", "json"])
        .assert()
        .success();
    let json = tmp.path().join("h.mmd.deadcode.json");
    assert!(json.exists(), "json format must produce a .json sidecar");
    let parsed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json).unwrap()).unwrap();
    assert_eq!(parsed["schema"], "cgg.deadcode.v1");
}

#[test]
fn write_roots_does_not_need_dead_code_spelled_out() {
    // Regression: `--write-roots` alone fell through to the ordinary
    // graph path and emitted mermaid — a silent no-op wearing the
    // costume of a baseline.
    let tmp = fixture();
    cgg()
        .arg(tmp.path())
        .arg("--write-roots")
        .assert()
        .success()
        .stdout(predicate::str::contains("cgg dead-code configuration"))
        .stdout(predicate::str::contains("roots = ["))
        .stdout(predicate::str::contains("flowchart").not());
}

#[test]
fn max_paths_truncation_is_announced() {
    // Regression: `-n 0 --max-paths N` stopped enumerating silently, so
    // a capped path set was indistinguishable from a complete one. Both
    // the stderr note and the audit event have to say so.
    let tmp = fixture();
    let out = tmp.path().join("g.mmd");
    cgg()
        .arg(tmp.path())
        .arg("-o")
        .arg(&out)
        .args(["--filter", "helper", "-n", "0", "--max-paths", "1"])
        .assert()
        .success()
        .stderr(predicate::str::contains("--max-paths 1"));

    let audit = std::fs::read_to_string(tmp.path().join("g.mmd.audit.json")).unwrap();
    assert!(
        audit.contains("paths_truncated"),
        "truncation must be recorded in the audit trail, not just on stderr"
    );
}

#[test]
fn an_uncapped_run_stays_quiet_about_truncation() {
    let tmp = fixture();
    let out = tmp.path().join("g.mmd");
    cgg()
        .arg(tmp.path())
        .arg("-o")
        .arg(&out)
        .args(["--filter", "helper", "-n", "0"])
        .assert()
        .success()
        .stderr(predicate::str::contains("--max-paths").not());
    let audit = std::fs::read_to_string(tmp.path().join("g.mmd.audit.json")).unwrap();
    assert!(
        !audit.contains("paths_truncated"),
        "no cap was hit; nothing to report"
    );
}

#[test]
fn report_unreferenced_lists_what_nothing_points_at() {
    // The case that prompted the mode: a class documented as the
    // contract between two pipeline stages and imported by nothing,
    // where `--dead-code`'s cascade buried the signal under inherited
    // doubt from an unrooted framework handler.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("wire.py"),
        b"class Envelope:\n    def to_dict(self):\n        return {}\n" as &[u8],
    )
    .unwrap();
    std::fs::write(
        tmp.path().join("stage.py"),
        b"def emit(x):\n    return x\ndef run():\n    return emit(1)\n" as &[u8],
    )
    .unwrap();

    cgg()
        .arg(tmp.path())
        .arg("--report-unreferenced")
        .assert()
        .success()
        // The finding.
        .stdout(predicate::str::contains("Envelope.to_dict"))
        // `emit` has a caller, so it is not one.
        .stdout(predicate::str::contains("stage.emit").not())
        // And it replaces the graph rather than adding to it.
        .stdout(predicate::str::contains("flowchart").not());
}

/// A trait method reached only through the trait: `run` calls
/// `b.put()` on a `&dyn Backend`, which binds the declaration; the impl
/// is reached by the dispatch fan-out `--dynamic-dispatch` adds.
fn rust_dispatch_fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.rs"),
        concat!(
            "trait Backend {\n    fn put(&self);\n}\n",
            "struct Mem;\n",
            "impl Backend for Mem {\n    fn put(&self) {}\n}\n",
            "fn run(b: &dyn Backend) {\n    b.put();\n}\n",
            "fn main() {\n    run(&Mem);\n}\n",
        ),
    )
    .unwrap();
    tmp
}

#[test]
fn report_unreferenced_counts_dispatch_as_a_reference() {
    // The impl has no call edge of its own unless --dynamic-dispatch is
    // on, but the declaration its trait dispatches through is called: it
    // is referenced either way.
    let tmp = rust_dispatch_fixture();
    for extra in [&[][..], &["--dynamic-dispatch"][..]] {
        cgg()
            .arg(tmp.path())
            .arg("--report-unreferenced")
            .args(extra)
            .assert()
            .success()
            .stdout(predicate::str::contains("Mem as Backend").not())
            .stdout(predicate::str::contains("Backend::put").not());
    }
    // Counting it changes no graph: without the flag, the impl still has
    // no incoming edge.
    let out = tmp.path().join("g.json");
    cgg()
        .arg(tmp.path())
        .args(["-t", "json", "-o"])
        .arg(&out)
        .assert()
        .success();
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let id = doc["callables"]
        .as_object()
        .unwrap()
        .iter()
        .find(|(_, c)| {
            c["qualified_name"]
                .as_str()
                .unwrap_or("")
                .contains("Mem as Backend")
        })
        .map(|(k, _)| k.clone())
        .unwrap();
    assert!(
        !doc["edges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["dst"].as_str() == Some(id.as_str())),
        "{doc}"
    );
}

// --- --path-from / --path-to -------------------------------------------

/// The pinned Java fixture: `lookForProperty` calls `queryDatabase`
/// on line 13, through a typed field, so the witness has exactly one
/// edge and a real site to preserve.
fn java_lookup_fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("Lookup.java"),
        concat!(
            "package fixture;\n",                                             // 1
            "\n",                                                             // 2
            "import java.util.List;\n",                                       // 3
            "\n",                                                             // 4
            "public class Lookup {\n",                                        // 5
            "    private Db db;\n",                                           // 6
            "\n",                                                             // 7
            "    List<String> lookForProperty(\n",                            // 8
            "            String filter) {\n",                                 // 9
            "        List<String> hits =\n",                                  // 10
            "                this.db.lookup(filter);\n",                      // 11
            "        // line twelve comment\n",                               // 12
            "        return this.db.queryDatabase(hits);\n",                  // 13
            "    }\n",                                                        // 14
            "}\n",                                                            // 15
            "\n",                                                             // 16
            "class Db {\n",                                                   // 17
            "    List<String> lookup(String f) { return null; }\n",           // 18
            "    List<String> queryDatabase(List<String> h) { return h; }\n", // 19
            "}\n",                                                            // 20
            "\n",                                                             // 21
            "class Unrelated {\n",                                            // 22
            "    void orphan() {}\n",                                         // 23
            "}\n",                                                            // 24
        ),
    )
    .unwrap();
    tmp
}

fn java_json(
    tmp: &tempfile::TempDir,
    name: &str,
    from: &str,
    to: &str,
) -> serde_json::Value {
    let out = tmp.path().join(name);
    cgg()
        .arg(tmp.path())
        .arg("-t")
        .arg("json")
        .arg("-o")
        .arg(&out)
        .args(["--path-from", from, "--path-to", to])
        .assert()
        .success();
    serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap()
}

#[test]
fn path_selectors_are_mutually_required() {
    let tmp = java_lookup_fixture();
    cgg()
        .arg(tmp.path())
        .args(["--path-from", "lookForProperty$"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("needs --path-to"));
    cgg()
        .arg(tmp.path())
        .args(["--path-to", "queryDatabase$"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("needs --path-from"));
}

#[test]
fn path_witness_keeps_the_callsite_and_reports_its_weakest_hop() {
    let tmp = java_lookup_fixture();
    let out = tmp.path().join("p.json");
    cgg()
        .arg(tmp.path())
        .arg("-t")
        .arg("json")
        .arg("-o")
        .arg(&out)
        .args([
            "--path-from",
            "lookForProperty$",
            "--path-to",
            "queryDatabase$",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("1 hop(s)"))
        .stderr(predicate::str::contains("weakest edge confidence"));

    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let edges = doc["edges"].as_array().unwrap();
    assert_eq!(edges.len(), 1, "{edges:?}");
    assert_eq!(edges[0]["site_line"], 13);
}

#[test]
fn path_is_directed() {
    let tmp = java_lookup_fixture();
    let doc = java_json(&tmp, "rev.json", "queryDatabase$", "lookForProperty$");
    assert_eq!(doc["callables"].as_object().unwrap().len(), 0);
    assert_eq!(doc["edges"].as_array().unwrap().len(), 0);
}

#[test]
fn path_ambiguous_endpoints_are_an_error() {
    let tmp = java_lookup_fixture();
    cgg()
        .arg(tmp.path())
        .args([
            "--path-from",
            "lookForProperty|queryDatabase",
            "--path-to",
            "queryDatabase$",
        ])
        .assert()
        .failure()
        .stderr(predicate::str::contains("ambiguous"));
}

#[test]
fn a_reference_only_relation_is_not_a_path() {
    // `holder` names `target` as a value; with reference edges on, the
    // edge exists but is not an invocation, so there is still no path.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.py"),
        concat!(
            "def target():\n    return 1\n\n",
            "def holder():\n    return target\n\n",
            "def entry():\n    return holder()\n",
        ),
    )
    .unwrap();
    let out = tmp.path().join("p.json");
    cgg()
        .arg(tmp.path())
        .args(["--reference-edges", "-o"])
        .arg(&out)
        .args([
            "-t",
            "json",
            "--path-from",
            "entry$",
            "--path-to",
            "target$",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("no path"))
        .stderr(predicate::str::contains("THIS graph"));
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(doc["callables"].as_object().unwrap().len(), 0);
}

#[test]
fn no_path_names_dynamic_dispatch_when_dispatch_would_open_one() {
    let tmp = rust_dispatch_fixture();
    let out = tmp.path().join("p.json");
    // Without the flag: still no path (the emitted graph is empty), and
    // the note says how long the path through dispatch is and which flag
    // adds it.
    cgg()
        .arg(tmp.path())
        .args(["-t", "json", "-o"])
        .arg(&out)
        .args(["--path-from", "main$", "--path-to", "Mem as Backend>::put$"])
        .assert()
        .success()
        .stderr(predicate::str::contains("no path"))
        .stderr(predicate::str::contains("3 hop(s)"))
        .stderr(predicate::str::contains("--dynamic-dispatch"));
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    assert_eq!(doc["callables"].as_object().unwrap().len(), 0);
    // With it, the path itself.
    cgg()
        .arg(tmp.path())
        .arg("--dynamic-dispatch")
        .args(["--path-from", "main$", "--path-to", "Mem as Backend>::put$"])
        .assert()
        .success()
        .stderr(predicate::str::contains("3 hop(s)"))
        .stderr(predicate::str::contains("no path").not());
    // A relation dispatch does not open either keeps the plain note.
    cgg()
        .arg(tmp.path())
        .args(["--path-from", "Mem as Backend>::put$", "--path-to", "main$"])
        .assert()
        .success()
        .stderr(predicate::str::contains("no path"))
        .stderr(predicate::str::contains("--dynamic-dispatch").not());
}

/// A graph with every relation the path answer must *not* echo:
/// a parallel site (line 16, medium, beside the chosen line 15),
/// a cycle back edge (target -> mid), and a reference chord
/// (top -> target). `selfy` calls itself, so a zero-hop answer must
/// still have no self-loop.
fn path_chord_fixture() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.py"),
        concat!(
            "def target():\n",     // 1
            "    mid()\n",         // 2
            "    return 1\n",      // 3
            "\n",                  // 4
            "\n",                  // 5
            "def mid():\n",        // 6
            "    target()\n",      // 7
            "\n",                  // 8
            "\n",                  // 9
            "def other():\n",      // 10
            "    target()\n",      // 11
            "\n",                  // 12
            "\n",                  // 13
            "def top(obj):\n",     // 14
            "    mid()\n",         // 15
            "    obj.mid()\n",     // 16
            "    return target\n", // 17
            "\n",                  // 18
            "\n",                  // 19
            "def selfy():\n",      // 20
            "    selfy()\n",       // 21
        ),
    )
    .unwrap();
    tmp
}

fn path_json(
    tmp: &tempfile::TempDir,
    name: &str,
    from: &str,
    to: &str,
) -> serde_json::Value {
    let out = tmp.path().join(name);
    cgg()
        .arg(tmp.path())
        .args(["--reference-edges", "-t", "json", "-o"])
        .arg(&out)
        .args(["--path-from", from, "--path-to", to])
        .assert()
        .success();
    serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap()
}

fn path_via_graph(graph: &std::path::Path, out: &std::path::Path, from: &str, to: &str) {
    cgg()
        .args(["--from-graph"])
        .arg(graph)
        .args(["-t", "json", "-o"])
        .arg(out)
        .args(["--path-from", from, "--path-to", to])
        .assert()
        .success();
}

#[test]
fn the_witness_is_only_the_hops_live_and_on_replay() {
    let tmp = path_chord_fixture();
    let live = path_json(&tmp, "live.json", "top$", "target$");

    // Exactly the two hops, with the strongest parallel site (15), not
    // the medium parallel site (16).
    let sites: Vec<u64> = live["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["site_line"].as_u64().unwrap())
        .collect();
    // In path order: top -> mid (line 15) first, then mid -> target.
    assert_eq!(sites, vec![15, 7], "{}", live["edges"]);
    let vias: Vec<String> = live["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["via"]["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(vias, vec!["direct", "direct"], "ref chord must be dropped");
    let mut names: Vec<String> = live["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    assert_eq!(names, vec!["m.mid", "m.target", "m.top"]);
    // The cycle back edge target -> mid is a witness chord, not a hop.
    let id_of = |name: &str| -> String {
        live["callables"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, c)| c["qualified_name"] == name)
            .map(|(id, _)| id.clone())
            .unwrap()
    };
    let (target_id, mid_id) = (id_of("m.target"), id_of("m.mid"));
    assert!(!live["edges"].as_array().unwrap().iter().any(|e| {
        e["src"].as_str() == Some(target_id.as_str())
            && e["dst"].as_str() == Some(mid_id.as_str())
    }));

    let replay = tmp.path().join("replay.json");
    path_via_graph(&live_path(&tmp), &replay, "top$", "target$");
    let replayed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&replay).unwrap()).unwrap();
    assert_eq!(live["edges"], replayed["edges"]);
    assert_eq!(live["callables"], replayed["callables"]);

    // Same-node: zero hops, so the graph's selfy -> selfy self-loop is
    // not output — live or replayed.
    let zero = path_json(&tmp, "zero.json", "selfy$", "selfy$");
    assert_eq!(zero["callables"].as_object().unwrap().len(), 1);
    assert_eq!(zero["edges"].as_array().unwrap().len(), 0);
    let zero_replay = tmp.path().join("zero_replay.json");
    path_via_graph(
        &tmp.path().join("zero.json"),
        &zero_replay,
        "selfy$",
        "selfy$",
    );
    let zero_replayed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&zero_replay).unwrap()).unwrap();
    assert_eq!(zero["edges"], zero_replayed["edges"]);
    assert_eq!(zero["callables"], zero_replayed["callables"]);
}

fn live_path(tmp: &tempfile::TempDir) -> std::path::PathBuf {
    tmp.path().join("live.json")
}

#[test]
fn a_saved_graph_yields_the_same_witness_as_the_live_run() {
    let tmp = java_lookup_fixture();
    let live = java_json(&tmp, "live.json", "lookForProperty$", "queryDatabase$");

    let replay = tmp.path().join("replay.json");
    cgg()
        .args(["--from-graph"])
        .arg(tmp.path().join("live.json"))
        .args(["-t", "json", "-o"])
        .arg(&replay)
        .args([
            "--path-from",
            "lookForProperty$",
            "--path-to",
            "queryDatabase$",
        ])
        .assert()
        .success();
    let replayed: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&replay).unwrap()).unwrap();

    assert_eq!(live["edges"], replayed["edges"]);
    let names = |v: &serde_json::Value| {
        let mut n: Vec<String> = v["callables"]
            .as_object()
            .unwrap()
            .values()
            .map(|c| c["qualified_name"].as_str().unwrap().to_string())
            .collect();
        n.sort();
        n
    };
    assert_eq!(names(&live), names(&replayed));
}

#[test]
fn a_path_replay_still_warns_that_the_document_was_filtered() {
    let tmp = java_lookup_fixture();
    let filtered = tmp.path().join("filtered.json");
    cgg()
        .arg(tmp.path())
        .args([
            "--filter",
            "lookForProperty$",
            "-n",
            "1",
            "-t",
            "json",
            "-o",
        ])
        .arg(&filtered)
        .assert()
        .success();

    let out = tmp.path().join("p.json");
    cgg()
        .args(["--from-graph"])
        .arg(&filtered)
        .args(["-t", "json", "-o"])
        .arg(&out)
        .args([
            "--path-from",
            "lookForProperty$",
            "--path-to",
            "queryDatabase$",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("already filtered"));
}

#[test]
fn path_query_refuses_the_query_flags_it_would_ignore() {
    let tmp = java_lookup_fixture();
    for clash in [
        &["--filter", "x"][..],
        &["-n", "1"],
        &["--max-paths", "3"],
        &["--since", "HEAD"],
        &["--report-unreferenced"],
    ] {
        cgg()
            .arg(tmp.path())
            .args([
                "--path-from",
                "lookForProperty$",
                "--path-to",
                "queryDatabase$",
            ])
            .args(clash)
            .assert()
            .failure()
            .stderr(predicate::str::contains("cannot be used with"));
    }
}

#[test]
fn mermaid_path_reads_start_to_end() {
    // c -> b -> a, defined (and so stored) in reverse call order.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.py"),
        "def a():\n    return 1\n\n\ndef b():\n    return a()\n\n\ndef c():\n    return b()\n",
    )
    .unwrap();
    let out = cgg()
        .arg(tmp.path())
        .args(["--path-from", "c$", "--path-to", "a$"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8(out).unwrap();
    let arrows: Vec<&str> = text.lines().filter(|l| l.contains("-->")).collect();
    assert_eq!(arrows.len(), 2, "{text}");
    assert!(arrows[0].trim_start().starts_with("N0 "), "{text}");
    assert!(arrows[1].trim_start().starts_with("N1 "), "{text}");
    assert!(
        text.find("m.c").unwrap() < text.find("m.a").unwrap(),
        "{text}"
    );
}

#[test]
fn exclusions_apply_before_the_walk() {
    // top reaches target through `via_test` (1 hop shorter) or through
    // `mid`. Excluding `via_test` routes the witness around it rather
    // than cutting the reported path in two.
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp.path().join("m.py"),
        concat!(
            "def target():\n    return 1\n\n\n",
            "def via_test():\n    return target()\n\n\n",
            "def mid2():\n    return target()\n\n\n",
            "def mid():\n    return mid2()\n\n\n",
            "def top():\n    via_test()\n    mid()\n",
        ),
    )
    .unwrap();
    let out = tmp.path().join("p.json");
    cgg()
        .arg(tmp.path())
        .args(["-t", "json", "-o"])
        .arg(&out)
        .args([
            "--path-from",
            "top$",
            "--path-to",
            "target$",
            "--exclude-partial",
            "via_test",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("3 hop(s)"));
    let doc: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
    let mut names: Vec<&str> = doc["callables"]
        .as_object()
        .unwrap()
        .values()
        .map(|c| c["qualified_name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, ["m.mid", "m.mid2", "m.target", "m.top"]);
}

#[test]
fn no_path_is_announced_even_under_quiet() {
    let tmp = java_lookup_fixture();
    cgg()
        .arg(tmp.path())
        .args([
            "-q",
            "--path-from",
            "queryDatabase$",
            "--path-to",
            "lookForProperty$",
        ])
        .assert()
        .success()
        .stderr(predicate::str::contains("no path"));
}
