//! What `--externals` reports beyond attribution, read from the tree as
//! written: a receiver constructed from an imported library, callables
//! handed to a library call, a library's decorators on in-tree callables
//! no framework rule enters, test-only libraries, and the full graph kept
//! under `--externals`. None of it may change the default run.

use assert_cmd::Command;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const SERVER: &str = "import subprocess\nimport fancyfw\n\nhub = fancyfw.Hub()\n\n\
@hub.expose(\"/run\")\ndef run_job(payload):\n    return subprocess.run(payload[\"cmd\"], shell=True)\n\n\
def on_tick(event):\n    return event\n\nhub.register(on_tick)\n";

fn tree() -> TempDir {
    let tmp = TempDir::new().unwrap();
    write(tmp.path(), "app/server.py", SERVER);
    write(
        tmp.path(),
        "tests/test_server.py",
        "import pytest_mocklib\n\ndef test_run():\n    pytest_mocklib.patch('x')\n",
    );
    tmp
}

fn write(dir: &Path, name: &str, body: &str) {
    let p = dir.join(name);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, body).unwrap();
}

fn run(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = Command::cargo_bin("cgg")
        .unwrap()
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success() || out.status.code() == Some(3),
        "cgg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn json(out: &std::process::Output) -> serde_json::Value {
    serde_json::from_slice(&out.stdout).expect("JSON on stdout")
}

fn report(dir: &Path) -> serde_json::Value {
    json(&run(
        dir,
        &[
            "--externals=all",
            "--externals-format",
            "json",
            "--no-graph",
            "-q",
        ],
    ))
}

fn library<'a>(doc: &'a serde_json::Value, name: &str) -> &'a serde_json::Value {
    doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == name)
        .unwrap_or_else(|| panic!("no library {name}: {doc:#}"))
}

#[test]
fn calls_through_a_constructed_receiver_reach_its_library_never_high() {
    let tmp = tree();
    let doc = report(tmp.path());
    let fw = library(&doc, "fancyfw");
    let mut sites: Vec<(String, String, String)> = fw["sites"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["symbol"].as_str().unwrap().to_string(),
                s["evidence"].as_str().unwrap().to_string(),
                s["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    sites.sort();
    let through: Vec<_> = sites
        .iter()
        .filter(|s| s.1 == "constructed-receiver")
        .collect();
    assert_eq!(through.len(), 2, "{sites:?}");
    assert!(through.iter().all(|s| s.2 == "medium"), "{sites:?}");
    assert!(
        through.iter().any(|s| s.0.ends_with("Hub.expose")),
        "{sites:?}"
    );
    assert!(
        through.iter().any(|s| s.0.ends_with("Hub.register")),
        "{sites:?}"
    );
    // Accounted once: no longer unattributed.
    let unattributed: Vec<&str> = doc["unattributed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|u| u["name"].as_str().unwrap())
        .collect();
    assert!(
        !unattributed.contains(&"expose") && !unattributed.contains(&"register"),
        "{unattributed:?}"
    );
    let by_kind: u64 = doc["totals"]["by_kind"]
        .as_object()
        .unwrap()
        .values()
        .map(|v| v.as_u64().unwrap())
        .sum();
    assert_eq!(by_kind, doc["totals"]["sites"].as_u64().unwrap());
}

#[test]
fn a_callable_passed_to_a_library_call_is_a_handoff() {
    let tmp = tree();
    let doc = report(tmp.path());
    let handoffs = library(&doc, "fancyfw")["handoffs"].as_array().unwrap();
    assert_eq!(handoffs.len(), 1, "{handoffs:?}");
    assert!(
        handoffs[0]["qualified_name"]
            .as_str()
            .unwrap()
            .ends_with("on_tick")
    );
    assert!(
        handoffs[0]["symbol"]
            .as_str()
            .unwrap()
            .ends_with("register")
    );
    assert_eq!(handoffs[0]["line"], 13);
    // Not a library call: nothing is handed to `subprocess`.
    assert!(library(&doc, "subprocess").get("handoffs").is_none());
}

#[test]
fn a_library_only_tests_import_is_test_only() {
    let tmp = tree();
    let doc = report(tmp.path());
    assert_eq!(library(&doc, "pytest_mocklib")["test_only"], true);
    assert!(library(&doc, "fancyfw").get("test_only").is_none());
}

#[test]
fn a_library_decorating_unentered_callables_is_seen_with_no_rules() {
    let tmp = tree();
    let sink = TempDir::new().unwrap();
    let rep = sink.path().join("x.txt");
    let with = run(
        tmp.path(),
        &[
            "--externals",
            "--externals-report",
            rep.to_str().unwrap(),
            "--framework-coverage",
            "--no-graph",
        ],
    );
    let err = String::from_utf8_lossy(&with.stderr);
    assert!(err.contains("library `fancyfw`"), "{err}");
    assert!(err.contains("run_job"), "{err}");
    // Without the flag the coverage table is what it was.
    let without = run(tmp.path(), &["--framework-coverage", "--no-graph"]);
    let err = String::from_utf8_lossy(&without.stderr);
    assert!(!err.contains("library `fancyfw`"), "{err}");
}

fn edges(g: &serde_json::Value) -> HashSet<(String, String, u64, String)> {
    g["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["src"].as_str().unwrap().to_string(),
                e["dst"].as_str().unwrap().to_string(),
                e["site_byte"].as_u64().unwrap(),
                e["confidence"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn externals_keeps_every_callable_and_edge_of_the_default_run() {
    let tmp = tree();
    let plain = json(&run(tmp.path(), &["-t", "json", "-q"]));
    let sink = TempDir::new().unwrap();
    let rep = sink.path().join("x.txt");
    let kept = json(&run(
        tmp.path(),
        &[
            "-t",
            "json",
            "-q",
            "--externals=all",
            "--externals-report",
            rep.to_str().unwrap(),
        ],
    ));
    let names = |g: &serde_json::Value| -> HashSet<String> {
        g["callables"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    let (plain_names, kept_names) = (names(&plain), names(&kept));
    assert!(plain_names.is_subset(&kept_names));
    // What the flag adds is only library leaves and top-level callers.
    let added: Vec<String> = kept["callables"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(id, _)| !plain_names.contains(*id))
        .map(|(_, c)| c["qualified_name"].as_str().unwrap().to_string())
        .collect();
    assert!(added.iter().all(|q| q.starts_with('<')), "{added:?}");
    assert!(added.iter().any(|q| q.contains("fancyfw")), "{added:?}");
    assert!(edges(&plain).is_subset(&edges(&kept)));
    assert!(fs::read_to_string(&rep).unwrap().contains("fancyfw"));
}

#[test]
fn json_carries_the_declaration_start_before_decorators() {
    let tmp = tree();
    let g = json(&run(tmp.path(), &["-t", "json", "-q"]));
    let run_job = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["simple_name"] == "run_job")
        .unwrap();
    assert_eq!(run_job["start_line"], 7);
    assert_eq!(run_job["decl_start"]["line"], 6);
    assert!(
        run_job["decl_start"]["byte"].as_u64().unwrap()
            < run_job["start_byte"].as_u64().unwrap()
    );
    let on_tick = g["callables"]
        .as_object()
        .unwrap()
        .values()
        .find(|c| c["simple_name"] == "on_tick")
        .unwrap();
    // Undecorated: no key, the default document does not grow.
    assert!(on_tick.get("decl_start").is_none());
}

#[test]
fn jvm_packages_are_stdlib_only_under_their_roots() {
    // `io` heads `java.io` qualifiers in the call vocabulary; `io.netty`
    // and `io.ktor` are still third-party packages.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "J.java",
        "import io.netty.Foo;\nimport java.io.File;\nclass J { void m() { Foo.bar(); new File(\"x\").exists(); } }\n",
    );
    write(
        tmp.path(),
        "M.kt",
        "import io.ktor.server.engine.embeddedServer\nfun main() { embeddedServer(1) }\n",
    );
    let doc = report(tmp.path());
    assert_eq!(library(&doc, "io.netty")["kind"], "third-party");
    assert_eq!(library(&doc, "io.ktor.server")["kind"], "third-party");
    let stdlib_java = doc["libraries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|l| l["kind"] == "stdlib" && l["language"] == "java");
    assert!(stdlib_java, "java.io is the standard library: {doc:#}");
}

#[test]
fn members_and_references_handed_to_a_library_are_handoffs() {
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "K.kt",
        "import io.fancy.Hub\nclass K {\n  fun h(e: String) = e\n  fun start(hub: Hub) { hub.register(this::h) }\n}\n",
    );
    let doc = report(tmp.path());
    let handoffs = library(&doc, "io.fancy")["handoffs"].as_array().unwrap();
    assert_eq!(handoffs.len(), 1, "{handoffs:?}");
    assert_eq!(handoffs[0]["qualified_name"], "K.h");
}

#[test]
fn a_module_level_construction_types_its_calls_and_handoffs() {
    // `const hub = new Hub()` at module level types `hub` inside the
    // module's functions as a function's own `const` would: the call is
    // attributed exactly as the function-local construction's is.
    let tmp = TempDir::new().unwrap();
    write(
        tmp.path(),
        "src/a.ts",
        "import { Hub } from 'fancyfw';\nconst hub = new Hub();\nexport class A {\n  h(e: string) { return e; }\n  start() { hub.on('x', this.h.bind(this)); }\n}\n",
    );
    // The same class with the construction inside the method.
    let local = TempDir::new().unwrap();
    write(
        local.path(),
        "src/a.ts",
        "import { Hub } from 'fancyfw';\nexport class A {\n  h(e: string) { return e; }\n  start() { const hub = new Hub(); hub.on('x', this.h.bind(this)); }\n}\n",
    );
    let on_site = |dir: &Path| -> serde_json::Value {
        let doc = report(dir);
        let lib = library(&doc, "fancyfw").clone();
        let on: Vec<_> = lib["sites"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|s| {
                let sym = s["symbol"].as_str().unwrap_or("");
                s["caller_qualified_name"] == "A.start"
                    && (sym == "on" || sym.ends_with(".on"))
            })
            .cloned()
            .collect();
        assert_eq!(on.len(), 1, "{lib:#}");
        let handoffs = lib["handoffs"].as_array().unwrap();
        assert_eq!(handoffs[0]["qualified_name"], "A.h", "{lib:#}");
        on[0].clone()
    };
    let module_level = on_site(tmp.path());
    let function_local = on_site(local.path());
    for key in ["symbol", "evidence", "confidence"] {
        assert_eq!(module_level[key], function_local[key], "{key}");
    }
    // A receiver type propagation wrote is never `high`.
    assert_ne!(module_level["confidence"], "high");
}

#[test]
fn a_minified_file_records_no_handoffs() {
    // Every name in a minified bundle is a letter or two, and the whole
    // file is one line: hand-offs there would name anything, and matching
    // them by line was quadratic.
    let tmp = TempDir::new().unwrap();
    let mut body = String::from("import { on } from 'fancyfw';function h(e){return e}");
    while body.len() <= 2_100 {
        body.push_str("function g(x){return on('x',h)}");
    }
    body.push('\n');
    write(tmp.path(), "src/a.min.js", &body);
    let doc = report(tmp.path());
    assert!(
        library(&doc, "fancyfw").get("handoffs").is_none(),
        "{doc:#}"
    );
}
